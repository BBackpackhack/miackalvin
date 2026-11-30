//! Message list layout: day dividers, the "new messages" divider and
//! author grouping (consecutive messages from one author within a few
//! minutes collapse under a single header).

use chrono::{NaiveDate, NaiveDateTime};
use miackalvin_proto::models::MessageKind;
use miackalvin_proto::{MessageId, UserId};

/// Messages closer than this (and from the same author) share a header.
pub const GROUP_WINDOW_MINUTES: i64 = 7;

#[derive(Clone, Debug, PartialEq)]
pub struct MsgMeta {
    pub id: MessageId,
    pub author: UserId,
    /// Local time of creation.
    pub at: NaiveDateTime,
    pub kind: MessageKind,
    pub is_reply: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Day(NaiveDate),
    /// "New messages" marker before the first unread message.
    Unread,
    /// Index into the input slice; `head` = show avatar + name.
    Message {
        index: usize,
        head: bool,
    },
}

pub fn is_system(kind: MessageKind) -> bool {
    !matches!(
        kind,
        MessageKind::Default | MessageKind::Reply | MessageKind::ChatInput
    )
}

/// Lay out `msgs` (ascending). `last_read` places the unread divider before
/// the first newer message not written by `me`.
pub fn build(msgs: &[MsgMeta], last_read: Option<MessageId>, me: Option<UserId>) -> Vec<Item> {
    let mut out = Vec::with_capacity(msgs.len() + 4);
    let mut unread_placed = last_read.is_none();
    for (i, m) in msgs.iter().enumerate() {
        let prev = i.checked_sub(1).map(|j| &msgs[j]);
        let new_day = prev.is_none_or(|p| p.at.date() != m.at.date());
        if new_day {
            out.push(Item::Day(m.at.date()));
        }
        let mut unread_here = false;
        if !unread_placed && last_read.is_some_and(|lr| m.id > lr) && Some(m.author) != me {
            out.push(Item::Unread);
            unread_placed = true;
            unread_here = true;
        }
        if last_read.is_some_and(|lr| m.id > lr) && Some(m.author) == me {
            // Our own message after the marker means we've read up to here.
            unread_placed = true;
        }
        let head = match prev {
            None => true,
            Some(p) => {
                new_day
                    || unread_here
                    || p.author != m.author
                    || m.is_reply
                    || is_system(m.kind)
                    || is_system(p.kind)
                    || (m.at - p.at).num_minutes() >= GROUP_WINDOW_MINUTES
                    || m.at < p.at
            }
        };
        out.push(Item::Message { index: i, head });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn at(day: u32, h: u32, m: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 3, day)
            .unwrap()
            .and_hms_opt(h, m, 0)
            .unwrap()
    }

    fn ids(n: usize) -> Vec<MessageId> {
        let mut v: Vec<MessageId> = (0..n).map(|_| MessageId::new()).collect();
        v.sort();
        v
    }

    fn meta(id: MessageId, author: UserId, at: NaiveDateTime) -> MsgMeta {
        MsgMeta {
            id,
            author,
            at,
            kind: MessageKind::Default,
            is_reply: false,
        }
    }

    fn heads(items: &[Item]) -> Vec<bool> {
        items
            .iter()
            .filter_map(|i| match i {
                Item::Message { head, .. } => Some(*head),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn groups_by_author_and_time() {
        let (a, b) = (UserId::new(), UserId::new());
        let id = ids(6);
        let msgs = vec![
            meta(id[0], a, at(1, 10, 0)),
            meta(id[1], a, at(1, 10, 2)),
            meta(id[2], b, at(1, 10, 3)),
            meta(id[3], b, at(1, 10, 20)), // > 7 minutes
            meta(id[4], b, at(1, 10, 21)),
            meta(id[5], a, at(1, 10, 22)),
        ];
        let items = build(&msgs, None, None);
        assert_eq!(items[0], Item::Day(at(1, 0, 0).date()));
        assert_eq!(heads(&items), vec![true, false, true, true, false, true]);
    }

    #[test]
    fn day_dividers_split_groups() {
        let a = UserId::new();
        let id = ids(3);
        let msgs = vec![
            meta(id[0], a, at(1, 23, 58)),
            meta(id[1], a, at(2, 0, 1)),
            meta(id[2], a, at(2, 0, 2)),
        ];
        let items = build(&msgs, None, None);
        let days = items.iter().filter(|i| matches!(i, Item::Day(_))).count();
        assert_eq!(days, 2);
        assert_eq!(heads(&items), vec![true, true, false]);
    }

    #[test]
    fn unread_divider_and_replies_and_system() {
        let (me, other) = (UserId::new(), UserId::new());
        let id = ids(5);
        let mut msgs = vec![
            meta(id[0], other, at(1, 9, 0)),
            meta(id[1], other, at(1, 9, 1)),
            meta(id[2], other, at(1, 9, 2)),
            meta(id[3], other, at(1, 9, 3)),
            meta(id[4], other, at(1, 9, 4)),
        ];
        msgs[3].is_reply = true;
        msgs[4].kind = MessageKind::MemberJoin;
        let items = build(&msgs, Some(id[0]), Some(me));
        // divider before id[1]
        let pos = items.iter().position(|i| *i == Item::Unread).unwrap();
        assert_eq!(
            items[pos + 1],
            Item::Message {
                index: 1,
                head: true
            }
        );
        assert_eq!(heads(&items), vec![true, true, false, true, true]);
        // fully read → no divider
        let items = build(&msgs, Some(id[4]), Some(me));
        assert!(!items.contains(&Item::Unread));
    }

    #[test]
    fn own_messages_do_not_get_divider() {
        let (me, other) = (UserId::new(), UserId::new());
        let id = ids(3);
        let msgs = vec![
            meta(id[0], other, at(1, 9, 0)),
            meta(id[1], me, at(1, 9, 1)),
            meta(id[2], other, at(1, 9, 2)),
        ];
        let items = build(&msgs, Some(id[0]), Some(me));
        assert!(!items.contains(&Item::Unread));
    }
}
