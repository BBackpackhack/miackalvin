//! Drag-and-drop reorder planning (admin workstream).
//!
//! * Roles: the settings list shows roles highest-first; the server takes
//!   1-based positions counted from the bottom (`@everyone` stays at 0) and
//!   splices moved roles in, so we send only the roles whose position
//!   actually changes.
//! * Channels: the sidebar sorts each group by (text-before-voice, position,
//!   id); the server stores absolute positions and optional new parents. We
//!   renumber the affected groups 0..n and emit only changed rows.

use miackalvin_proto::models::{Channel, ChannelKind};
use miackalvin_proto::rest::{Patch, PositionUpdate};
use miackalvin_proto::{ChannelId, RoleId};

/// Move `id` next to `target` in `order` (before it, or after it when
/// `after`). Returns `None` if either id is missing or nothing would change.
pub fn move_relative<T: Copy + Eq>(order: &[T], id: T, target: T, after: bool) -> Option<Vec<T>> {
    if id == target || !order.contains(&id) || !order.contains(&target) {
        return None;
    }
    let mut out: Vec<T> = order.iter().copied().filter(|x| *x != id).collect();
    let idx = out.iter().position(|x| *x == target)?;
    out.insert(if after { idx + 1 } else { idx }, id);
    (out != order).then_some(out)
}

/// Role position updates for a new display order (highest first, without
/// `@everyone`). `current` holds `(role, position)` for the same roles.
pub fn role_updates(
    current: &[(RoleId, i32)],
    new_order_top_first: &[RoleId],
) -> Vec<PositionUpdate<RoleId>> {
    let n = new_order_top_first.len() as i32;
    new_order_top_first
        .iter()
        .enumerate()
        .filter_map(|(i, id)| {
            let pos = n - i as i32;
            let old = current.iter().find(|(r, _)| r == id).map(|(_, p)| *p);
            (old != Some(pos)).then_some(PositionUpdate {
                id: *id,
                position: pos,
                parent_id: Patch::Keep,
            })
        })
        .collect()
}

/// Lowest role position the actor may drop a role at, and whether moving
/// `role_pos` is allowed at all (owners pass `i32::MAX`).
pub fn can_drag_role(actor_highest: i32, role_pos: i32, target_pos: i32) -> bool {
    role_pos < actor_highest && target_pos < actor_highest
}

/// Text-like channels sort before voice-like ones within a group.
pub fn kind_rank(k: ChannelKind) -> u8 {
    match k {
        ChannelKind::Voice | ChannelKind::Stage => 1,
        _ => 0,
    }
}

/// Where a dragged channel is dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelDrop {
    /// Next to another channel (before or after it), adopting its parent.
    Beside { target: ChannelId, after: bool },
    /// At the end of a category (`None` = the uncategorised top group).
    Into(Option<ChannelId>),
}

fn sorted_group(channels: &[Channel], parent: Option<ChannelId>) -> Vec<&Channel> {
    let mut g: Vec<&Channel> = channels
        .iter()
        .filter(|c| c.kind != ChannelKind::Category && !c.kind.is_thread() && c.parent_id == parent)
        .collect();
    g.sort_by(|a, b| {
        kind_rank(a.kind)
            .cmp(&kind_rank(b.kind))
            .then(a.position.cmp(&b.position))
            .then(a.id.cmp(&b.id))
    });
    g
}

fn renumber(
    group: &[&Channel],
    out: &mut Vec<PositionUpdate<ChannelId>>,
    moved: Option<(ChannelId, Option<ChannelId>)>,
) {
    for (i, c) in group.iter().enumerate() {
        let parent_change = moved.and_then(|(id, p)| (id == c.id && c.parent_id != p).then_some(p));
        if c.position != i as i32 || parent_change.is_some() {
            out.push(PositionUpdate {
                id: c.id,
                position: i as i32,
                parent_id: match parent_change {
                    None => Patch::Keep,
                    Some(Some(p)) => Patch::Set(p),
                    Some(None) => Patch::Clear,
                },
            });
        }
    }
}

/// Plan the `PATCH /guilds/{id}/channels` body for dragging a non-category
/// channel. `channels` are the guild's channels (any order). Categories that
/// don't exist or self-drops return an empty plan.
pub fn plan_channel_move(
    channels: &[Channel],
    dragged: ChannelId,
    drop: ChannelDrop,
) -> Vec<PositionUpdate<ChannelId>> {
    let Some(src) = channels.iter().find(|c| c.id == dragged) else {
        return vec![];
    };
    if src.kind == ChannelKind::Category {
        return vec![];
    }
    let (new_parent, target) = match drop {
        ChannelDrop::Beside { target, after } => {
            let Some(t) = channels.iter().find(|c| c.id == target) else {
                return vec![];
            };
            if t.kind == ChannelKind::Category {
                (Some(t.id), None)
            } else {
                (t.parent_id, Some((target, after)))
            }
        }
        ChannelDrop::Into(p) => (p, None),
    };
    if let Some(p) = new_parent
        && !channels
            .iter()
            .any(|c| c.id == p && c.kind == ChannelKind::Category)
    {
        return vec![];
    }
    // Destination group with the dragged channel moved in.
    let mut dest: Vec<&Channel> = sorted_group(channels, new_parent)
        .into_iter()
        .filter(|c| c.id != dragged)
        .collect();
    let idx = match target {
        Some((t, after)) => match dest.iter().position(|c| c.id == t) {
            Some(i) => {
                if after {
                    i + 1
                } else {
                    i
                }
            }
            None => return vec![],
        },
        None => dest.len(),
    };
    dest.insert(idx.min(dest.len()), src);
    // Text-like channels always render before voice-like ones; keep that
    // invariant so the visible order matches the stored positions.
    dest.sort_by_key(|c| kind_rank(c.kind));
    let mut out = vec![];
    renumber(&dest, &mut out, Some((dragged, new_parent)));
    if src.parent_id != new_parent {
        let rest: Vec<&Channel> = sorted_group(channels, src.parent_id)
            .into_iter()
            .filter(|c| c.id != dragged)
            .collect();
        renumber(&rest, &mut out, None);
    }
    out
}

/// Plan a category reorder (categories are ordered by position among
/// themselves).
pub fn plan_category_move(
    channels: &[Channel],
    dragged: ChannelId,
    target: ChannelId,
    after: bool,
) -> Vec<PositionUpdate<ChannelId>> {
    let mut cats: Vec<&Channel> = channels
        .iter()
        .filter(|c| c.kind == ChannelKind::Category)
        .collect();
    cats.sort_by(|a, b| a.position.cmp(&b.position).then(a.id.cmp(&b.id)));
    let ids: Vec<ChannelId> = cats.iter().map(|c| c.id).collect();
    let Some(order) = move_relative(&ids, dragged, target, after) else {
        return vec![];
    };
    order
        .iter()
        .enumerate()
        .filter_map(|(i, id)| {
            let c = cats.iter().find(|c| c.id == *id)?;
            (c.position != i as i32).then_some(PositionUpdate {
                id: *id,
                position: i as i32,
                parent_id: Patch::Keep,
            })
        })
        .collect()
}

/// Apply planned updates to a local copy (optimistic UI / tests).
pub fn apply_updates(channels: &mut [Channel], updates: &[PositionUpdate<ChannelId>]) {
    for u in updates {
        if let Some(c) = channels.iter_mut().find(|c| c.id == u.id) {
            c.position = u.position;
            match &u.parent_id {
                Patch::Keep => {}
                Patch::Clear => c.parent_id = None,
                Patch::Set(p) => c.parent_id = Some(*p),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(kind: ChannelKind, pos: i32, parent: Option<ChannelId>) -> Channel {
        Channel {
            id: ChannelId::new(),
            kind,
            guild_id: None,
            name: String::new(),
            topic: None,
            position: pos,
            parent_id: parent,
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
            thread: None,
            followed: vec![],
        }
    }

    fn order(channels: &[Channel], parent: Option<ChannelId>) -> Vec<ChannelId> {
        sorted_group(channels, parent)
            .iter()
            .map(|c| c.id)
            .collect()
    }

    #[test]
    fn move_relative_basics() {
        let v = [1, 2, 3, 4];
        assert_eq!(move_relative(&v, 4, 1, false), Some(vec![4, 1, 2, 3]));
        assert_eq!(move_relative(&v, 1, 4, true), Some(vec![2, 3, 4, 1]));
        assert_eq!(move_relative(&v, 2, 3, false), None, "no-op");
        assert_eq!(move_relative(&v, 2, 2, false), None);
        assert_eq!(move_relative(&v, 9, 2, false), None);
    }

    #[test]
    fn role_positions() {
        let (a, b, c, d) = (RoleId::new(), RoleId::new(), RoleId::new(), RoleId::new());
        // Display order top → bottom: d(4) c(3) b(2) a(1).
        let current = [(a, 1), (b, 2), (c, 3), (d, 4)];
        let display = [d, c, b, a];
        let new = move_relative(&display, a, c, false).unwrap(); // a above c
        assert_eq!(new, vec![d, a, c, b]);
        let ups = role_updates(&current, &new);
        let got: Vec<(RoleId, i32)> = ups.iter().map(|u| (u.id, u.position)).collect();
        assert_eq!(got, vec![(a, 3), (c, 2), (b, 1)], "d unchanged and omitted");
        assert!(can_drag_role(3, 2, 1));
        assert!(!can_drag_role(3, 3, 1), "own top role");
        assert!(!can_drag_role(3, 1, 3), "can't drop at/above own top");
    }

    #[test]
    fn channel_moves_within_and_across_groups() {
        let cat_a = ch(ChannelKind::Category, 0, None);
        let cat_b = ch(ChannelKind::Category, 1, None);
        let (pa, pb) = (Some(cat_a.id), Some(cat_b.id));
        let t1 = ch(ChannelKind::Text, 0, pa);
        let t2 = ch(ChannelKind::Text, 1, pa);
        let v1 = ch(ChannelKind::Voice, 2, pa);
        let t3 = ch(ChannelKind::Text, 0, pb);
        let mut all = vec![
            cat_a.clone(),
            cat_b.clone(),
            t1.clone(),
            t2.clone(),
            v1.clone(),
            t3.clone(),
        ];

        // t2 above t1 (same group).
        let plan = plan_channel_move(
            &all,
            t2.id,
            ChannelDrop::Beside {
                target: t1.id,
                after: false,
            },
        );
        assert!(plan.iter().all(|u| u.parent_id == Patch::Keep));
        apply_updates(&mut all, &plan);
        assert_eq!(order(&all, pa), vec![t2.id, t1.id, v1.id]);

        // Voice dragged above text stays below text (kind rank).
        let plan = plan_channel_move(
            &all,
            v1.id,
            ChannelDrop::Beside {
                target: t2.id,
                after: false,
            },
        );
        apply_updates(&mut all, &plan);
        assert_eq!(order(&all, pa), vec![t2.id, t1.id, v1.id]);

        // t1 into category B after t3: parent changes, both groups renumbered.
        let plan = plan_channel_move(
            &all,
            t1.id,
            ChannelDrop::Beside {
                target: t3.id,
                after: true,
            },
        );
        let moved = plan.iter().find(|u| u.id == t1.id).unwrap();
        assert_eq!(moved.parent_id, Patch::Set(cat_b.id));
        apply_updates(&mut all, &plan);
        assert_eq!(order(&all, pb), vec![t3.id, t1.id]);
        assert_eq!(order(&all, pa), vec![t2.id, v1.id]);
        let v1_now = all.iter().find(|c| c.id == v1.id).unwrap();
        assert_eq!(v1_now.position, 1, "source group renumbered");

        // Out of every category.
        let plan = plan_channel_move(&all, t3.id, ChannelDrop::Into(None));
        assert_eq!(
            plan.iter().find(|u| u.id == t3.id).unwrap().parent_id,
            Patch::Clear
        );
        apply_updates(&mut all, &plan);
        assert_eq!(order(&all, None), vec![t3.id]);

        // Dropping onto a category header appends to it.
        let plan = plan_channel_move(
            &all,
            t3.id,
            ChannelDrop::Beside {
                target: cat_a.id,
                after: false,
            },
        );
        apply_updates(&mut all, &plan);
        assert_eq!(order(&all, pa), vec![t2.id, t3.id, v1.id]);

        // Categories can't be moved as channels; unknown ids are ignored.
        assert!(plan_channel_move(&all, cat_a.id, ChannelDrop::Into(None)).is_empty());
        assert!(plan_channel_move(&all, ChannelId::new(), ChannelDrop::Into(None)).is_empty());
    }

    #[test]
    fn category_moves() {
        let a = ch(ChannelKind::Category, 0, None);
        let b = ch(ChannelKind::Category, 1, None);
        let c = ch(ChannelKind::Category, 2, None);
        let mut all = vec![a.clone(), b.clone(), c.clone()];
        let plan = plan_category_move(&all, c.id, a.id, false);
        apply_updates(&mut all, &plan);
        let mut cats = all.clone();
        cats.sort_by_key(|x| x.position);
        assert_eq!(
            cats.iter().map(|x| x.id).collect::<Vec<_>>(),
            vec![c.id, a.id, b.id]
        );
        assert!(plan_category_move(&all, a.id, a.id, true).is_empty());
    }
}
