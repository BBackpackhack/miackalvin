//! Hard limits enforced by the server (and pre-checked by clients).

pub const USERNAME_MIN: usize = 2;
pub const USERNAME_MAX: usize = 32;
pub const DISPLAY_NAME_MAX: usize = 32;
pub const PASSWORD_MIN: usize = 10;
pub const PASSWORD_MAX: usize = 256;
pub const BIO_MAX: usize = 400;
pub const PRONOUNS_MAX: usize = 40;
pub const CUSTOM_STATUS_MAX: usize = 128;

pub const GUILD_NAME_MIN: usize = 2;
pub const GUILD_NAME_MAX: usize = 100;
pub const GUILD_DESCRIPTION_MAX: usize = 300;
pub const CHANNEL_NAME_MAX: usize = 100;
pub const CHANNEL_TOPIC_MAX: usize = 1024;
pub const ROLE_NAME_MAX: usize = 100;
pub const NICKNAME_MAX: usize = 32;

pub const MAX_GUILDS_PER_USER: usize = 200;
pub const MAX_CHANNELS_PER_GUILD: usize = 500;
pub const MAX_ROLES_PER_GUILD: usize = 250;
// Defaults for the per-instance expression caps (`[limits]` in the server
// config; clients read the live values from `InstanceInfo::expression_limits`).
pub const MAX_EMOJIS_PER_GUILD: usize = 1000;
pub const MAX_STICKERS_PER_GUILD: usize = 500;
pub const MAX_SOUNDS_PER_GUILD: usize = 500;
pub const MAX_GIFS_PER_LIBRARY: usize = 5000;
pub const MAX_GROUP_DM_MEMBERS: usize = 25;
pub const MAX_PINS_PER_CHANNEL: usize = 250;

pub const MESSAGE_CONTENT_MAX: usize = 4000;
pub const MAX_ATTACHMENTS_PER_MESSAGE: usize = 10;
pub const MAX_EMBEDS_PER_MESSAGE: usize = 10;
pub const MAX_REACTIONS_PER_MESSAGE: usize = 50;
pub const MAX_MENTIONS_PER_MESSAGE: usize = 50;
pub const MESSAGE_PAGE_MAX: u32 = 100;
pub const MESSAGE_PAGE_DEFAULT: u32 = 50;
pub const SLOWMODE_MAX_SECS: u32 = 21_600;
pub const TIMEOUT_MAX_SECS: u64 = 28 * 24 * 3600;
pub const E2EE_CIPHERTEXT_MAX: usize = 64 * 1024;

pub const POLL_QUESTION_MAX: usize = 300;
pub const POLL_ANSWER_MAX: usize = 55;
pub const POLL_ANSWERS_MAX: usize = 10;
pub const POLL_DURATION_MAX_HOURS: u32 = 24 * 32;

pub const EMOJI_NAME_MIN: usize = 2;
pub const EMOJI_NAME_MAX: usize = 32;
pub const EMOJI_MAX_BYTES: usize = 512 * 1024;
pub const STICKER_MAX_BYTES: usize = 1024 * 1024;
pub const SOUND_MAX_BYTES: usize = 1024 * 1024;
pub const SOUND_MAX_MS: u32 = 5_200;
pub const GIF_MAX_BYTES: usize = 16 * 1024 * 1024;
pub const AVATAR_MAX_BYTES: usize = 10 * 1024 * 1024;
pub const BANNER_MAX_BYTES: usize = 10 * 1024 * 1024;
/// Default; instance admins can change it.
pub const DEFAULT_MAX_UPLOAD_BYTES: u64 = 50 * 1024 * 1024;
pub const IMAGE_MAX_DIMENSION: u32 = 8192;

pub const INVITE_CODE_LEN: usize = 10;
pub const VANITY_MIN: usize = 3;
pub const VANITY_MAX: usize = 32;

pub const GATEWAY_HEARTBEAT_MS: u64 = 30_000;
pub const GATEWAY_MAX_FRAME: usize = 256 * 1024;
pub const GATEWAY_REPLAY_BUFFER: usize = 1_000;
pub const GATEWAY_RESUME_WINDOW_SECS: u64 = 120;
pub const TYPING_TTL_SECS: u64 = 10;

pub const AUTOMOD_RULES_MAX: usize = 25;
pub const AUTOMOD_KEYWORDS_MAX: usize = 1000;
pub const AUTOMOD_REGEX_MAX_LEN: usize = 260;
pub const AUTOMOD_REGEXES_MAX: usize = 10;
