//! `<t:unix:style>` timestamps, formatted in the viewer's timezone and the
//! UI locale through the browser's `Intl` APIs.
//!
//! Styles (Discord-compatible): `t` short time, `T` long time, `d` short
//! date, `D` long date, `f` date + time (default), `F` weekday + date +
//! time, `R` relative ("in 3 hours"). The tooltip always shows `F`.

use leptos::prelude::*;
use wasm_bindgen::JsValue;

/// Relative-time unit thresholds (seconds) for style `R`.
const UNITS: &[(&str, f64)] = &[
    ("year", 31_536_000.0),
    ("month", 2_592_000.0),
    ("week", 604_800.0),
    ("day", 86_400.0),
    ("hour", 3_600.0),
    ("minute", 60.0),
    ("second", 1.0),
];

/// Pick the unit for a signed delta in seconds; returns (value, unit).
pub fn relative_unit(delta_secs: f64) -> (f64, &'static str) {
    let abs = delta_secs.abs();
    for (unit, secs) in UNITS {
        if abs >= *secs {
            return ((delta_secs / secs).round(), unit);
        }
    }
    (0.0, "second")
}

fn options(style: char) -> js_sys::Object {
    let o = js_sys::Object::new();
    let set = |k: &str, v: &str| {
        let _ = js_sys::Reflect::set(&o, &JsValue::from_str(k), &JsValue::from_str(v));
    };
    match style {
        't' => {
            set("hour", "2-digit");
            set("minute", "2-digit");
        }
        'T' => {
            set("hour", "2-digit");
            set("minute", "2-digit");
            set("second", "2-digit");
        }
        'd' => {
            set("year", "numeric");
            set("month", "2-digit");
            set("day", "2-digit");
        }
        'D' => {
            set("year", "numeric");
            set("month", "long");
            set("day", "numeric");
        }
        'F' => {
            set("weekday", "long");
            set("year", "numeric");
            set("month", "long");
            set("day", "numeric");
            set("hour", "2-digit");
            set("minute", "2-digit");
        }
        _ => {
            set("year", "numeric");
            set("month", "long");
            set("day", "numeric");
            set("hour", "2-digit");
            set("minute", "2-digit");
        }
    }
    o
}

/// Format `unix` (seconds) in `style`; `None` for out-of-range dates.
pub fn format(unix: i64, style: char) -> Option<String> {
    let ms = (unix as f64) * 1000.0;
    // ECMAScript dates span ±8.64e15 ms.
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return None;
    }
    let date = js_sys::Date::new(&JsValue::from_f64(ms));
    let locale = crate::i18n::locale();
    if style == 'R' {
        let delta = (ms - js_sys::Date::now()) / 1000.0;
        let (value, unit) = relative_unit(delta);
        let locales = js_sys::Array::of1(&JsValue::from_str(locale));
        let opts = js_sys::Object::new();
        let _ = js_sys::Reflect::set(
            &opts,
            &JsValue::from_str("numeric"),
            &JsValue::from_str("auto"),
        );
        let rtf = js_sys::Intl::RelativeTimeFormat::new(&locales, &opts);
        return Some(rtf.format(value, unit).into());
    }
    Some(date.to_locale_string(locale, &options(style)).into())
}

thread_local! {
    /// One app-wide 30 s clock shared by every relative timestamp.
    static CLOCK: std::cell::OnceCell<ArcRwSignal<u64>> = const { std::cell::OnceCell::new() };
}

/// A signal that changes every 30 seconds (lazily started on first use).
pub fn clock() -> ArcRwSignal<u64> {
    CLOCK.with(|c| {
        c.get_or_init(|| {
            // Reference-counted (not owned by whichever component asked first).
            let tick = ArcRwSignal::new(0u64);
            let t = tick.clone();
            // The interval lives for the whole app (dropping the handle doesn't clear it).
            let _ = leptos::leptos_dom::helpers::set_interval_with_handle(
                move || t.update(|n| *n += 1),
                std::time::Duration::from_secs(30),
            );
            tick
        })
        .clone()
    })
}

/// A `<time>` element with the formatted value and a full-date tooltip.
/// Relative (`R`) timestamps refresh every 30 seconds.
pub fn timestamp(unix: i64, style: char) -> AnyView {
    if format(unix, style).is_none() {
        return format!("<t:{unix}:{style}>").into_any();
    }
    let full = format(unix, 'F');
    let iso = js_sys::Date::new(&JsValue::from_f64(unix as f64 * 1000.0))
        .to_iso_string()
        .as_string();
    if style == 'R' {
        let tick = clock();
        let text = move || {
            tick.track();
            format(unix, style).unwrap_or_default()
        };
        return view! { <time class="md-timestamp" datetime=iso title=full>{text}</time> }
            .into_any();
    }
    let text = format(unix, style);
    view! { <time class="md-timestamp" datetime=iso title=full>{text}</time> }.into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units() {
        assert_eq!(relative_unit(30.0), (30.0, "second"));
        assert_eq!(relative_unit(-90.0), (-2.0, "minute"));
        assert_eq!(relative_unit(3.0 * 3600.0), (3.0, "hour"));
        assert_eq!(relative_unit(-2.0 * 86_400.0), (-2.0, "day"));
        assert_eq!(relative_unit(400.0 * 86_400.0), (1.0, "year"));
        assert_eq!(relative_unit(0.2), (0.0, "second"));
    }
}
