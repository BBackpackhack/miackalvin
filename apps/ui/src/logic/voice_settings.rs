//! Voice & video preferences, push-to-talk keybinds and automatic input
//! sensitivity — all pure (no DOM), unit-tested natively.
//!
//! Preferences are synced in `UserSettings.extra["voice"]` (see
//! [`VoicePrefs::from_settings`] / [`VoicePrefs::write_settings`]) and cached
//! locally so they apply before READY. Device ids are opaque browser ids: a
//! device that doesn't exist on this machine simply falls back to the system
//! default (the engine requests them as *ideal* constraints).

use miackalvin_proto::models::UserSettings;
use miackalvin_proto::{SoundId, UserId};
use miackalvin_voice_api::{AudioSettings, InputMode};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;

/// Key in `UserSettings.extra`.
pub const EXTRA_KEY: &str = "voice";

/// Slider range of the input sensitivity (dBFS).
pub const SENSITIVITY_MIN_DB: f32 = -80.0;
pub const SENSITIVITY_MAX_DB: f32 = -10.0;
/// Bounds that keep a synced blob from growing without limit.
const MAX_USER_ENTRIES: usize = 500;
const MAX_FAVOURITES: usize = 100;
const MAX_PTT_RELEASE_MS: u32 = 2000;

/// Everything the Voice & Video settings page controls.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoicePrefs {
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub video_device: Option<String>,
    pub input_mode: InputMode,
    /// Push-to-talk key (web: while the window is focused; desktop: global).
    pub ptt_key: Option<Keybind>,
    /// Keep transmitting this long after the PTT key is released.
    pub ptt_release_ms: u32,
    /// Manual voice-activity threshold (dBFS).
    pub vad_threshold_db: f32,
    /// Track the noise floor and set the threshold automatically.
    pub auto_sensitivity: bool,
    pub noise_suppression: bool,
    pub echo_cancellation: bool,
    pub auto_gain_control: bool,
    /// Master output volume (linear, 0–2).
    pub output_volume: f32,
    /// Soundboard clip volume (linear, 0–1).
    pub soundboard_volume: f32,
    /// Don't play anyone's soundboard clips.
    pub soundboard_muted: bool,
    /// Join / leave chimes for people entering or leaving your call.
    pub entry_sounds: bool,
    /// Local per-user playback volume (linear, 0–2; absent = 100 %).
    pub user_volumes: BTreeMap<UserId, f32>,
    /// Users muted locally (only for you).
    pub local_mutes: Vec<UserId>,
    /// Users whose soundboard clips you don't want to hear.
    pub soundboard_muted_users: Vec<UserId>,
    pub favourite_sounds: Vec<SoundId>,
}

impl Default for VoicePrefs {
    fn default() -> Self {
        let a = AudioSettings::default();
        Self {
            input_device: None,
            output_device: None,
            video_device: None,
            input_mode: InputMode::VoiceActivity,
            ptt_key: None,
            ptt_release_ms: 200,
            vad_threshold_db: a.vad_threshold_db,
            auto_sensitivity: true,
            noise_suppression: a.noise_suppression,
            echo_cancellation: a.echo_cancellation,
            auto_gain_control: a.auto_gain_control,
            output_volume: 1.0,
            soundboard_volume: 0.6,
            soundboard_muted: false,
            entry_sounds: true,
            user_volumes: BTreeMap::new(),
            local_mutes: vec![],
            soundboard_muted_users: vec![],
            favourite_sounds: vec![],
        }
    }
}

fn clamp_f(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback
    }
}

fn dedup_capped<T: PartialEq + Copy>(v: &mut Vec<T>, cap: usize) {
    let mut out: Vec<T> = Vec::with_capacity(v.len().min(cap));
    for x in v.iter() {
        if !out.contains(x) {
            out.push(*x);
        }
    }
    out.truncate(cap);
    *v = out;
}

impl VoicePrefs {
    /// Read the synced blob (`None` if absent or unreadable).
    pub fn from_settings(s: &UserSettings) -> Option<Self> {
        s.extra
            .get(EXTRA_KEY)
            .and_then(|v| serde_json::from_value::<VoicePrefs>(v.clone()).ok())
            .map(Self::sanitized)
    }

    /// Store into `UserSettings.extra`.
    pub fn write_settings(&self, s: &mut UserSettings) {
        if let Ok(v) = serde_json::to_value(self.clone().sanitized()) {
            s.extra.insert(EXTRA_KEY.into(), v);
        }
    }

    /// Clamp every value into its valid range and bound list sizes.
    pub fn sanitized(mut self) -> Self {
        let d = Self::default();
        self.vad_threshold_db = clamp_f(
            self.vad_threshold_db,
            SENSITIVITY_MIN_DB,
            SENSITIVITY_MAX_DB,
            d.vad_threshold_db,
        );
        self.output_volume = clamp_f(self.output_volume, 0.0, 2.0, 1.0);
        self.soundboard_volume = clamp_f(self.soundboard_volume, 0.0, 1.0, d.soundboard_volume);
        self.ptt_release_ms = self.ptt_release_ms.min(MAX_PTT_RELEASE_MS);
        for v in self.user_volumes.values_mut() {
            *v = clamp_f(*v, 0.0, 2.0, 1.0);
        }
        // Entries at 100 % carry no information.
        self.user_volumes
            .retain(|_, v| (*v - 1.0).abs() > f32::EPSILON);
        while self.user_volumes.len() > MAX_USER_ENTRIES {
            let Some(k) = self.user_volumes.keys().next().copied() else {
                break;
            };
            self.user_volumes.remove(&k);
        }
        dedup_capped(&mut self.local_mutes, MAX_USER_ENTRIES);
        dedup_capped(&mut self.soundboard_muted_users, MAX_USER_ENTRIES);
        dedup_capped(&mut self.favourite_sounds, MAX_FAVOURITES);
        for dev in [
            &mut self.input_device,
            &mut self.output_device,
            &mut self.video_device,
        ] {
            if dev
                .as_deref()
                .is_some_and(|d| d.is_empty() || d == "default" || d.len() > 256)
            {
                *dev = None;
            }
        }
        self
    }

    /// The engine-facing subset.
    pub fn audio_settings(&self) -> AudioSettings {
        AudioSettings {
            input_mode: self.input_mode,
            vad_threshold_db: self.vad_threshold_db,
            noise_suppression: self.noise_suppression,
            echo_cancellation: self.echo_cancellation,
            auto_gain_control: self.auto_gain_control,
            input_volume: 1.0,
            output_volume: self.output_volume,
            soundboard_volume: self.soundboard_volume,
            input_device: self.input_device.clone(),
            output_device: self.output_device.clone(),
        }
    }

    /// Slider value for `user` (100 % when unset).
    pub fn user_volume(&self, user: UserId) -> f32 {
        self.user_volumes.get(&user).copied().unwrap_or(1.0)
    }

    pub fn set_user_volume(&mut self, user: UserId, v: f32) {
        let v = clamp_f(v, 0.0, 2.0, 1.0);
        if (v - 1.0).abs() <= f32::EPSILON {
            self.user_volumes.remove(&user);
        } else {
            self.user_volumes.insert(user, v);
        }
    }

    pub fn is_locally_muted(&self, user: UserId) -> bool {
        self.local_mutes.contains(&user)
    }

    /// What the engine should apply for `user` (0 when locally muted).
    pub fn effective_volume(&self, user: UserId) -> f32 {
        if self.is_locally_muted(user) {
            0.0
        } else {
            self.user_volume(user)
        }
    }

    /// Whether a soundboard clip triggered by `user` should play.
    pub fn plays_soundboard_from(&self, user: UserId) -> bool {
        !self.soundboard_muted && !self.soundboard_muted_users.contains(&user)
    }

    pub fn is_favourite(&self, sound: SoundId) -> bool {
        self.favourite_sounds.contains(&sound)
    }

    pub fn toggle_favourite(&mut self, sound: SoundId) {
        if !toggle_in(&mut self.favourite_sounds, sound) {
            self.favourite_sounds.truncate(MAX_FAVOURITES);
        }
    }
}

/// Add `x` if absent, remove it if present. Returns whether it was removed.
pub fn toggle_in<T: PartialEq>(v: &mut Vec<T>, x: T) -> bool {
    if let Some(i) = v.iter().position(|y| *y == x) {
        v.remove(i);
        true
    } else {
        v.push(x);
        false
    }
}

// ── keybinds ────────────────────────────────────────────────────────────────

/// A key chord identified by `KeyboardEvent.code` (layout independent) plus
/// modifiers. Serialised as `"Ctrl+Shift+Space"`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Keybind {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// ⌘ / Windows key.
    pub meta: bool,
    /// `KeyboardEvent.code`, e.g. `Space`, `KeyV`, `Backquote`, `F13`.
    pub code: String,
}

/// `KeyboardEvent.code` values of modifier keys.
pub fn is_modifier_code(code: &str) -> bool {
    matches!(
        code,
        "ControlLeft"
            | "ControlRight"
            | "ShiftLeft"
            | "ShiftRight"
            | "AltLeft"
            | "AltRight"
            | "MetaLeft"
            | "MetaRight"
            | "OSLeft"
            | "OSRight"
            | "CapsLock"
            | "Fn"
    )
}

fn valid_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 24
        && code.chars().all(|c| c.is_ascii_alphanumeric())
        && code.starts_with(|c: char| c.is_ascii_uppercase())
}

/// Normalise short key names (`"V"`, `"1"`, `"`"`) to `KeyboardEvent.code`.
fn normalise_code(raw: &str) -> Option<String> {
    let k = raw.trim();
    if k.len() == 1 {
        let c = k.chars().next()?;
        return match c {
            'a'..='z' | 'A'..='Z' => Some(format!("Key{}", c.to_ascii_uppercase())),
            '0'..='9' => Some(format!("Digit{c}")),
            '`' => Some("Backquote".into()),
            '-' => Some("Minus".into()),
            '=' => Some("Equal".into()),
            '[' => Some("BracketLeft".into()),
            ']' => Some("BracketRight".into()),
            '\\' => Some("Backslash".into()),
            ';' => Some("Semicolon".into()),
            '\'' => Some("Quote".into()),
            ',' => Some("Comma".into()),
            '.' => Some("Period".into()),
            '/' => Some("Slash".into()),
            _ => None,
        };
    }
    let lower = k.to_ascii_lowercase();
    let alias = match lower.as_str() {
        "space" | "spacebar" => Some("Space"),
        "esc" | "escape" => Some("Escape"),
        "enter" | "return" => Some("Enter"),
        "tab" => Some("Tab"),
        "up" | "arrowup" => Some("ArrowUp"),
        "down" | "arrowdown" => Some("ArrowDown"),
        "left" | "arrowleft" => Some("ArrowLeft"),
        "right" | "arrowright" => Some("ArrowRight"),
        "backquote" | "grave" => Some("Backquote"),
        _ => None,
    };
    if let Some(a) = alias {
        return Some(a.into());
    }
    valid_code(k).then(|| k.to_string())
}

impl Keybind {
    /// Parse `"Ctrl+Shift+Space"`, `"CommandOrControl+KeyV"`, `"Alt+F13"`,
    /// `"Backquote"` … Exactly one non-modifier key is required.
    pub fn parse(s: &str) -> Option<Self> {
        let mut kb = Keybind {
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
            code: String::new(),
        };
        let parts: Vec<&str> = s.split('+').map(str::trim).collect();
        // A trailing "+" means the plus key itself ("Ctrl++"): not supported.
        if parts.iter().any(|p| p.is_empty()) {
            return None;
        }
        for p in parts {
            match p.to_ascii_lowercase().as_str() {
                "ctrl" | "control" | "commandorcontrol" | "cmdorctrl" | "cmdorcontrol" => {
                    kb.ctrl = true
                }
                "alt" | "option" => kb.alt = true,
                "shift" => kb.shift = true,
                "meta" | "super" | "cmd" | "command" | "win" => kb.meta = true,
                _ => {
                    if !kb.code.is_empty() {
                        return None;
                    }
                    let code = normalise_code(p)?;
                    if is_modifier_code(&code) {
                        return None;
                    }
                    kb.code = code;
                }
            }
        }
        (!kb.code.is_empty()).then_some(kb)
    }

    /// Build from a `keydown` (returns `None` while only modifiers are held).
    pub fn from_event(code: &str, ctrl: bool, alt: bool, shift: bool, meta: bool) -> Option<Self> {
        if is_modifier_code(code) || !valid_code(code) {
            return None;
        }
        Some(Self {
            ctrl,
            alt,
            shift,
            meta,
            code: code.to_string(),
        })
    }

    /// Does a `keydown` with these fields trigger the bind? Extra modifiers
    /// are tolerated for modifier-less binds (so holding Shift while talking
    /// still works) but not for chords.
    pub fn matches(&self, code: &str, ctrl: bool, alt: bool, shift: bool, meta: bool) -> bool {
        if code != self.code {
            return false;
        }
        if !self.has_modifiers() {
            return true;
        }
        self.ctrl == ctrl && self.alt == alt && self.shift == shift && self.meta == meta
    }

    /// Does releasing `code` end the chord (the key or a required modifier)?
    pub fn released_by(&self, code: &str) -> bool {
        if code == self.code {
            return true;
        }
        (self.ctrl && code.starts_with("Control"))
            || (self.alt && code.starts_with("Alt"))
            || (self.shift && code.starts_with("Shift"))
            || (self.meta && (code.starts_with("Meta") || code.starts_with("OS")))
    }

    pub fn has_modifiers(&self) -> bool {
        self.ctrl || self.alt || self.shift || self.meta
    }

    /// Whether the bind would also fire while typing a message (a plain
    /// printable key). Such binds are ignored while a text field is focused.
    pub fn conflicts_with_typing(&self) -> bool {
        if self.ctrl || self.alt || self.meta {
            return false;
        }
        let c = self.code.as_str();
        c.starts_with("Key")
            || c.starts_with("Digit")
            || matches!(
                c,
                "Space"
                    | "Backquote"
                    | "Minus"
                    | "Equal"
                    | "BracketLeft"
                    | "BracketRight"
                    | "Backslash"
                    | "Semicolon"
                    | "Quote"
                    | "Comma"
                    | "Period"
                    | "Slash"
                    | "Enter"
                    | "Backspace"
                    | "Tab"
            )
    }

    /// Tauri global-shortcut accelerator (`"Control+Shift+Space"`).
    pub fn accelerator(&self) -> String {
        let mut parts: Vec<&str> = vec![];
        if self.ctrl {
            parts.push("Control");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.meta {
            parts.push("Super");
        }
        parts.push(&self.code);
        parts.join("+")
    }

    /// Human label, e.g. `"Ctrl + Shift + Space"` / `"⌘ ⇧ V"` on macOS.
    pub fn label(&self, mac: bool) -> String {
        let mut parts: Vec<String> = vec![];
        if self.ctrl {
            parts.push(if mac { "⌃" } else { "Ctrl" }.into());
        }
        if self.alt {
            parts.push(if mac { "⌥" } else { "Alt" }.into());
        }
        if self.shift {
            parts.push(if mac { "⇧" } else { "Shift" }.into());
        }
        if self.meta {
            parts.push(if mac { "⌘" } else { "Super" }.into());
        }
        parts.push(key_label(&self.code));
        parts.join(if mac { " " } else { " + " })
    }
}

/// Short display name of a `KeyboardEvent.code`.
pub fn key_label(code: &str) -> String {
    if let Some(k) = code.strip_prefix("Key") {
        return k.to_string();
    }
    if let Some(d) = code.strip_prefix("Digit") {
        return d.to_string();
    }
    if let Some(n) = code.strip_prefix("Numpad") {
        return format!("Num {n}");
    }
    match code {
        "Backquote" => "`".into(),
        "Minus" => "-".into(),
        "Equal" => "=".into(),
        "BracketLeft" => "[".into(),
        "BracketRight" => "]".into(),
        "Backslash" => "\\".into(),
        "Semicolon" => ";".into(),
        "Quote" => "'".into(),
        "Comma" => ",".into(),
        "Period" => ".".into(),
        "Slash" => "/".into(),
        "ArrowUp" => "↑".into(),
        "ArrowDown" => "↓".into(),
        "ArrowLeft" => "←".into(),
        "ArrowRight" => "→".into(),
        other => other.to_string(),
    }
}

impl std::fmt::Display for Keybind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts: Vec<&str> = vec![];
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.meta {
            parts.push("Meta");
        }
        parts.push(&self.code);
        f.write_str(&parts.join("+"))
    }
}

impl Serialize for Keybind {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Keybind {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Keybind::parse(&s).ok_or_else(|| serde::de::Error::custom("invalid keybind"))
    }
}

// ── automatic sensitivity ───────────────────────────────────────────────────

/// Noise-floor tracker for automatic input sensitivity: the floor follows
/// quieter input quickly and louder input slowly (so speech doesn't drag it
/// up); the threshold sits a fixed margin above it.
#[derive(Clone, Debug, Default)]
pub struct AutoSensitivity {
    floor_db: Option<f32>,
}

impl AutoSensitivity {
    /// Distance between noise floor and threshold.
    pub const MARGIN_DB: f32 = 14.0;
    pub const MIN_THRESHOLD_DB: f32 = -70.0;
    pub const MAX_THRESHOLD_DB: f32 = -30.0;
    /// How fast the floor may rise towards louder input.
    pub const RISE_DB_PER_S: f32 = 2.0;
    /// Time constant of the fall towards quieter input.
    pub const FALL_TAU_MS: f32 = 250.0;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn floor_db(&self) -> Option<f32> {
        self.floor_db
    }

    /// Feed a level sample taken `dt_ms` after the previous one; returns
    /// the threshold to use.
    pub fn feed(&mut self, level_db: f32, dt_ms: f32) -> f32 {
        let level = if level_db.is_finite() {
            level_db.clamp(-100.0, 0.0)
        } else {
            -100.0
        };
        let dt = if dt_ms.is_finite() {
            dt_ms.clamp(0.0, 5000.0)
        } else {
            0.0
        };
        let floor = match self.floor_db {
            None => level,
            Some(f) if level < f => f + (level - f) * (dt / Self::FALL_TAU_MS).min(1.0),
            Some(f) => f + (level - f).min(Self::RISE_DB_PER_S * dt / 1000.0),
        };
        self.floor_db = Some(floor);
        self.threshold()
    }

    pub fn threshold(&self) -> f32 {
        match self.floor_db {
            Some(f) => (f + Self::MARGIN_DB).clamp(Self::MIN_THRESHOLD_DB, Self::MAX_THRESHOLD_DB),
            None => miackalvin_voice_api::vad::DEFAULT_THRESHOLD_DB,
        }
    }

    pub fn reset(&mut self) {
        self.floor_db = None;
    }
}

/// Position (0–1) of a dBFS value on a meter spanning `min..max`.
pub fn meter_fraction(db: f32, min: f32, max: f32) -> f32 {
    if !db.is_finite() || max <= min {
        return 0.0;
    }
    ((db - min) / (max - min)).clamp(0.0, 1.0)
}

/// `"85%"` for a linear gain of 0.85.
pub fn percent(v: f32) -> String {
    format!("{}%", (v * 100.0).round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uid(n: u128) -> UserId {
        UserId(uuid::Uuid::from_u128(n))
    }

    #[test]
    fn prefs_roundtrip_through_user_settings() {
        let mut p = VoicePrefs {
            input_mode: InputMode::PushToTalk,
            ptt_key: Keybind::parse("Ctrl+Shift+Space"),
            input_device: Some("mic-1".into()),
            vad_threshold_db: -42.0,
            ..Default::default()
        };
        p.set_user_volume(uid(1), 1.5);
        p.local_mutes.push(uid(2));
        p.favourite_sounds.push(SoundId(uuid::Uuid::from_u128(9)));
        let mut s = UserSettings::default();
        s.extra
            .insert("theme_id".into(), serde_json::json!("midnight"));
        p.write_settings(&mut s);
        // other extras are untouched
        assert_eq!(
            s.extra.get("theme_id"),
            Some(&serde_json::json!("midnight"))
        );
        let raw = s.extra.get(EXTRA_KEY).unwrap();
        assert_eq!(raw["ptt_key"], serde_json::json!("Ctrl+Shift+Space"));
        assert_eq!(raw["input_mode"], serde_json::json!("push_to_talk"));
        let back = VoicePrefs::from_settings(&s).unwrap();
        assert_eq!(back, p);
        assert_eq!(back.user_volume(uid(1)), 1.5);
        assert_eq!(back.effective_volume(uid(2)), 0.0);
        assert_eq!(back.user_volume(uid(3)), 1.0);
    }

    #[test]
    fn missing_or_partial_blobs_use_defaults() {
        assert_eq!(VoicePrefs::from_settings(&UserSettings::default()), None);
        let mut s = UserSettings::default();
        s.extra.insert(
            EXTRA_KEY.into(),
            serde_json::json!({ "noise_suppression": false, "unknown_field": 3 }),
        );
        let p = VoicePrefs::from_settings(&s).unwrap();
        assert!(!p.noise_suppression);
        assert!(p.echo_cancellation);
        assert_eq!(p.input_mode, InputMode::VoiceActivity);
        // garbage → None rather than a panic
        s.extra
            .insert(EXTRA_KEY.into(), serde_json::json!("not an object"));
        assert_eq!(VoicePrefs::from_settings(&s), None);
    }

    #[test]
    fn sanitize_clamps_and_dedups() {
        let mut p = VoicePrefs {
            vad_threshold_db: 12.0,
            output_volume: f32::NAN,
            soundboard_volume: 7.0,
            ptt_release_ms: 99_999,
            input_device: Some("default".into()),
            output_device: Some(String::new()),
            local_mutes: vec![uid(1), uid(1), uid(2)],
            ..Default::default()
        };
        p.user_volumes.insert(uid(5), 9.0);
        p.user_volumes.insert(uid(6), 1.0);
        let p = p.sanitized();
        assert_eq!(p.vad_threshold_db, SENSITIVITY_MAX_DB);
        assert_eq!(p.output_volume, 1.0);
        assert_eq!(p.soundboard_volume, 1.0);
        assert_eq!(p.ptt_release_ms, 2000);
        assert_eq!(p.input_device, None);
        assert_eq!(p.output_device, None);
        assert_eq!(p.local_mutes, vec![uid(1), uid(2)]);
        assert_eq!(p.user_volumes.get(&uid(5)), Some(&2.0));
        assert!(!p.user_volumes.contains_key(&uid(6)));
    }

    #[test]
    fn engine_settings_follow_prefs() {
        let p = VoicePrefs {
            input_mode: InputMode::PushToTalk,
            echo_cancellation: false,
            output_volume: 1.4,
            output_device: Some("spk".into()),
            ..Default::default()
        };
        let a = p.audio_settings();
        assert_eq!(a.input_mode, InputMode::PushToTalk);
        assert!(!a.echo_cancellation && a.noise_suppression);
        assert_eq!(a.output_volume, 1.4);
        assert_eq!(a.output_device.as_deref(), Some("spk"));
    }

    #[test]
    fn soundboard_and_favourites() {
        let mut p = VoicePrefs::default();
        let s = SoundId(uuid::Uuid::from_u128(1));
        assert!(!p.is_favourite(s));
        p.toggle_favourite(s);
        assert!(p.is_favourite(s));
        p.toggle_favourite(s);
        assert!(!p.is_favourite(s));
        assert!(p.plays_soundboard_from(uid(1)));
        p.soundboard_muted_users.push(uid(1));
        assert!(!p.plays_soundboard_from(uid(1)));
        assert!(p.plays_soundboard_from(uid(2)));
        p.soundboard_muted = true;
        assert!(!p.plays_soundboard_from(uid(2)));
    }

    #[test]
    fn keybind_parsing() {
        let k = Keybind::parse("Ctrl+Shift+Space").unwrap();
        assert!(k.ctrl && k.shift && !k.alt && !k.meta);
        assert_eq!(k.code, "Space");
        assert_eq!(k.to_string(), "Ctrl+Shift+Space");
        // Tauri-style accelerators and short key names
        let k = Keybind::parse("CommandOrControl+Shift+v").unwrap();
        assert_eq!(k.code, "KeyV");
        assert_eq!(Keybind::parse("alt + 1").unwrap().code, "Digit1");
        assert_eq!(Keybind::parse("`").unwrap().code, "Backquote");
        assert_eq!(Keybind::parse("F13").unwrap().code, "F13");
        assert_eq!(
            Keybind::parse("super+KeyT").unwrap().to_string(),
            "Meta+KeyT"
        );
        // invalid
        assert_eq!(Keybind::parse(""), None);
        assert_eq!(Keybind::parse("Ctrl+Shift"), None);
        assert_eq!(Keybind::parse("Ctrl+A+B"), None);
        assert_eq!(Keybind::parse("Ctrl++"), None);
        assert_eq!(Keybind::parse("Ctrl+ShiftLeft"), None);
        assert_eq!(Keybind::parse("Ctrl+<script>"), None);
        // display round-trips
        for s in ["Ctrl+Alt+KeyM", "Shift+F5", "Backquote", "Meta+Digit0"] {
            assert_eq!(Keybind::parse(s).unwrap().to_string(), s);
        }
    }

    #[test]
    fn keybind_events_and_labels() {
        assert_eq!(
            Keybind::from_event("ShiftLeft", false, false, true, false),
            None
        );
        let k = Keybind::from_event("KeyV", true, false, false, false).unwrap();
        assert_eq!(k.to_string(), "Ctrl+KeyV");
        assert!(k.matches("KeyV", true, false, false, false));
        assert!(!k.matches("KeyV", false, false, false, false));
        assert!(!k.matches("KeyV", true, false, true, false));
        assert!(k.released_by("KeyV") && k.released_by("ControlRight"));
        assert!(!k.released_by("ShiftLeft"));
        // modifier-less binds tolerate extra modifiers
        let b = Keybind::parse("Backquote").unwrap();
        assert!(b.matches("Backquote", false, false, true, false));
        assert!(b.conflicts_with_typing());
        assert!(!Keybind::parse("F13").unwrap().conflicts_with_typing());
        assert!(!k.conflicts_with_typing());
        assert_eq!(k.accelerator(), "Control+KeyV");
        assert_eq!(
            Keybind::parse("Ctrl+Shift+Space").unwrap().label(false),
            "Ctrl + Shift + Space"
        );
        assert_eq!(
            Keybind::parse("Meta+Shift+KeyV").unwrap().label(true),
            "⇧ ⌘ V"
        );
        assert_eq!(key_label("Backquote"), "`");
        assert_eq!(key_label("Numpad5"), "Num 5");
    }

    #[test]
    fn keybind_serde() {
        let k = Keybind::parse("Alt+KeyP").unwrap();
        let j = serde_json::to_string(&k).unwrap();
        assert_eq!(j, "\"Alt+KeyP\"");
        assert_eq!(serde_json::from_str::<Keybind>(&j).unwrap(), k);
        assert!(serde_json::from_str::<Keybind>("\"Alt+\"").is_err());
    }

    #[test]
    fn auto_sensitivity_tracks_noise_floor() {
        let mut a = AutoSensitivity::new();
        // quiet room at -72 dB
        for _ in 0..50 {
            a.feed(-72.0, 100.0);
        }
        let t = a.threshold();
        assert!((t - (-58.0)).abs() < 0.5, "{t}");
        // two seconds of speech at -25 dB barely moves the floor
        for _ in 0..20 {
            a.feed(-25.0, 100.0);
        }
        assert!(a.floor_db().unwrap() < -67.0, "{:?}", a.floor_db());
        assert!(a.threshold() < -52.0);
        // back to quiet: floor returns quickly
        for _ in 0..10 {
            a.feed(-72.0, 100.0);
        }
        assert!((a.floor_db().unwrap() + 72.0).abs() < 1.0);
        // a persistently louder room raises it over time, clamped
        for _ in 0..600 {
            a.feed(-35.0, 100.0);
        }
        assert_eq!(a.threshold(), AutoSensitivity::MAX_THRESHOLD_DB);
        // digital silence clamps at the minimum threshold
        let mut s = AutoSensitivity::new();
        assert_eq!(s.feed(-100.0, 20.0), AutoSensitivity::MIN_THRESHOLD_DB);
        assert_eq!(
            s.feed(f32::NAN, f32::NAN),
            AutoSensitivity::MIN_THRESHOLD_DB
        );
        s.reset();
        assert_eq!(s.floor_db(), None);
    }

    #[test]
    fn meter_and_percent() {
        assert_eq!(meter_fraction(-80.0, -80.0, 0.0), 0.0);
        assert_eq!(meter_fraction(-40.0, -80.0, 0.0), 0.5);
        assert_eq!(meter_fraction(10.0, -80.0, 0.0), 1.0);
        assert_eq!(meter_fraction(f32::NAN, -80.0, 0.0), 0.0);
        assert_eq!(percent(1.0), "100%");
        assert_eq!(percent(1.555), "156%");
        assert_eq!(percent(0.0), "0%");
    }
}
