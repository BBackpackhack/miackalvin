//! Client-side mention parsing.
//!
//! The server resolves mentions of plaintext messages itself, but it never
//! sees the content of end-to-end encrypted ones. For those the sender puts
//! the mentioned user ids into the encrypted body
//! ([`miackalvin_proto::models::E2eeMessageBody::mentions`]) and recipients
//! detect mentions locally after decrypting (see
//! [`crate::store::Store::mentions_me`]). The syntax mirrors the server's
//! parser: `<@uuid>` (also `<@!uuid>`), `<@&uuid>` for roles and the
//! `@everyone` / `@here` keywords.

use miackalvin_proto::UserId;

/// User ids mentioned as `<@uuid>` / `<@!uuid>`, sorted and deduplicated.
pub fn user_mentions(content: &str) -> Vec<UserId> {
    let mut users = Vec::new();
    let mut rest = content;
    while let Some(i) = rest.find("<@") {
        rest = &rest[i + 2..];
        if rest.starts_with('&') {
            continue;
        }
        let body = rest.strip_prefix('!').unwrap_or(rest);
        if let Some(end) = body.find('>')
            && let Ok(u) = body[..end].parse::<uuid::Uuid>()
        {
            users.push(UserId(u));
        }
    }
    users.sort();
    users.dedup();
    users
}

/// `@everyone` or `@here` as a standalone word.
pub fn mentions_everyone(content: &str) -> bool {
    ["@everyone", "@here"].iter().any(|kw| {
        content.match_indices(kw).any(|(i, _)| {
            let before = content[..i].chars().next_back();
            let after = content[i + kw.len()..].chars().next();
            !before.is_some_and(is_word) && !after.is_some_and(is_word)
        })
    })
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_user_mentions() {
        let a = UserId::new();
        let b = UserId::new();
        let text = format!("hi <@{a}> and <@!{b}>, again <@{a}>; role <@&{a}> <@nope> <@");
        let mut want = vec![a, b];
        want.sort();
        assert_eq!(user_mentions(&text), want);
        assert!(user_mentions("no mentions here").is_empty());
    }

    #[test]
    fn everyone_keywords_are_whole_words() {
        assert!(mentions_everyone("@everyone look"));
        assert!(mentions_everyone("hey @here!"));
        assert!(!mentions_everyone("mail me at x@everyone.example"));
        assert!(!mentions_everyone("@heres the thing"));
        assert!(!mentions_everyone("nobody"));
    }
}
