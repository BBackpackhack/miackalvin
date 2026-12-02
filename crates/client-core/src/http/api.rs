//! One typed helper per route in [`miackalvin_proto::routes`].
//!
//! The `endpoints!` macro keeps this table declarative:
//! `fn name(args) -> Ret = METHOD ROUTE[path args] query(expr) body(expr);`

use super::{Http, Method, encode_body, encode_query};
use crate::error::Result;
use miackalvin_proto::models::*;
use miackalvin_proto::permissions::OverwriteTarget;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use serde::Serialize;

macro_rules! opt_query {
    () => {
        None
    };
    ($q:expr) => {
        Some(encode_query($q)?)
    };
}

macro_rules! opt_body {
    () => {
        None
    };
    ($b:expr) => {
        Some(encode_body($b)?)
    };
}

macro_rules! endpoints {
    ($(
        $(#[$meta:meta])*
        fn $name:ident ( $($arg:ident : $argty:ty),* $(,)? ) -> $ret:ty
            = $method:ident $route:ident [ $($p:expr),* ] $(query($q:expr))? $(body($b:expr))? ;
    )*) => {
        impl Http {$(
            $(#[$meta])*
            pub async fn $name(&self, $($arg: $argty),*) -> Result<$ret> {
                let query: Option<String> = opt_query!($($q)?);
                let body: Option<String> = opt_body!($($b)?);
                // Built before awaiting: the `&dyn Display` array is not
                // `Send`, and these futures are spawned on native runtimes.
                let path = r::path(r::$route, &[$(&$p),*]);
                self.call(Method::$method, path, query, body).await
            }
        )*}
    };
}

/// `?guild_id=` for profile lookups.
#[derive(Serialize)]
struct GuildIdQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    guild_id: Option<GuildId>,
}

#[derive(Serialize)]
struct BurstQuery {
    burst: bool,
}

#[derive(Serialize)]
struct ArchivedQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    archived: Option<bool>,
}

#[derive(Serialize)]
struct MentionsQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<MessageId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<u32>,
}

#[derive(Serialize)]
struct TicketBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    ticket: Option<String>,
}

endpoints! {
    // ── instance ──────────────────────────────────────────────────────────
    /// `GET /instance` (public).
    fn instance() -> InstanceInfo = Get INSTANCE[];
    /// `GET /cosmetics` (public).
    fn cosmetics() -> CosmeticsCatalog = Get COSMETICS[];
    /// `GET /discovery`.
    fn discovery(q: &DiscoveryQuery) -> Vec<GuildPreview> = Get DISCOVERY[] query(q);

    // ── auth ──────────────────────────────────────────────────────────────
    fn register(req: &RegisterRequest) -> AuthResponse = Post AUTH_REGISTER[] body(req);
    /// Returns either a session or an MFA challenge.
    fn login(req: &LoginRequest) -> LoginResponse = Post AUTH_LOGIN[] body(req);
    /// Second factor: TOTP code or recovery code.
    fn mfa_totp(req: &MfaTotpRequest) -> AuthResponse = Post AUTH_MFA_TOTP[] body(req);
    fn logout() -> () = Post AUTH_LOGOUT[];
    fn sessions() -> Vec<SessionInfo> = Get AUTH_SESSIONS[];
    fn revoke_session(id: SessionId) -> () = Delete AUTH_SESSION[id];
    fn totp_setup() -> TotpSetupResponse = Post AUTH_TOTP_SETUP[];
    fn totp_enable(req: &TotpEnableRequest) -> RecoveryCodesResponse = Post AUTH_TOTP_ENABLE[] body(req);
    fn totp_disable(req: &PasswordConfirm) -> () = Post AUTH_TOTP_DISABLE[] body(req);
    fn change_password(req: &ChangePasswordRequest) -> () = Post AUTH_PASSWORD[] body(req);
    fn webauthn_register_start() -> WebauthnStartResponse = Post AUTH_WEBAUTHN_REGISTER_START[];
    fn webauthn_register_finish(req: &WebauthnFinishRequest) -> () = Post AUTH_WEBAUTHN_REGISTER_FINISH[] body(req);
    fn webauthn_login_start(ticket: Option<String>) -> WebauthnStartResponse
        = Post AUTH_WEBAUTHN_LOGIN_START[] body(&TicketBody { ticket });
    fn webauthn_login_finish(req: &WebauthnFinishRequest) -> AuthResponse = Post AUTH_WEBAUTHN_LOGIN_FINISH[] body(req);
    /// The caller's passkeys (oldest first).
    fn passkeys() -> Vec<PasskeyInfo> = Get AUTH_WEBAUTHN_CREDENTIALS[];
    /// Desktop: start signing in through the system browser.
    fn desktop_login_start(req: &DesktopLoginStart) -> DesktopLoginStarted = Post AUTH_DESKTOP_START[] body(req);
    /// Browser: what a desktop sign-in request is for.
    fn desktop_login_info(request_id: &str) -> DesktopLoginInfo = Get AUTH_DESKTOP_REQUEST[request_id];
    /// Browser: approve a desktop sign-in with the code the app shows.
    fn desktop_login_approve(request_id: &str, req: &DesktopLoginApprove) -> DesktopLoginApproved
        = Post AUTH_DESKTOP_APPROVE[request_id] body(req);
    /// Desktop: redeem the hand-back code with the PKCE verifier.
    fn desktop_login_exchange(req: &DesktopLoginExchange) -> AuthResponse = Post AUTH_DESKTOP_EXCHANGE[] body(req);
    fn rename_passkey(id: uuid::Uuid, req: &UpdatePasskeyRequest) -> PasskeyInfo
        = Patch AUTH_WEBAUTHN_CREDENTIAL[id] body(req);
    /// Requires the account password.
    fn delete_passkey(id: uuid::Uuid, req: &PasswordConfirm) -> () = Delete AUTH_WEBAUTHN_CREDENTIAL[id] body(req);

    // ── users ─────────────────────────────────────────────────────────────
    fn me() -> CurrentUser = Get ME[];
    fn update_me(req: &UpdateProfileRequest) -> CurrentUser = Patch ME[] body(req);
    fn settings() -> UserSettings = Get ME_SETTINGS[];
    fn put_settings(s: &UserSettings) -> UserSettings = Put ME_SETTINGS[] body(s);
    fn user_profile(user: UserId, guild_id: Option<GuildId>) -> UserProfile
        = Get USER_PROFILE[user] query(&GuildIdQuery { guild_id });
    fn relationships() -> Vec<Relationship> = Get ME_RELATIONSHIPS[];
    fn set_relationship(user: UserId, req: &SetRelationshipRequest) -> () = Put ME_RELATIONSHIP[user] body(req);
    fn remove_relationship(user: UserId) -> () = Delete ME_RELATIONSHIP[user];
    fn send_friend_request(req: &FriendRequest) -> () = Post ME_FRIEND_REQUESTS[] body(req);
    fn dm_channels() -> Vec<Channel> = Get ME_CHANNELS[];
    fn create_dm(req: &CreateDmRequest) -> Channel = Post ME_CHANNELS[] body(req);
    fn leave_guild(guild: GuildId) -> () = Delete ME_GUILD[guild];
    fn bookmarks() -> Vec<Bookmark> = Get ME_BOOKMARKS[];
    fn add_bookmark(channel: ChannelId, message: MessageId, req: &BookmarkRequest) -> ()
        = Put ME_BOOKMARK[channel, message] body(req);
    fn remove_bookmark(channel: ChannelId, message: MessageId) -> () = Delete ME_BOOKMARK[channel, message];
    fn mentions(before: Option<MessageId>, limit: Option<u32>) -> Vec<Message>
        = Get ME_MENTIONS[] query(&MentionsQuery { before, limit });
    /// `target` is a channel id or a guild id.
    fn set_notification_settings(target: uuid::Uuid, req: &SetNotificationSettings) -> ()
        = Put ME_NOTIFICATIONS[target] body(req);
    fn my_gifs() -> Vec<Gif> = Get ME_GIFS[];
    fn create_my_gif(req: &CreateGifRequest) -> Gif = Post ME_GIFS[] body(req);

    // ── guilds ────────────────────────────────────────────────────────────
    fn create_guild(req: &CreateGuildRequest) -> GuildFull = Post GUILDS[] body(req);
    fn guild(guild: GuildId) -> Guild = Get GUILD[guild];
    fn update_guild(guild: GuildId, req: &UpdateGuildRequest) -> Guild = Patch GUILD[guild] body(req);
    fn delete_guild(guild: GuildId) -> () = Delete GUILD[guild];
    fn guild_channels(guild: GuildId) -> Vec<Channel> = Get GUILD_CHANNELS[guild];
    fn create_channel(guild: GuildId, req: &CreateChannelRequest) -> Channel = Post GUILD_CHANNELS[guild] body(req);
    fn reorder_channels(guild: GuildId, req: &[PositionUpdate<ChannelId>]) -> () = Patch GUILD_CHANNELS[guild] body(req);
    fn guild_members(guild: GuildId, q: &MembersQuery) -> Vec<Member> = Get GUILD_MEMBERS[guild] query(q);
    fn update_self_member(guild: GuildId, req: &UpdateSelfMemberRequest) -> Member = Patch GUILD_MEMBER_ME[guild] body(req);
    fn guild_member(guild: GuildId, user: UserId) -> Member = Get GUILD_MEMBER[guild, user];
    fn update_member(guild: GuildId, user: UserId, req: &UpdateMemberRequest) -> Member
        = Patch GUILD_MEMBER[guild, user] body(req);
    fn kick_member(guild: GuildId, user: UserId, req: &ReasonBody) -> () = Delete GUILD_MEMBER[guild, user] body(req);
    fn add_member_role(guild: GuildId, user: UserId, role: RoleId) -> () = Put GUILD_MEMBER_ROLE[guild, user, role];
    fn remove_member_role(guild: GuildId, user: UserId, role: RoleId) -> () = Delete GUILD_MEMBER_ROLE[guild, user, role];
    fn roles(guild: GuildId) -> Vec<Role> = Get GUILD_ROLES[guild];
    fn create_role(guild: GuildId, req: &CreateRoleRequest) -> Role = Post GUILD_ROLES[guild] body(req);
    fn reorder_roles(guild: GuildId, req: &[PositionUpdate<RoleId>]) -> Vec<Role> = Patch GUILD_ROLES[guild] body(req);
    fn update_role(guild: GuildId, role: RoleId, req: &UpdateRoleRequest) -> Role = Patch GUILD_ROLE[guild, role] body(req);
    fn delete_role(guild: GuildId, role: RoleId) -> () = Delete GUILD_ROLE[guild, role];
    fn bans(guild: GuildId) -> Vec<Ban> = Get GUILD_BANS[guild];
    fn ban(guild: GuildId, user: UserId, req: &BanRequest) -> () = Put GUILD_BAN[guild, user] body(req);
    fn unban(guild: GuildId, user: UserId) -> () = Delete GUILD_BAN[guild, user];
    fn guild_invites(guild: GuildId) -> Vec<Invite> = Get GUILD_INVITES[guild];
    fn audit_log(guild: GuildId, q: &AuditLogQuery) -> Vec<AuditLogEntry> = Get GUILD_AUDIT_LOG[guild] query(q);
    fn emojis(guild: GuildId) -> Vec<Emoji> = Get GUILD_EMOJIS[guild];
    fn create_emoji(guild: GuildId, req: &CreateEmojiRequest) -> Emoji = Post GUILD_EMOJIS[guild] body(req);
    fn update_emoji(guild: GuildId, emoji: EmojiId, req: &UpdateEmojiRequest) -> Emoji
        = Patch GUILD_EMOJI[guild, emoji] body(req);
    fn delete_emoji(guild: GuildId, emoji: EmojiId) -> () = Delete GUILD_EMOJI[guild, emoji];
    fn stickers(guild: GuildId) -> Vec<Sticker> = Get GUILD_STICKERS[guild];
    fn create_sticker(guild: GuildId, req: &CreateStickerRequest) -> Sticker = Post GUILD_STICKERS[guild] body(req);
    fn delete_sticker(guild: GuildId, sticker: StickerId) -> () = Delete GUILD_STICKER[guild, sticker];
    fn sounds(guild: GuildId) -> Vec<Sound> = Get GUILD_SOUNDS[guild];
    fn create_sound(guild: GuildId, req: &CreateSoundRequest) -> Sound = Post GUILD_SOUNDS[guild] body(req);
    fn update_sound(guild: GuildId, sound: SoundId, req: &UpdateSoundRequest) -> Sound
        = Patch GUILD_SOUND[guild, sound] body(req);
    fn delete_sound(guild: GuildId, sound: SoundId) -> () = Delete GUILD_SOUND[guild, sound];
    fn guild_gifs(guild: GuildId) -> Vec<Gif> = Get GUILD_GIFS[guild];
    fn create_guild_gif(guild: GuildId, req: &CreateGifRequest) -> Gif = Post GUILD_GIFS[guild] body(req);
    fn events(guild: GuildId) -> Vec<ScheduledEvent> = Get GUILD_EVENTS[guild];
    fn create_event(guild: GuildId, req: &CreateEventRequest) -> ScheduledEvent = Post GUILD_EVENTS[guild] body(req);
    fn update_event(guild: GuildId, event: EventId, req: &UpdateEventRequest) -> ScheduledEvent
        = Patch GUILD_EVENT[guild, event] body(req);
    fn delete_event(guild: GuildId, event: EventId) -> () = Delete GUILD_EVENT[guild, event];
    fn mark_event_interested(guild: GuildId, event: EventId) -> () = Put GUILD_EVENT_INTEREST[guild, event];
    fn unmark_event_interested(guild: GuildId, event: EventId) -> () = Delete GUILD_EVENT_INTEREST[guild, event];
    fn onboarding(guild: GuildId) -> Onboarding = Get GUILD_ONBOARDING[guild];
    fn put_onboarding(guild: GuildId, req: &Onboarding) -> Onboarding = Put GUILD_ONBOARDING[guild] body(req);
    fn complete_onboarding(guild: GuildId, req: &CompleteOnboardingRequest) -> Member
        = Post GUILD_ONBOARDING_COMPLETE[guild] body(req);
    fn automod_rules(guild: GuildId) -> Vec<AutomodRule> = Get GUILD_AUTOMOD[guild];
    fn create_automod_rule(guild: GuildId, req: &CreateAutomodRule) -> AutomodRule = Post GUILD_AUTOMOD[guild] body(req);
    fn update_automod_rule(guild: GuildId, rule: AutomodRuleId, req: &CreateAutomodRule) -> AutomodRule
        = Patch GUILD_AUTOMOD_RULE[guild, rule] body(req);
    fn delete_automod_rule(guild: GuildId, rule: AutomodRuleId) -> () = Delete GUILD_AUTOMOD_RULE[guild, rule];
    fn guild_webhooks(guild: GuildId) -> Vec<Webhook> = Get GUILD_WEBHOOKS[guild];
    fn search(guild: GuildId, q: &SearchQuery) -> SearchResults = Get GUILD_SEARCH[guild] query(q);
    fn guild_commands(guild: GuildId) -> Vec<ApplicationCommand> = Get GUILD_COMMANDS[guild];
    fn add_bot(guild: GuildId, req: &AddBotRequest) -> Member = Post GUILD_BOTS[guild] body(req);
    fn guild_reports(guild: GuildId) -> Vec<Report> = Get GUILD_REPORTS[guild];
    fn guild_preview(guild: GuildId) -> GuildPreview = Get GUILD_PREVIEW[guild];

    // ── invites ───────────────────────────────────────────────────────────
    /// Invite preview (public).
    fn invite(code: &str) -> Invite = Get INVITE[code];
    /// Join the guild behind an invite.
    fn join_invite(code: &str) -> GuildFull = Post INVITE[code];
    fn delete_invite(code: &str) -> () = Delete INVITE[code];

    // ── channels ──────────────────────────────────────────────────────────
    fn channel(channel: ChannelId) -> Channel = Get CHANNEL[channel];
    fn update_channel(channel: ChannelId, req: &UpdateChannelRequest) -> Channel = Patch CHANNEL[channel] body(req);
    fn delete_channel(channel: ChannelId) -> () = Delete CHANNEL[channel];
    /// History page, newest first.
    fn messages(channel: ChannelId, q: &MessagesQuery) -> Vec<Message> = Get CHANNEL_MESSAGES[channel] query(q);
    fn create_message(channel: ChannelId, req: &CreateMessageRequest) -> Message
        = Post CHANNEL_MESSAGES[channel] body(req);
    fn message(channel: ChannelId, message: MessageId) -> Message = Get CHANNEL_MESSAGE[channel, message];
    fn edit_message(channel: ChannelId, message: MessageId, req: &EditMessageRequest) -> Message
        = Patch CHANNEL_MESSAGE[channel, message] body(req);
    fn delete_message(channel: ChannelId, message: MessageId) -> () = Delete CHANNEL_MESSAGE[channel, message];
    fn bulk_delete(channel: ChannelId, req: &BulkDeleteRequest) -> () = Post CHANNEL_BULK_DELETE[channel] body(req);
    fn ack(channel: ChannelId, req: &AckRequest) -> () = Post CHANNEL_ACK[channel] body(req);
    fn add_reaction(channel: ChannelId, message: MessageId, emoji: &ReactionEmoji, burst: bool) -> ()
        = Put REACTION_ME[channel, message, emoji.key()] query(&BurstQuery { burst });
    fn remove_own_reaction(channel: ChannelId, message: MessageId, emoji: &ReactionEmoji) -> ()
        = Delete REACTION_ME[channel, message, emoji.key()];
    fn reaction_users(channel: ChannelId, message: MessageId, emoji: &ReactionEmoji) -> Vec<User>
        = Get REACTION[channel, message, emoji.key()];
    fn remove_emoji_reactions(channel: ChannelId, message: MessageId, emoji: &ReactionEmoji) -> ()
        = Delete REACTION[channel, message, emoji.key()];
    fn remove_user_reaction(channel: ChannelId, message: MessageId, emoji: &ReactionEmoji, user: UserId) -> ()
        = Delete REACTION_USER[channel, message, emoji.key(), user];
    fn remove_all_reactions(channel: ChannelId, message: MessageId) -> () = Delete REACTIONS[channel, message];
    fn crosspost(channel: ChannelId, message: MessageId) -> () = Post CROSSPOST[channel, message];
    fn create_thread_from_message(channel: ChannelId, message: MessageId, req: &CreateThreadRequest) -> Channel
        = Post MESSAGE_THREADS[channel, message] body(req);
    fn threads(channel: ChannelId, archived: Option<bool>) -> Vec<Channel>
        = Get CHANNEL_THREADS[channel] query(&ArchivedQuery { archived });
    fn create_thread(channel: ChannelId, req: &CreateThreadRequest) -> Channel = Post CHANNEL_THREADS[channel] body(req);
    fn join_thread(thread: ChannelId) -> () = Put THREAD_MEMBER_ME[thread];
    fn leave_thread(thread: ChannelId) -> () = Delete THREAD_MEMBER_ME[thread];
    fn pins(channel: ChannelId) -> Vec<Message> = Get CHANNEL_PINS[channel];
    fn pin(channel: ChannelId, message: MessageId) -> () = Put CHANNEL_PIN[channel, message];
    fn unpin(channel: ChannelId, message: MessageId) -> () = Delete CHANNEL_PIN[channel, message];
    fn typing(channel: ChannelId) -> () = Post CHANNEL_TYPING[channel];
    fn create_invite(channel: ChannelId, req: &CreateInviteRequest) -> Invite = Post CHANNEL_INVITES[channel] body(req);
    fn channel_webhooks(channel: ChannelId) -> Vec<Webhook> = Get CHANNEL_WEBHOOKS[channel];
    fn create_webhook(channel: ChannelId, req: &CreateWebhookRequest) -> Webhook = Post CHANNEL_WEBHOOKS[channel] body(req);
    fn follow_channel(channel: ChannelId, req: &FollowChannelRequest) -> () = Post CHANNEL_FOLLOWERS[channel] body(req);
    fn poll_vote(channel: ChannelId, message: MessageId, answer: u8) -> () = Put POLL_VOTE[channel, message, answer];
    fn poll_unvote(channel: ChannelId, message: MessageId, answer: u8) -> () = Delete POLL_VOTE[channel, message, answer];
    fn expire_poll(channel: ChannelId, message: MessageId) -> Message = Post POLL_EXPIRE[channel, message];
    fn play_sound(channel: ChannelId, req: &PlaySoundRequest) -> () = Post CHANNEL_SOUNDBOARD[channel] body(req);
    fn add_recipient(channel: ChannelId, user: UserId) -> () = Put CHANNEL_RECIPIENT[channel, user];
    fn remove_recipient(channel: ChannelId, user: UserId) -> () = Delete CHANNEL_RECIPIENT[channel, user];

    // ── expressions ───────────────────────────────────────────────────────
    fn default_sounds() -> Vec<Sound> = Get DEFAULT_SOUNDS[];
    fn gif_search(q: &GifSearchQuery) -> GifSearchResponse = Get GIF_SEARCH[] query(q);
    fn gif_trending() -> GifSearchResponse = Get GIF_TRENDING[];
    fn delete_gif(gif: GifId) -> () = Delete GIF[gif];
    fn sticker(sticker: StickerId) -> Sticker = Get STICKER[sticker];

    // ── webhooks ──────────────────────────────────────────────────────────
    fn update_webhook(webhook: WebhookId, req: &UpdateWebhookRequest) -> Webhook = Patch WEBHOOK[webhook] body(req);
    fn delete_webhook(webhook: WebhookId) -> () = Delete WEBHOOK[webhook];
    fn execute_webhook(webhook: WebhookId, token: &str, req: &ExecuteWebhookRequest) -> Message
        = Post WEBHOOK_EXECUTE[webhook, token] body(req);

    // ── applications / bots ───────────────────────────────────────────────
    fn applications() -> Vec<BotApplication> = Get APPLICATIONS[];
    fn create_application(req: &CreateApplicationRequest) -> BotApplication = Post APPLICATIONS[] body(req);
    fn application(app: UserId) -> BotApplication = Get APPLICATION[app];
    fn update_application(app: UserId, req: &serde_json::Value) -> BotApplication = Patch APPLICATION[app] body(req);
    fn delete_application(app: UserId) -> () = Delete APPLICATION[app];
    fn reset_application_token(app: UserId) -> BotApplication = Post APPLICATION_RESET_TOKEN[app];
    fn put_global_commands(app: UserId, req: &[NewCommand]) -> Vec<ApplicationCommand>
        = Put APPLICATION_COMMANDS[app] body(req);
    fn put_guild_commands(app: UserId, guild: GuildId, req: &[NewCommand]) -> Vec<ApplicationCommand>
        = Put APPLICATION_GUILD_COMMANDS[app, guild] body(req);
    fn invoke_command(req: &InvokeCommandRequest) -> () = Post INTERACTIONS[] body(req);
    fn interaction_callback(interaction: InteractionId, token: &str, req: &InteractionResponse) -> Message
        = Post INTERACTION_CALLBACK[interaction, token] body(req);

    // ── reports ───────────────────────────────────────────────────────────
    fn create_report(req: &CreateReportRequest) -> Report = Post REPORTS[] body(req);
    fn update_report(report: ReportId, req: &UpdateReportRequest) -> Report = Patch REPORT[report] body(req);

    // ── e2ee ──────────────────────────────────────────────────────────────
    fn register_device(req: &RegisterDeviceRequest) -> Device = Post E2EE_DEVICES[] body(req);
    fn delete_device(device: DeviceId) -> () = Delete E2EE_DEVICE[device];
    fn update_device(device: DeviceId, req: &UpdateDeviceRequest) -> Device = Patch E2EE_DEVICE[device] body(req);
    fn user_devices(user: UserId) -> Vec<Device> = Get USER_DEVICES[user];
    fn user_cross_signing(user: UserId) -> CrossSigningKey = Get USER_CROSS_SIGNING[user];
    fn set_cross_signing(req: &SetCrossSigningRequest) -> () = Put E2EE_CROSS_SIGNING[] body(req);
    fn upload_key_packages(req: &UploadKeyPackagesRequest) -> KeyPackageCount = Post E2EE_KEY_PACKAGES[] body(req);
    fn key_package_count() -> KeyPackageCount = Get E2EE_KEY_PACKAGES[];
    fn claim_key_packages(req: &ClaimKeyPackagesRequest) -> Vec<ClaimedKeyPackage> = Post E2EE_KEY_PACKAGES_CLAIM[] body(req);
    fn mls_messages(channel: ChannelId, q: &MlsQuery) -> Vec<MlsEnvelope> = Get E2EE_GROUP_MESSAGES[channel] query(q);
    fn post_mls(channel: ChannelId, req: &PostMlsRequest) -> PostMlsResponse = Post E2EE_GROUP_MESSAGES[channel] body(req);
    /// One page of the welcomes pending for this device, ordered by (channel, seq).
    fn welcomes(q: &WelcomesQuery) -> Vec<MlsEnvelope> = Get E2EE_WELCOMES[] query(q);
    /// This device processed (and persisted) a welcome; the server drops it.
    fn ack_welcome(channel: ChannelId, seq: u64) -> () = Delete E2EE_WELCOME[channel, seq];
    fn key_backup() -> KeyBackup = Get E2EE_BACKUP[];
    fn put_key_backup(req: &PutKeyBackupRequest) -> () = Put E2EE_BACKUP[] body(req);
    fn delete_key_backup() -> () = Delete E2EE_BACKUP[];

    // ── admin ─────────────────────────────────────────────────────────────
    fn admin_stats() -> InstanceStats = Get ADMIN_STATS[];
    fn admin_users(q: &AdminUserQuery) -> Vec<AdminUser> = Get ADMIN_USERS[] query(q);
    fn admin_update_user(user: UserId, req: &AdminUpdateUser) -> AdminUser = Patch ADMIN_USER[user] body(req);
    fn admin_delete_user(user: UserId) -> () = Delete ADMIN_USER[user];
    fn admin_guilds() -> Vec<GuildPreview> = Get ADMIN_GUILDS[];
    fn admin_delete_guild(guild: GuildId) -> () = Delete ADMIN_GUILD[guild];
    fn admin_instance() -> InstanceInfo = Get ADMIN_INSTANCE[];
    fn admin_update_instance(req: &AdminUpdateInstance) -> InstanceInfo = Patch ADMIN_INSTANCE[] body(req);
    fn admin_invites() -> Vec<InstanceInvite> = Get ADMIN_INVITES[];
    fn admin_create_invite(req: &CreateInviteRequest) -> InstanceInvite = Post ADMIN_INVITES[] body(req);
    fn admin_delete_invite(code: &str) -> () = Delete ADMIN_INVITE[code];
    fn admin_reports() -> Vec<Report> = Get ADMIN_REPORTS[];
    fn admin_notice(req: &NoticeRequest) -> () = Post ADMIN_NOTICE[] body(req);
    fn admin_create_effect(req: &CreateEffectRequest) -> ProfileEffect = Post ADMIN_EFFECTS[] body(req);
    fn admin_delete_effect(effect: EffectId) -> () = Delete ADMIN_EFFECT[effect];
    fn admin_create_decoration(req: &CreateDecorationRequest) -> AvatarDecoration = Post ADMIN_DECORATIONS[] body(req);
    fn admin_delete_decoration(decoration: DecorationId) -> () = Delete ADMIN_DECORATION[decoration];
    fn admin_create_sound(req: &CreateSoundRequest) -> Sound = Post ADMIN_SOUNDS[] body(req);
}

/// Hand-written helpers for routes whose path needs computation.
impl Http {
    /// `PUT /channels/{id}/overwrites/{role|member}/{target}`.
    pub async fn set_overwrite(
        &self,
        channel: ChannelId,
        target: OverwriteTarget,
        req: &SetOverwriteRequest,
    ) -> Result<()> {
        let (kind, id) = overwrite_parts(target);
        self.call(
            Method::Put,
            r::path(r::CHANNEL_OVERWRITE, &[&channel, &kind, &id]),
            None,
            Some(encode_body(req)?),
        )
        .await
    }

    /// `DELETE /channels/{id}/overwrites/{role|member}/{target}`.
    pub async fn delete_overwrite(
        &self,
        channel: ChannelId,
        target: OverwriteTarget,
    ) -> Result<()> {
        let (kind, id) = overwrite_parts(target);
        self.call(
            Method::Delete,
            r::path(r::CHANNEL_OVERWRITE, &[&channel, &kind, &id]),
            None,
            None,
        )
        .await
    }

    /// `PATCH /guilds/{g}/voice-states/{user|@me}`.
    pub async fn update_voice_state(
        &self,
        guild: GuildId,
        user: Option<UserId>,
        req: &UpdateVoiceStateRequest,
    ) -> Result<()> {
        let who = user.map_or_else(|| "@me".to_string(), |u| u.to_string());
        self.call(
            Method::Patch,
            r::path(r::GUILD_VOICE_STATE, &[&guild, &who]),
            None,
            Some(encode_body(req)?),
        )
        .await
    }

    /// Convenience: the latest page of a channel (newest first).
    pub async fn latest_messages(&self, channel: ChannelId, limit: u32) -> Result<Vec<Message>> {
        self.messages(
            channel,
            &MessagesQuery {
                limit: Some(limit.min(limits::MESSAGE_PAGE_MAX)),
                ..Default::default()
            },
        )
        .await
    }
}

fn overwrite_parts(t: OverwriteTarget) -> (&'static str, uuid::Uuid) {
    match t {
        OverwriteTarget::Role(r) => ("role", r.0),
        OverwriteTarget::Member(m) => ("member", m.0),
    }
}
