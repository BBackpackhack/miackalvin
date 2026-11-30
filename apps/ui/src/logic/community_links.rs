//! Internal links: `{origin}/channels/{guild|@me}/{channel}[/{message}]`,
//! `{origin}/invite/{code}` and the `miackalvin://` equivalents.
//!
//! Links to other origins are never treated as internal, so a message can't
//! make the client navigate based on a third-party URL.

use miackalvin_proto::{ChannelId, GuildId, MessageId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InternalLink {
    Message {
        guild: Option<GuildId>,
        channel: ChannelId,
        message: MessageId,
    },
    Channel {
        guild: Option<GuildId>,
        channel: ChannelId,
    },
    Invite(String),
}

fn guild_segment(guild: Option<GuildId>) -> String {
    guild.map_or_else(|| "@me".to_string(), |g| g.to_string())
}

/// Shareable link to a message.
pub fn message_link(
    origin: &str,
    guild: Option<GuildId>,
    channel: ChannelId,
    message: MessageId,
) -> String {
    format!(
        "{}/channels/{}/{channel}/{message}",
        origin.trim_end_matches('/'),
        guild_segment(guild)
    )
}

/// Shareable link to a channel.
pub fn channel_link(origin: &str, guild: Option<GuildId>, channel: ChannelId) -> String {
    format!(
        "{}/channels/{}/{channel}",
        origin.trim_end_matches('/'),
        guild_segment(guild)
    )
}

/// Strip `origin` (case-insensitive scheme/host) or the app scheme, leaving
/// the path. `None` for links elsewhere.
fn local_path<'a>(url: &'a str, origin: &str) -> Option<&'a str> {
    let url = url.trim();
    if let Some(rest) = url.strip_prefix("miackalvin://") {
        return Some(rest);
    }
    if url.starts_with('/') && !url.starts_with("//") {
        return Some(&url[1..]);
    }
    let origin = origin.trim_end_matches('/');
    if origin.is_empty() || url.len() <= origin.len() {
        return None;
    }
    let (head, rest) = url.split_at(origin.len());
    if !head.eq_ignore_ascii_case(origin) || !rest.starts_with('/') {
        return None;
    }
    Some(&rest[1..])
}

/// Recognise a link to this instance.
pub fn parse_internal_link(url: &str, origin: &str) -> Option<InternalLink> {
    let path = local_path(url, origin)?;
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segs.as_slice() {
        ["channels", g, c, rest @ ..] if rest.len() <= 1 => {
            let guild = if *g == "@me" {
                None
            } else {
                Some(g.parse::<GuildId>().ok()?)
            };
            let channel = c.parse::<ChannelId>().ok()?;
            match rest {
                [m] => Some(InternalLink::Message {
                    guild,
                    channel,
                    message: m.parse().ok()?,
                }),
                _ => Some(InternalLink::Channel { guild, channel }),
            }
        }
        ["invite", code] if !code.is_empty() && code.len() <= 64 => {
            Some(InternalLink::Invite((*code).to_string()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: &str = "https://chat.example.com";

    #[test]
    fn builds_and_parses_message_links() {
        let (g, c, m) = (GuildId::new(), ChannelId::new(), MessageId::new());
        let link = message_link(ORIGIN, Some(g), c, m);
        assert_eq!(link, format!("{ORIGIN}/channels/{g}/{c}/{m}"));
        assert_eq!(
            parse_internal_link(&link, ORIGIN),
            Some(InternalLink::Message {
                guild: Some(g),
                channel: c,
                message: m
            })
        );
        let dm = message_link("https://chat.example.com/", None, c, m);
        assert_eq!(
            parse_internal_link(&dm, ORIGIN),
            Some(InternalLink::Message {
                guild: None,
                channel: c,
                message: m
            })
        );
        let chan = channel_link(ORIGIN, Some(g), c);
        assert_eq!(
            parse_internal_link(&format!("{chan}/?x=1#top"), ORIGIN),
            Some(InternalLink::Channel {
                guild: Some(g),
                channel: c
            })
        );
    }

    #[test]
    fn accepts_case_relative_and_app_scheme() {
        let (g, c) = (GuildId::new(), ChannelId::new());
        let upper = format!("HTTPS://CHAT.EXAMPLE.COM/channels/{g}/{c}");
        assert!(parse_internal_link(&upper, ORIGIN).is_some());
        assert!(parse_internal_link(&format!("/channels/{g}/{c}"), ORIGIN).is_some());
        assert_eq!(
            parse_internal_link("miackalvin://invite/abc123", ORIGIN),
            Some(InternalLink::Invite("abc123".into()))
        );
        assert_eq!(
            parse_internal_link(&format!("{ORIGIN}/invite/abc123"), ORIGIN),
            Some(InternalLink::Invite("abc123".into()))
        );
    }

    #[test]
    fn rejects_foreign_or_malformed_links() {
        let (g, c, m) = (GuildId::new(), ChannelId::new(), MessageId::new());
        for url in [
            format!("https://evil.example.com/channels/{g}/{c}/{m}"),
            format!("https://chat.example.com.evil.net/channels/{g}/{c}"),
            format!("//chat.example.com/channels/{g}/{c}"),
            format!("{ORIGIN}/channels/{g}"),
            format!("{ORIGIN}/channels/not-a-guild/{c}"),
            format!("{ORIGIN}/channels/{g}/{c}/{m}/extra"),
            format!("{ORIGIN}/settings"),
            format!("{ORIGIN}/invite/"),
            ORIGIN.to_string(),
        ] {
            assert_eq!(parse_internal_link(&url, ORIGIN), None, "{url}");
        }
        // same-origin web client (empty base): only relative / app links count
        assert_eq!(parse_internal_link(&format!("{ORIGIN}/invite/x"), ""), None);
    }
}
