//! Forum post ordering and filtering.

use miackalvin_proto::ids_time::timestamp_of;
use miackalvin_proto::models::{Channel, Timestamp};
use miackalvin_proto::{ChannelId, ForumTagId};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ForumSort {
    /// Most recent message first (default).
    #[default]
    Activity,
    /// Newest post first.
    Created,
    /// Most replies first.
    Replies,
}

impl ForumSort {
    pub const ALL: [ForumSort; 3] = [ForumSort::Activity, ForumSort::Created, ForumSort::Replies];

    pub fn id(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Created => "created",
            Self::Replies => "replies",
        }
    }

    pub fn from_id(s: &str) -> Self {
        match s {
            "created" => Self::Created,
            "replies" => Self::Replies,
            _ => Self::Activity,
        }
    }
}

/// What the forum list needs from a post (a thread channel).
#[derive(Clone, Debug, PartialEq)]
pub struct PostMeta {
    pub id: ChannelId,
    pub title: String,
    pub created_at: Timestamp,
    pub last_activity: Timestamp,
    /// Messages after the opening post.
    pub replies: u32,
    pub tags: Vec<ForumTagId>,
    pub archived: bool,
    pub locked: bool,
}

impl PostMeta {
    pub fn from_channel(c: &Channel) -> Option<Self> {
        let t = c.thread.as_ref()?;
        let created_at = t.created_at;
        let last_activity = c
            .last_message_id
            .map(|m| timestamp_of(m.0))
            .filter(|ts| *ts > created_at)
            .unwrap_or(created_at);
        Some(Self {
            id: c.id,
            title: c.name.clone(),
            created_at,
            last_activity,
            replies: t.message_count.saturating_sub(1),
            tags: t.applied_tags.clone(),
            archived: t.archived,
            locked: t.locked,
        })
    }
}

/// Sort in place; ties fall back to newest id first so the order is stable.
pub fn sort_posts(posts: &mut [PostMeta], sort: ForumSort) {
    posts.sort_by(|a, b| {
        let primary = match sort {
            ForumSort::Activity => b.last_activity.cmp(&a.last_activity),
            ForumSort::Created => b.created_at.cmp(&a.created_at),
            ForumSort::Replies => b
                .replies
                .cmp(&a.replies)
                .then(b.last_activity.cmp(&a.last_activity)),
        };
        primary.then(b.id.cmp(&a.id))
    });
}

/// Posts carrying every tag in `tags` and whose title contains `query`
/// (case-insensitive).
pub fn filter_posts(posts: &[PostMeta], tags: &[ForumTagId], query: &str) -> Vec<PostMeta> {
    let q = query.trim().to_lowercase();
    posts
        .iter()
        .filter(|p| tags.iter().all(|t| p.tags.contains(t)))
        .filter(|p| q.is_empty() || p.title.to_lowercase().contains(&q))
        .cloned()
        .collect()
}

/// Toggle a tag in a selection.
pub fn toggle_tag(selected: &mut Vec<ForumTagId>, tag: ForumTagId) {
    if let Some(i) = selected.iter().position(|t| *t == tag) {
        selected.remove(i);
    } else {
        selected.push(tag);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone, Utc};

    fn post(
        name: &str,
        created_h: i64,
        activity_h: i64,
        replies: u32,
        tags: Vec<ForumTagId>,
    ) -> PostMeta {
        let base = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        PostMeta {
            id: ChannelId::new(),
            title: name.into(),
            created_at: base + Duration::hours(created_h),
            last_activity: base + Duration::hours(activity_h),
            replies,
            tags,
            archived: false,
            locked: false,
        }
    }

    fn names(p: &[PostMeta]) -> Vec<&str> {
        p.iter().map(|p| p.title.as_str()).collect()
    }

    #[test]
    fn sorts() {
        let mut v = vec![
            post("old-busy", 0, 50, 9, vec![]),
            post("new-quiet", 40, 41, 0, vec![]),
            post("mid", 20, 60, 3, vec![]),
        ];
        sort_posts(&mut v, ForumSort::Activity);
        assert_eq!(names(&v), ["mid", "old-busy", "new-quiet"]);
        sort_posts(&mut v, ForumSort::Created);
        assert_eq!(names(&v), ["new-quiet", "mid", "old-busy"]);
        sort_posts(&mut v, ForumSort::Replies);
        assert_eq!(names(&v), ["old-busy", "mid", "new-quiet"]);
        for s in ForumSort::ALL {
            assert_eq!(ForumSort::from_id(s.id()), s);
        }
        assert_eq!(ForumSort::from_id("bogus"), ForumSort::Activity);
    }

    #[test]
    fn filters_by_tags_and_title() {
        let (help, bug) = (ForumTagId::new(), ForumTagId::new());
        let v = vec![
            post("Crash on start", 0, 0, 0, vec![bug]),
            post("How do I build?", 1, 1, 0, vec![help]),
            post("Build crash", 2, 2, 0, vec![help, bug]),
        ];
        assert_eq!(filter_posts(&v, &[], "").len(), 3);
        assert_eq!(
            names(&filter_posts(&v, &[bug], "")),
            ["Crash on start", "Build crash"]
        );
        assert_eq!(names(&filter_posts(&v, &[bug, help], "")), ["Build crash"]);
        assert_eq!(
            names(&filter_posts(&v, &[], " BUILD ")),
            ["How do I build?", "Build crash"]
        );
        let mut sel = vec![];
        toggle_tag(&mut sel, help);
        toggle_tag(&mut sel, bug);
        toggle_tag(&mut sel, help);
        assert_eq!(sel, vec![bug]);
    }

    #[test]
    fn meta_from_thread_channel() {
        use miackalvin_proto::models::{ChannelKind, ThreadMeta};
        use miackalvin_proto::{MessageId, UserId};
        let created = Utc::now() - Duration::hours(2);
        let mut c = Channel {
            id: ChannelId::new(),
            kind: ChannelKind::PublicThread,
            guild_id: None,
            name: "post".into(),
            topic: None,
            position: 0,
            parent_id: None,
            nsfw: false,
            slowmode_secs: 0,
            e2ee: false,
            overwrites: vec![],
            last_message_id: None,
            bitrate: None,
            user_limit: None,
            recipients: vec![],
            owner_id: None,
            icon: None,
            available_tags: vec![],
            thread: Some(ThreadMeta {
                owner_id: UserId::new(),
                starter_message_id: None,
                archived: false,
                locked: true,
                message_count: 4,
                member_count: 2,
                applied_tags: vec![],
                created_at: created,
                archived_at: None,
            }),
            followed: vec![],
        };
        let m = PostMeta::from_channel(&c).unwrap();
        assert_eq!((m.replies, m.locked, m.last_activity), (3, true, created));
        c.last_message_id = Some(MessageId::new());
        assert!(PostMeta::from_channel(&c).unwrap().last_activity > created);
        c.thread = None;
        assert!(PostMeta::from_channel(&c).is_none());
    }
}
