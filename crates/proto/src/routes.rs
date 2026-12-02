//! REST route table. Each constant is an axum 0.8 path pattern (relative to
//! [`API_PREFIX`]) that the server mounts verbatim; clients format them with
//! [`path`]. Request/response types are noted in each doc comment.
//!
//! Authentication: `Authorization: Bearer <token>` (or the `mk_session` cookie
//! plus `X-CSRF-Token` header for the web client). Routes marked *public*
//! need no auth.

pub const API_PREFIX: &str = "/api/v1";
/// WebSocket gateway: `wss://host/gateway?encoding=json|msgpack`.
pub const GATEWAY: &str = "/gateway";
/// Media serving: `GET /media/{*key}` (public but unguessable keys; E2EE blobs are ciphertext).
pub const MEDIA: &str = "/media/{*key}";
/// Proxied external GIFs.
pub const GIF_PROXY: &str = "/gifs/proxy/{*path}";

pub fn media_url(base: &str, key: &str) -> String {
    format!("{}/media/{}", base.trim_end_matches('/'), key)
}

/// Substitute `{name}` placeholders in order.
pub fn path(pattern: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::from(API_PREFIX);
    let mut it = args.iter();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '{' {
            for c2 in chars.by_ref() {
                if c2 == '}' {
                    break;
                }
            }
            if let Some(a) = it.next() {
                out.push_str(&encode_segment(&a.to_string()));
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn encode_segment(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ── instance ───────────────────────────────────────────────────────────────
/// GET → `InstanceInfo` (public)
pub const INSTANCE: &str = "/instance";
/// GET → `CosmeticsCatalog` (public)
pub const COSMETICS: &str = "/cosmetics";
/// GET `?q=&offset=` → `Vec<GuildPreview>`
pub const DISCOVERY: &str = "/discovery";

// ── auth ───────────────────────────────────────────────────────────────────
/// POST `RegisterRequest` → `AuthResponse` (public)
pub const AUTH_REGISTER: &str = "/auth/register";
/// POST `LoginRequest` → `LoginResponse` (public)
pub const AUTH_LOGIN: &str = "/auth/login";
/// POST `MfaTotpRequest` → `AuthResponse` (public)
pub const AUTH_MFA_TOTP: &str = "/auth/mfa/totp";
/// POST → 204 (revokes current session)
pub const AUTH_LOGOUT: &str = "/auth/logout";
/// GET → `Vec<SessionInfo>`
pub const AUTH_SESSIONS: &str = "/auth/sessions";
/// DELETE → 204
pub const AUTH_SESSION: &str = "/auth/sessions/{session_id}";
/// POST → `TotpSetupResponse`
pub const AUTH_TOTP_SETUP: &str = "/auth/totp/setup";
/// POST `TotpEnableRequest` → `RecoveryCodesResponse`
pub const AUTH_TOTP_ENABLE: &str = "/auth/totp/enable";
/// POST `PasswordConfirm` → 204
pub const AUTH_TOTP_DISABLE: &str = "/auth/totp/disable";
/// POST `ChangePasswordRequest` → 204
pub const AUTH_PASSWORD: &str = "/auth/password";
/// POST → `WebauthnStartResponse`
pub const AUTH_WEBAUTHN_REGISTER_START: &str = "/auth/webauthn/register/start";
/// POST `WebauthnFinishRequest` → 204
pub const AUTH_WEBAUTHN_REGISTER_FINISH: &str = "/auth/webauthn/register/finish";
/// POST `{ticket?}` → `WebauthnStartResponse` (public)
pub const AUTH_WEBAUTHN_LOGIN_START: &str = "/auth/webauthn/login/start";
/// POST `WebauthnFinishRequest` → `AuthResponse` (public)
pub const AUTH_WEBAUTHN_LOGIN_FINISH: &str = "/auth/webauthn/login/finish";
/// GET → `Vec<PasskeyInfo>` (the caller's passkeys, oldest first)
pub const AUTH_WEBAUTHN_CREDENTIALS: &str = "/auth/webauthn/credentials";
/// PATCH `UpdatePasskeyRequest` → `PasskeyInfo`; DELETE `PasswordConfirm` → 204
pub const AUTH_WEBAUTHN_CREDENTIAL: &str = "/auth/webauthn/credentials/{credential_id}";
/// POST `DesktopLoginStart` → `DesktopLoginStarted` (public). Desktop app asks
/// to sign in through the system browser (passkeys, SSO-style flows).
pub const AUTH_DESKTOP_START: &str = "/auth/desktop/start";
/// GET → `DesktopLoginInfo` (authenticated): what the browser is approving.
pub const AUTH_DESKTOP_REQUEST: &str = "/auth/desktop/requests/{request_id}";
/// POST `DesktopLoginApprove` → `DesktopLoginApproved` (authenticated, human).
pub const AUTH_DESKTOP_APPROVE: &str = "/auth/desktop/requests/{request_id}/approve";
/// POST `DesktopLoginExchange` → `AuthResponse` (public; PKCE-verified).
pub const AUTH_DESKTOP_EXCHANGE: &str = "/auth/desktop/exchange";

// ── users ──────────────────────────────────────────────────────────────────
/// GET → `CurrentUser`; PATCH `UpdateProfileRequest` → `CurrentUser`
pub const ME: &str = "/users/@me";
/// GET/PUT `UserSettings`
pub const ME_SETTINGS: &str = "/users/@me/settings";
/// GET `?guild_id=` → `UserProfile`
pub const USER_PROFILE: &str = "/users/{user_id}/profile";
/// GET → `Vec<Relationship>`
pub const ME_RELATIONSHIPS: &str = "/users/@me/relationships";
/// PUT `SetRelationshipRequest` → 204; DELETE → 204
pub const ME_RELATIONSHIP: &str = "/users/@me/relationships/{user_id}";
/// POST `FriendRequest` → 204
pub const ME_FRIEND_REQUESTS: &str = "/users/@me/friend-requests";
/// GET → `Vec<Channel>` (DMs); POST `CreateDmRequest` → `Channel`
pub const ME_CHANNELS: &str = "/users/@me/channels";
/// DELETE → 204 (leave guild)
pub const ME_GUILD: &str = "/users/@me/guilds/{guild_id}";
/// GET → `Vec<Bookmark>`
pub const ME_BOOKMARKS: &str = "/users/@me/bookmarks";
/// PUT `BookmarkRequest` → 204; DELETE → 204
pub const ME_BOOKMARK: &str = "/users/@me/bookmarks/{channel_id}/{message_id}";
/// GET `?before=&limit=` → `Vec<Message>` (recent mentions inbox)
pub const ME_MENTIONS: &str = "/users/@me/mentions";
/// PUT `SetNotificationSettings` → 204 (channel_id may be a guild id)
pub const ME_NOTIFICATIONS: &str = "/users/@me/notifications/{target_id}";
/// GET → `Vec<Gif>`; POST `CreateGifRequest` → `Gif`
pub const ME_GIFS: &str = "/users/@me/gifs";

// ── uploads / media ────────────────────────────────────────────────────────
/// POST multipart(`file`) `?kind=UploadKind` → `UploadResponse`
pub const UPLOADS: &str = "/uploads";

// ── guilds ─────────────────────────────────────────────────────────────────
/// POST `CreateGuildRequest` → `GuildFull`
pub const GUILDS: &str = "/guilds";
/// GET → `Guild`; PATCH `UpdateGuildRequest` → `Guild`; DELETE → 204 (owner)
pub const GUILD: &str = "/guilds/{guild_id}";
/// GET → `Vec<Channel>`; POST `CreateChannelRequest` → `Channel`;
/// PATCH `Vec<PositionUpdate<ChannelId>>` → 204
pub const GUILD_CHANNELS: &str = "/guilds/{guild_id}/channels";
/// GET `MembersQuery` → `Vec<Member>`
pub const GUILD_MEMBERS: &str = "/guilds/{guild_id}/members";
/// PATCH `UpdateSelfMemberRequest` → `Member`
pub const GUILD_MEMBER_ME: &str = "/guilds/{guild_id}/members/@me";
/// GET → `Member`; PATCH `UpdateMemberRequest` → `Member`; DELETE (kick) `ReasonBody` → 204
pub const GUILD_MEMBER: &str = "/guilds/{guild_id}/members/{user_id}";
/// PUT → 204; DELETE → 204
pub const GUILD_MEMBER_ROLE: &str = "/guilds/{guild_id}/members/{user_id}/roles/{role_id}";
/// GET → `Vec<Role>`; POST `CreateRoleRequest` → `Role`;
/// PATCH `Vec<PositionUpdate<RoleId>>` → `Vec<Role>`
pub const GUILD_ROLES: &str = "/guilds/{guild_id}/roles";
/// PATCH `UpdateRoleRequest` → `Role`; DELETE → 204
pub const GUILD_ROLE: &str = "/guilds/{guild_id}/roles/{role_id}";
/// GET → `Vec<Ban>`
pub const GUILD_BANS: &str = "/guilds/{guild_id}/bans";
/// PUT `BanRequest` → 204; DELETE → 204
pub const GUILD_BAN: &str = "/guilds/{guild_id}/bans/{user_id}";
/// GET → `Vec<Invite>`
pub const GUILD_INVITES: &str = "/guilds/{guild_id}/invites";
/// GET `AuditLogQuery` → `Vec<AuditLogEntry>`
pub const GUILD_AUDIT_LOG: &str = "/guilds/{guild_id}/audit-log";
/// GET → `Vec<Emoji>`; POST `CreateEmojiRequest` → `Emoji`
pub const GUILD_EMOJIS: &str = "/guilds/{guild_id}/emojis";
/// PATCH `UpdateEmojiRequest` → `Emoji`; DELETE → 204
pub const GUILD_EMOJI: &str = "/guilds/{guild_id}/emojis/{emoji_id}";
/// GET → `Vec<Sticker>`; POST `CreateStickerRequest` → `Sticker`
pub const GUILD_STICKERS: &str = "/guilds/{guild_id}/stickers";
/// DELETE → 204
pub const GUILD_STICKER: &str = "/guilds/{guild_id}/stickers/{sticker_id}";
/// GET → `Vec<Sound>`; POST `CreateSoundRequest` → `Sound`
pub const GUILD_SOUNDS: &str = "/guilds/{guild_id}/sounds";
/// PATCH `UpdateSoundRequest` → `Sound`; DELETE → 204
pub const GUILD_SOUND: &str = "/guilds/{guild_id}/sounds/{sound_id}";
/// GET → `Vec<Gif>`; POST `CreateGifRequest` → `Gif`
pub const GUILD_GIFS: &str = "/guilds/{guild_id}/gifs";
/// GET → `Vec<ScheduledEvent>`; POST `CreateEventRequest` → `ScheduledEvent`
pub const GUILD_EVENTS: &str = "/guilds/{guild_id}/events";
/// PATCH `UpdateEventRequest` → `ScheduledEvent`; DELETE → 204
pub const GUILD_EVENT: &str = "/guilds/{guild_id}/events/{event_id}";
/// PUT → 204; DELETE → 204
pub const GUILD_EVENT_INTEREST: &str = "/guilds/{guild_id}/events/{event_id}/interested";
/// GET → `Onboarding`; PUT `Onboarding` → `Onboarding`
pub const GUILD_ONBOARDING: &str = "/guilds/{guild_id}/onboarding";
/// POST `CompleteOnboardingRequest` → `Member`
pub const GUILD_ONBOARDING_COMPLETE: &str = "/guilds/{guild_id}/onboarding/complete";
/// GET → `Vec<AutomodRule>`; POST `CreateAutomodRule` → `AutomodRule`
pub const GUILD_AUTOMOD: &str = "/guilds/{guild_id}/automod";
/// PATCH `CreateAutomodRule` → `AutomodRule`; DELETE → 204
pub const GUILD_AUTOMOD_RULE: &str = "/guilds/{guild_id}/automod/{rule_id}";
/// GET → `Vec<Webhook>`
pub const GUILD_WEBHOOKS: &str = "/guilds/{guild_id}/webhooks";
/// GET `SearchQuery` → `SearchResults`
pub const GUILD_SEARCH: &str = "/guilds/{guild_id}/messages/search";
/// PATCH `UpdateVoiceStateRequest` → 204 (user_id may be `@me`)
pub const GUILD_VOICE_STATE: &str = "/guilds/{guild_id}/voice-states/{user_id}";
/// GET → `Vec<ApplicationCommand>` usable in this guild
pub const GUILD_COMMANDS: &str = "/guilds/{guild_id}/commands";
/// POST `AddBotRequest` → `Member`
pub const GUILD_BOTS: &str = "/guilds/{guild_id}/bots";
/// GET → `Vec<Report>`
pub const GUILD_REPORTS: &str = "/guilds/{guild_id}/reports";
/// GET → `GuildPreview` (members only, or discoverable)
pub const GUILD_PREVIEW: &str = "/guilds/{guild_id}/preview";

// ── invites ────────────────────────────────────────────────────────────────
/// GET → `Invite` (public); POST → `GuildFull` (join); DELETE → 204.
/// `code` may also be a vanity code, or the id of a discoverable guild.
pub const INVITE: &str = "/invites/{code}";

// ── channels ───────────────────────────────────────────────────────────────
/// GET → `Channel`; PATCH `UpdateChannelRequest` → `Channel`; DELETE → 204
pub const CHANNEL: &str = "/channels/{channel_id}";
/// PUT `SetOverwriteRequest` → 204; DELETE → 204. `kind` = `role` | `member`.
pub const CHANNEL_OVERWRITE: &str = "/channels/{channel_id}/overwrites/{kind}/{target_id}";
/// GET `MessagesQuery` → `Vec<Message>` (newest first); POST `CreateMessageRequest` → `Message`
pub const CHANNEL_MESSAGES: &str = "/channels/{channel_id}/messages";
/// GET → `Message`; PATCH `EditMessageRequest` → `Message`; DELETE → 204
pub const CHANNEL_MESSAGE: &str = "/channels/{channel_id}/messages/{message_id}";
/// POST `BulkDeleteRequest` → 204
pub const CHANNEL_BULK_DELETE: &str = "/channels/{channel_id}/messages/bulk-delete";
/// POST `AckRequest` → 204
pub const CHANNEL_ACK: &str = "/channels/{channel_id}/ack";
/// PUT `?burst=` → 204; DELETE → 204
pub const REACTION_ME: &str = "/channels/{channel_id}/messages/{message_id}/reactions/{emoji}/@me";
/// GET → `Vec<User>`; DELETE (all of emoji, MANAGE_MESSAGES) → 204
pub const REACTION: &str = "/channels/{channel_id}/messages/{message_id}/reactions/{emoji}";
/// DELETE (others' reaction, MANAGE_MESSAGES) → 204
pub const REACTION_USER: &str =
    "/channels/{channel_id}/messages/{message_id}/reactions/{emoji}/{user_id}";
/// DELETE → 204
pub const REACTIONS: &str = "/channels/{channel_id}/messages/{message_id}/reactions";
/// POST → 204
pub const CROSSPOST: &str = "/channels/{channel_id}/messages/{message_id}/crosspost";
/// POST `CreateThreadRequest` → `Channel` (thread from message)
pub const MESSAGE_THREADS: &str = "/channels/{channel_id}/messages/{message_id}/threads";
/// GET `?archived=` → `Vec<Channel>`; POST `CreateThreadRequest` → `Channel`
pub const CHANNEL_THREADS: &str = "/channels/{channel_id}/threads";
/// PUT → 204 (join) ; DELETE → 204 (leave)
pub const THREAD_MEMBER_ME: &str = "/channels/{channel_id}/thread-members/@me";
/// GET → `Vec<Message>`
pub const CHANNEL_PINS: &str = "/channels/{channel_id}/pins";
/// PUT → 204; DELETE → 204
pub const CHANNEL_PIN: &str = "/channels/{channel_id}/pins/{message_id}";
/// POST → 204
pub const CHANNEL_TYPING: &str = "/channels/{channel_id}/typing";
/// POST `CreateInviteRequest` → `Invite`
pub const CHANNEL_INVITES: &str = "/channels/{channel_id}/invites";
/// GET → `Vec<Webhook>`; POST `CreateWebhookRequest` → `Webhook`
pub const CHANNEL_WEBHOOKS: &str = "/channels/{channel_id}/webhooks";
/// POST `FollowChannelRequest` → 204
pub const CHANNEL_FOLLOWERS: &str = "/channels/{channel_id}/followers";
/// PUT → 204; DELETE → 204
pub const POLL_VOTE: &str = "/channels/{channel_id}/polls/{message_id}/answers/{answer_id}";
/// POST → `Message` (end poll early)
pub const POLL_EXPIRE: &str = "/channels/{channel_id}/polls/{message_id}/expire";
/// POST `PlaySoundRequest` → 204 (must be in the voice channel)
pub const CHANNEL_SOUNDBOARD: &str = "/channels/{channel_id}/soundboard";
/// PUT → 204; DELETE → 204 (group DM)
pub const CHANNEL_RECIPIENT: &str = "/channels/{channel_id}/recipients/{user_id}";

// ── expressions (global) ───────────────────────────────────────────────────
/// GET → `Vec<Sound>` instance default sounds
pub const DEFAULT_SOUNDS: &str = "/sounds/default";
/// GET `GifSearchQuery` → `GifSearchResponse`
pub const GIF_SEARCH: &str = "/gifs/search";
/// GET → `GifSearchResponse` (trending from provider + recent library)
pub const GIF_TRENDING: &str = "/gifs/trending";
/// DELETE → 204 (own GIF or guild GIF with MANAGE_EXPRESSIONS)
pub const GIF: &str = "/gifs/{gif_id}";
/// GET → `Sticker` (any sticker you can see)
pub const STICKER: &str = "/stickers/{sticker_id}";

// ── webhooks ───────────────────────────────────────────────────────────────
/// PATCH `UpdateWebhookRequest` → `Webhook`; DELETE → 204
pub const WEBHOOK: &str = "/webhooks/{webhook_id}";
/// POST `ExecuteWebhookRequest` → `Message` (public, token-authenticated)
pub const WEBHOOK_EXECUTE: &str = "/webhooks/{webhook_id}/{token}";

// ── applications / bots ────────────────────────────────────────────────────
/// GET → `Vec<BotApplication>`; POST `CreateApplicationRequest` → `BotApplication`
pub const APPLICATIONS: &str = "/applications";
/// GET → `BotApplication`; PATCH; DELETE → 204
pub const APPLICATION: &str = "/applications/{app_id}";
/// POST → `BotApplication` with new token
pub const APPLICATION_RESET_TOKEN: &str = "/applications/{app_id}/reset-token";
/// PUT `Vec<NewCommand>` → `Vec<ApplicationCommand>` (global)
pub const APPLICATION_COMMANDS: &str = "/applications/{app_id}/commands";
/// PUT `Vec<NewCommand>` → `Vec<ApplicationCommand>`
pub const APPLICATION_GUILD_COMMANDS: &str = "/applications/{app_id}/guilds/{guild_id}/commands";
/// POST `InvokeCommandRequest` → 204
pub const INTERACTIONS: &str = "/interactions";
/// POST `InteractionResponse` → `Message` (bot only, token auth)
pub const INTERACTION_CALLBACK: &str = "/interactions/{interaction_id}/{token}/callback";

// ── reports ────────────────────────────────────────────────────────────────
/// POST `CreateReportRequest` → `Report`
pub const REPORTS: &str = "/reports";
/// PATCH `UpdateReportRequest` → `Report`
pub const REPORT: &str = "/reports/{report_id}";

// ── e2ee ───────────────────────────────────────────────────────────────────
/// POST `RegisterDeviceRequest` → `Device` (binds current session to device)
pub const E2EE_DEVICES: &str = "/e2ee/devices";
/// PATCH `UpdateDeviceRequest` → `Device` (own devices); DELETE → 204
pub const E2EE_DEVICE: &str = "/e2ee/devices/{device_id}";
/// GET → `Vec<Device>`
pub const USER_DEVICES: &str = "/users/{user_id}/devices";
/// GET → `CrossSigningKey`
pub const USER_CROSS_SIGNING: &str = "/users/{user_id}/cross-signing";
/// PUT `SetCrossSigningRequest` → 204
pub const E2EE_CROSS_SIGNING: &str = "/e2ee/cross-signing";
/// POST `UploadKeyPackagesRequest` → `KeyPackageCount`; GET → `KeyPackageCount`
pub const E2EE_KEY_PACKAGES: &str = "/e2ee/key-packages";
/// POST `ClaimKeyPackagesRequest` → `Vec<ClaimedKeyPackage>`
pub const E2EE_KEY_PACKAGES_CLAIM: &str = "/e2ee/key-packages/claim";
/// GET `MlsQuery` → `Vec<MlsEnvelope>`; POST `PostMlsRequest` → `PostMlsResponse`.
/// `group` = channel id.
pub const E2EE_GROUP_MESSAGES: &str = "/e2ee/groups/{channel_id}/messages";
/// GET `WelcomesQuery` → `Vec<MlsEnvelope>` welcomes pending for the current
/// device, ordered by (channel, seq); page with `after_channel` + `after_seq`.
pub const E2EE_WELCOMES: &str = "/e2ee/welcomes";
/// DELETE → 204: the current device has processed this welcome (it is no
/// longer listed for it, and is deleted once every recipient has acked).
pub const E2EE_WELCOME: &str = "/e2ee/welcomes/{channel_id}/{seq}";
/// GET → `KeyBackup`; PUT `PutKeyBackupRequest` → 204; DELETE → 204
pub const E2EE_BACKUP: &str = "/e2ee/backup";

// ── admin ──────────────────────────────────────────────────────────────────
/// GET → `InstanceStats`
pub const ADMIN_STATS: &str = "/admin/stats";
/// GET `AdminUserQuery` → `Vec<AdminUser>`
pub const ADMIN_USERS: &str = "/admin/users";
/// PATCH `AdminUpdateUser` → `AdminUser`; DELETE → 204
pub const ADMIN_USER: &str = "/admin/users/{user_id}";
/// GET → `Vec<GuildPreview>`
pub const ADMIN_GUILDS: &str = "/admin/guilds";
/// DELETE → 204
pub const ADMIN_GUILD: &str = "/admin/guilds/{guild_id}";
/// GET → `InstanceInfo`; PATCH `AdminUpdateInstance` → `InstanceInfo`
pub const ADMIN_INSTANCE: &str = "/admin/instance";
/// GET → `Vec<InstanceInvite>`; POST `CreateInviteRequest` → `InstanceInvite`
pub const ADMIN_INVITES: &str = "/admin/invites";
/// DELETE → 204
pub const ADMIN_INVITE: &str = "/admin/invites/{code}";
/// GET → `Vec<Report>`
pub const ADMIN_REPORTS: &str = "/admin/reports";
/// POST `NoticeRequest` → 204
pub const ADMIN_NOTICE: &str = "/admin/notice";
/// POST `CreateEffectRequest` → `ProfileEffect`
pub const ADMIN_EFFECTS: &str = "/admin/cosmetics/effects";
/// DELETE → 204
pub const ADMIN_EFFECT: &str = "/admin/cosmetics/effects/{effect_id}";
/// POST `CreateDecorationRequest` → `AvatarDecoration`
pub const ADMIN_DECORATIONS: &str = "/admin/cosmetics/decorations";
/// DELETE → 204
pub const ADMIN_DECORATION: &str = "/admin/cosmetics/decorations/{decoration_id}";
/// POST `CreateSoundRequest` → `Sound` (instance default sound)
pub const ADMIN_SOUNDS: &str = "/admin/sounds";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_paths() {
        assert_eq!(
            path(GUILD_ROLE, &[&"g1", &"r 2"]),
            "/api/v1/guilds/g1/roles/r%202"
        );
        assert_eq!(
            path(REACTION_ME, &[&"c", &"m", &"👍"]),
            "/api/v1/channels/c/messages/m/reactions/%F0%9F%91%8D/@me"
        );
        assert_eq!(path(ME, &[]), "/api/v1/users/@me");
    }
}
