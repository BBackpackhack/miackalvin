//! REST request / response bodies. Paths live in [`crate::routes`].
//!
//! Conventions:
//! * `PATCH` bodies use `Option<T>` for "leave unchanged" and
//!   `Option<Option<T>>` (via [`Patch`]) where `null` means "clear".
//! * Media is uploaded first (`POST /uploads`) and then referenced by the
//!   returned `upload_id` / `key`.

use crate::bytes::Bytes;
use crate::ids::*;
use crate::models::*;
use crate::permissions::{OverwriteTarget, Permissions};
use serde::{Deserialize, Deserializer, Serialize};

/// Tri-state field for PATCH bodies: absent = keep, `null` = clear, value = set.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Patch<T> {
    #[default]
    Keep,
    Clear,
    Set(T),
}

impl<T> Patch<T> {
    pub fn is_keep(&self) -> bool {
        matches!(self, Patch::Keep)
    }
    pub fn as_option(&self) -> Option<Option<&T>> {
        match self {
            Patch::Keep => None,
            Patch::Clear => Some(None),
            Patch::Set(v) => Some(Some(v)),
        }
    }
}

impl<T: Serialize> Serialize for Patch<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Patch::Keep | Patch::Clear => s.serialize_none(),
            Patch::Set(v) => v.serialize(s),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patch<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match Option::<T>::deserialize(d)? {
            None => Patch::Clear,
            Some(v) => Patch::Set(v),
        })
    }
}

// ─── auth ─────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegisterRequest {
    pub username: String,
    pub password: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Instance registration invite (required in invite-only mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite_code: Option<String>,
    #[serde(default)]
    pub device_name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub device_name: String,
}

/// Successful authentication.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuthResponse {
    /// Bearer token: `Authorization: Bearer <token>`. Shown only once.
    pub token: String,
    pub user_id: UserId,
    pub session_id: SessionId,
}

/// Returned (with HTTP 401, code `mfa_required`) when a second factor is needed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MfaChallenge {
    /// Short-lived ticket to present with the second factor.
    pub ticket: String,
    pub totp: bool,
    pub webauthn: bool,
}

/// Either the session, or a request for a second factor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LoginResponse {
    Success(AuthResponse),
    Mfa { mfa: MfaChallenge },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MfaTotpRequest {
    pub ticket: String,
    /// 6-digit TOTP code or a recovery code.
    pub code: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TotpSetupResponse {
    pub secret_base32: String,
    pub otpauth_url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TotpEnableRequest {
    pub code: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecoveryCodesResponse {
    pub recovery_codes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PasswordConfirm {
    pub password: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
    /// Revoke all other sessions (default true).
    #[serde(default = "yes")]
    pub logout_others: bool,
}

fn yes() -> bool {
    true
}

/// WebAuthn ceremonies: options/credentials are the standard JSON shapes from
/// the WebAuthn spec, passed through opaquely.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WebauthnStartResponse {
    pub ceremony_id: String,
    pub options: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WebauthnFinishRequest {
    pub ceremony_id: String,
    pub credential: serde_json::Value,
    #[serde(default)]
    pub name: Option<String>,
    /// For login: MFA ticket from the password step (passkey as second factor)
    #[serde(default)]
    pub ticket: Option<String>,
    #[serde(default)]
    pub device_name: String,
}

/// `POST /auth/webauthn/login/start` body. With an MFA `ticket` the passkey is
/// the second factor; without one a discoverable (passwordless) login starts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WebauthnLoginStartRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
}

/// One of the caller's registered passkeys (`GET /auth/webauthn/credentials`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PasskeyInfo {
    pub id: uuid::Uuid,
    pub name: String,
    pub created_at: Timestamp,
    #[serde(default)]
    pub last_used_at: Option<Timestamp>,
}

/// `PATCH /auth/webauthn/credentials/{id}`: rename a passkey (1-64 chars).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdatePasskeyRequest {
    pub name: String,
}

// ─── desktop sign-in through the system browser ───────────────────────────
//
// 1. Desktop: `DesktopLoginStart { code_challenge = b64url(sha256(verifier)) }`
//    → `DesktopLoginStarted { request_id, user_code, url }`; opens `url` in
//    the system browser and shows `user_code`.
// 2. Browser (signed in on the instance, e.g. with a passkey): the user types
//    the `user_code` shown by the desktop → `DesktopLoginApprove` →
//    `DesktopLoginApproved { redirect }` = `miackalvin://auth?…&code=…`.
// 3. Desktop receives the deep link → `DesktopLoginExchange { request_id,
//    code, code_verifier }` → `AuthResponse`.

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DesktopLoginStart {
    /// base64url (no padding) of SHA-256 of the desktop's random verifier.
    pub code_challenge: String,
    #[serde(default)]
    pub device_name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DesktopLoginStarted {
    pub request_id: String,
    /// Short code the desktop shows and the user types in the browser.
    pub user_code: String,
    /// Page to open in the system browser.
    pub url: String,
    pub expires_in_secs: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DesktopLoginInfo {
    pub device_name: String,
    pub expires_in_secs: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DesktopLoginApprove {
    pub user_code: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DesktopLoginApproved {
    /// `miackalvin://auth?request=…&code=…&instance=…` — hand back to the app.
    pub redirect: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DesktopLoginExchange {
    pub request_id: String,
    pub code: String,
    pub code_verifier: String,
}

// ─── users ────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateProfileRequest {
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub display_name: Patch<String>,
    /// Upload id or existing key from `POST /uploads?kind=avatar`.
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub avatar: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub banner: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub accent_color: Patch<ColorStyle>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub theme_colors: Patch<ColorStyle>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub bio: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub pronouns: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub profile_effect: Patch<EffectId>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub avatar_decoration: Patch<DecorationId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_style: Option<NameStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FriendRequest {
    pub username: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetRelationshipRequest {
    /// `friend` (accept / send) or `blocked`.
    pub kind: RelationshipKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateDmRequest {
    /// One recipient = DM, more = group DM.
    pub recipients: Vec<UserId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Defaults to true: DMs are E2EE unless explicitly disabled.
    #[serde(default = "yes")]
    pub e2ee: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BookmarkRequest {
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetNotificationSettings {
    pub settings: NotificationSettings,
}

// ─── uploads ──────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadKind {
    Attachment,
    /// Client-side encrypted blob for E2EE channels (never processed).
    EncryptedAttachment,
    Avatar,
    Banner,
    GuildIcon,
    GuildBanner,
    GuildSplash,
    RoleIcon,
    Emoji,
    Sticker,
    Sound,
    Gif,
    EventCover,
    ThemeBackground,
    Cosmetic,
    VoiceMessage,
}

/// Response to `POST /uploads?kind=…` (multipart, field `file`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UploadResponse {
    pub upload_id: AttachmentId,
    pub key: String,
    pub content_type: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_key: Option<String>,
    #[serde(default)]
    pub animated: bool,
}

// ─── guilds ───────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateGuildRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// "default" | "gaming" | "study" | "friends" | "blank"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateGuildRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub icon: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub banner: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub splash: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub description: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub vanity_code: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub afk_channel_id: Patch<ChannelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub afk_timeout_secs: Option<u32>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub system_channel_id: Patch<ChannelId>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub rules_channel_id: Patch<ChannelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discoverable: Option<bool>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub theme: Patch<crate::theme::Theme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_level: Option<VerificationLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<UserId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateChannelRequest {
    pub name: String,
    pub kind: ChannelKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<ChannelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<i32>,
    #[serde(default)]
    pub nsfw: bool,
    #[serde(default)]
    pub e2ee: bool,
    #[serde(default)]
    pub overwrites: Vec<crate::permissions::PermissionOverwrite>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_limit: Option<u32>,
    #[serde(default)]
    pub slowmode_secs: u32,
    #[serde(default)]
    pub available_tags: Vec<NewForumTag>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewForumTag {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<ForumTagId>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<ReactionEmoji>,
    #[serde(default)]
    pub moderated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateChannelRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub topic: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub parent_id: Patch<ChannelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nsfw: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slowmode_secs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u32>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub user_limit: Patch<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available_tags: Option<Vec<NewForumTag>>,
    // threads
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_tags: Option<Vec<ForumTagId>>,
    // group dm
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub icon: Patch<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PositionUpdate<Id> {
    pub id: Id,
    pub position: i32,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub parent_id: Patch<ChannelId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetOverwriteRequest {
    pub allow: Permissions,
    pub deny: Permissions,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OverwritePath {
    pub target: OverwriteTarget,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CreateRoleRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<ColorStyle>,
    #[serde(default)]
    pub permissions: Option<Permissions>,
    #[serde(default)]
    pub hoist: bool,
    #[serde(default)]
    pub mentionable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unicode_emoji: Option<String>,
    #[serde(default)]
    pub self_assignable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateRoleRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub color: Patch<ColorStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Permissions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hoist: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentionable: Option<bool>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub icon: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub unicode_emoji: Patch<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_assignable: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateMemberRequest {
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub nickname: Patch<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roles: Option<Vec<RoleId>>,
    /// Timeout; `null` clears.
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub timeout_until: Patch<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateSelfMemberRequest {
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub nickname: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub avatar: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub banner: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub bio: Patch<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BanRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Delete this many seconds of the user's recent messages (max 7 days).
    #[serde(default)]
    pub delete_message_secs: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReasonBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CreateInviteRequest {
    /// 0 = never expires. Default 7 days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_age_secs: Option<u32>,
    /// 0 = unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AuditLogQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<AuditLogId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<UserId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<AuditAction>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MembersQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<UserId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Prefix search on username / nickname.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdateVoiceStateRequest {
    /// Move (Some) / disconnect (Clear).
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub channel_id: Patch<ChannelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mute: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deaf: Option<bool>,
    /// Stage: move between audience (true) and speakers (false).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suppress: Option<bool>,
    /// Stage: raise/lower hand (self only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_to_speak: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompleteOnboardingRequest {
    pub accepted_rules: bool,
    /// Selected `OnboardingOption.id`s.
    #[serde(default)]
    pub options: Vec<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DiscoveryQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
}

// ─── messages ─────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MessagesQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<MessageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<MessageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub around: Option<MessageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AttachmentRef {
    pub upload_id: AttachmentId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default)]
    pub spoiler: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Voice-message waveform.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waveform: Option<Bytes>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewPoll {
    pub question: String,
    pub answers: Vec<NewPollAnswer>,
    #[serde(default)]
    pub allow_multiselect: bool,
    /// 1 – 768.
    pub duration_hours: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewPollAnswer {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<ReactionEmoji>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ForwardRef {
    pub channel_id: ChannelId,
    pub message_id: MessageId,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CreateMessageRequest {
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encrypted: Option<EncryptedPayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<MessageId>,
    /// Ping the author of the replied message (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mention_reply: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sticker_ids: Vec<StickerId>,
    /// Rich embeds — only bots/webhooks may send these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub embeds: Vec<Embed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<NewPoll>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward: Option<ForwardRef>,
    #[serde(default)]
    pub flags: MessageFlags,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EditMessageRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encrypted: Option<EncryptedPayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flags: Option<MessageFlags>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BulkDeleteRequest {
    pub message_ids: Vec<MessageId>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReactionQuery {
    #[serde(default)]
    pub burst: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateThreadRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ChannelKind>,
    /// For forum posts: the first message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<CreateMessageRequest>,
    #[serde(default)]
    pub applied_tags: Vec<ForumTagId>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SearchQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_id: Option<UserId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<ChannelId>,
    /// "link" | "image" | "video" | "file" | "embed" | "poll" | "sticker"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentions: Option<UserId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AckRequest {
    pub message_id: MessageId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FollowChannelRequest {
    /// Channel (in a guild where you have MANAGE_WEBHOOKS) that receives crossposts.
    pub target_channel_id: ChannelId,
}

// ─── expressions ──────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateEmojiRequest {
    pub name: String,
    pub upload_id: AttachmentId,
    #[serde(default)]
    pub roles: Vec<RoleId>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateEmojiRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roles: Option<Vec<RoleId>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateStickerRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: String,
    pub upload_id: AttachmentId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateSoundRequest {
    pub name: String,
    pub upload_id: AttachmentId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<ReactionEmoji>,
    #[serde(default = "full_volume")]
    pub volume: f32,
}

fn full_volume() -> f32 {
    1.0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateSoundRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub emoji: Patch<ReactionEmoji>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlaySoundRequest {
    pub sound_id: SoundId,
    /// Guild the sound belongs to when using an external sound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_guild_id: Option<GuildId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateGifRequest {
    pub upload_id: AttachmentId,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GifSearchQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    /// Include libraries of this guild.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<GuildId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GifSearchResponse {
    pub library: Vec<Gif>,
    pub external: Vec<ExternalGif>,
}

// ─── events ───────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateEventRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub location: EventLocation,
    pub start_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateEventRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<EventLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub end_at: Patch<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<EventStatus>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub cover: Patch<String>,
}

// ─── moderation / automod / reports ───────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateAutomodRule {
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub trigger: AutomodTrigger,
    pub actions: Vec<AutomodAction>,
    #[serde(default)]
    pub exempt_roles: Vec<RoleId>,
    #[serde(default)]
    pub exempt_channels: Vec<ChannelId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateReportRequest {
    pub target: ReportTarget,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdateReportRequest {
    pub status: ReportStatus,
}

// ─── webhooks / bots ──────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateWebhookRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateWebhookRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub avatar: Patch<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<ChannelId>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExecuteWebhookRequest {
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub embeds: Vec<Embed>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateApplicationRequest {
    /// Bot username.
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub public: bool,
    #[serde(default)]
    pub permissions: Permissions,
}

/// `PATCH /applications/{app_id}` (owner only).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateApplicationRequest {
    /// New bot username.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Permissions>,
    /// Upload id (`kind=avatar`) for the bot's avatar.
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub avatar: Patch<String>,
    /// HTTPS endpoint for interaction delivery (stored; gateway delivery is primary).
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub interactions_url: Patch<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewCommand {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub options: Vec<CommandOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_member_permissions: Option<Permissions>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AddBotRequest {
    pub application_id: UserId,
    #[serde(default)]
    pub permissions: Permissions,
}

/// Client invokes a slash command.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InvokeCommandRequest {
    pub command_id: CommandId,
    pub channel_id: ChannelId,
    #[serde(default)]
    pub options: Vec<InteractionOptionValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
}

/// Bot responds to an interaction.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InteractionResponse {
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub embeds: Vec<Embed>,
    #[serde(default)]
    pub ephemeral: bool,
}

// ─── e2ee ─────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegisterDeviceRequest {
    pub name: String,
    pub identity_key: Bytes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cross_signature: Option<Bytes>,
}

/// Rename one of your E2EE devices.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdateDeviceRequest {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetCrossSigningRequest {
    pub master_key: Bytes,
    /// Re-signatures for existing devices `(device, signature)`.
    #[serde(default)]
    pub device_signatures: Vec<(DeviceId, Bytes)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UploadKeyPackagesRequest {
    pub key_packages: Vec<Bytes>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeyPackageCount {
    pub count: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClaimKeyPackagesRequest {
    pub users: Vec<UserId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClaimedKeyPackage {
    pub user_id: UserId,
    pub device_id: DeviceId,
    pub key_package: Bytes,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PostMlsRequest {
    pub kind: MlsEnvelopeKind,
    pub payload: Bytes,
    /// For handshakes: epoch the commit was created in. The server accepts only
    /// one commit per epoch (first wins) to linearise group state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<u64>,
    /// For welcomes: the devices that should receive it.
    #[serde(default)]
    pub recipients: Vec<DeviceId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PostMlsResponse {
    pub seq: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MlsQuery {
    #[serde(default)]
    pub after_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// `GET /e2ee/welcomes` paging. Welcomes are ordered by `(channel, seq)`; to
/// fetch the next page pass the channel (`group_id`) and `seq` of the last
/// welcome received. `limit` defaults to 200 (max 500).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WelcomesQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_channel: Option<ChannelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PutKeyBackupRequest {
    pub version: u32,
    pub kdf_params: serde_json::Value,
    pub ciphertext: Bytes,
}

// ─── admin ────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AdminUserQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_only: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdminUser {
    pub user: User,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub created_at: Timestamp,
    pub approved: bool,
    pub disabled: bool,
    pub guild_count: u32,
    pub storage_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AdminUpdateUser {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_admin: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AdminUpdateInstance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration: Option<RegistrationMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_upload_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InstanceInvite {
    pub code: String,
    pub uses: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
    pub created_by: UserId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoticeRequest {
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateEffectRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub renderer: EffectRenderer,
    #[serde(default)]
    pub pack: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateDecorationRequest {
    pub name: String,
    pub upload_id: AttachmentId,
    #[serde(default)]
    pub pack: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_semantics() {
        let r: UpdateProfileRequest =
            serde_json::from_str(r#"{"bio":null,"pronouns":"they/them"}"#).unwrap();
        assert_eq!(r.bio, Patch::Clear);
        assert_eq!(r.pronouns, Patch::Set("they/them".into()));
        assert_eq!(r.display_name, Patch::Keep);
        let s = serde_json::to_string(&UpdateProfileRequest {
            pronouns: Patch::Set("x".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(s, r#"{"pronouns":"x"}"#);
    }

    #[test]
    fn login_response_untagged() {
        let m: LoginResponse =
            serde_json::from_str(r#"{"mfa":{"ticket":"t","totp":true,"webauthn":false}}"#).unwrap();
        assert!(matches!(m, LoginResponse::Mfa { .. }));
    }
}
