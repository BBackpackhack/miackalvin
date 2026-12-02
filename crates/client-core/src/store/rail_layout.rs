//! Rearranging the guild rail: drag a guild or a folder, drop it between
//! items, onto a guild (makes a folder) or into a folder. Pure functions over
//! the current [`RailItem`]s; the result is written back to
//! `UserSettings::guild_order` / `guild_folders`.

use super::{RailItem, Store};
use miackalvin_proto::GuildId;
use miackalvin_proto::models::{Color, GuildFolder};

/// What is being dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailDrag {
    Guild(GuildId),
    /// A folder, by its position in the rail (top level).
    Folder(usize),
}

/// Where it was dropped. `top` indexes the rail's top-level items;
/// `top == len` means the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailDrop {
    /// Insert before top-level item `top` (or before guild `inner` of the
    /// folder at `top`).
    Before { top: usize, inner: Option<usize> },
    /// Onto the item at `top`: a guild there becomes a folder with the dragged
    /// guild; a folder receives it at its end.
    Into { top: usize },
}

#[derive(Clone, Debug, PartialEq)]
enum Entry {
    Guild(GuildId),
    Folder {
        name: String,
        color: Option<Color>,
        guilds: Vec<GuildId>,
    },
}

fn entries(items: &[RailItem]) -> Vec<Entry> {
    items
        .iter()
        .map(|i| match i {
            RailItem::Guild(g) => Entry::Guild(*g),
            RailItem::Folder {
                name,
                color,
                guilds,
                ..
            } => Entry::Folder {
                name: name.clone(),
                color: *color,
                guilds: guilds.clone(),
            },
        })
        .collect()
}

/// The new `(guild_order, guild_folders)` after a drag, or `None` when the
/// drop is a no-op or invalid.
pub fn rail_move(
    items: &[RailItem],
    drag: RailDrag,
    drop: RailDrop,
) -> Option<(Vec<GuildId>, Vec<GuildFolder>)> {
    let mut e = entries(items);
    // Mark the source with a placeholder so target indices stay valid, then
    // remove it after inserting.
    let taken = match drag {
        RailDrag::Folder(i) => {
            if !matches!(e.get(i), Some(Entry::Folder { .. })) {
                return None;
            }
            match drop {
                RailDrop::Before { inner: None, top } => {
                    if top == i || top == i + 1 {
                        return None;
                    }
                }
                _ => return None, // folders don't nest
            }
            std::mem::replace(&mut e[i], Entry::Guild(GuildId(uuid::Uuid::nil())))
        }
        RailDrag::Guild(g) => {
            // a drop onto itself does nothing
            if let RailDrop::Into { top } = drop
                && e.get(top) == Some(&Entry::Guild(g))
            {
                return None;
            }
            Entry::Guild(g)
        }
    };
    let nil = GuildId(uuid::Uuid::nil());
    let RailDrag::Guild(dragged) = drag else {
        // folder move
        let RailDrop::Before { top, .. } = drop else {
            return None;
        };
        e.insert(top.min(e.len()), taken);
        e.retain(|x| *x != Entry::Guild(nil));
        return Some(serialize(e));
    };
    // Replace the dragged guild's current slot with the placeholder.
    for x in e.iter_mut() {
        match x {
            Entry::Guild(g) if *g == dragged => *g = nil,
            Entry::Folder { guilds, .. } => {
                for g in guilds.iter_mut() {
                    if *g == dragged {
                        *g = nil;
                    }
                }
            }
            _ => {}
        }
    }
    match drop {
        RailDrop::Before { top, inner: None } => e.insert(top.min(e.len()), taken),
        RailDrop::Before {
            top,
            inner: Some(k),
        } => match e.get_mut(top) {
            Some(Entry::Folder { guilds, .. }) => guilds.insert(k.min(guilds.len()), dragged),
            _ => return None,
        },
        RailDrop::Into { top } => match e.get_mut(top) {
            Some(Entry::Folder { guilds, .. }) => guilds.push(dragged),
            Some(Entry::Guild(g)) if *g != nil => {
                let first = *g;
                e[top] = Entry::Folder {
                    name: String::new(),
                    color: None,
                    guilds: vec![first, dragged],
                };
            }
            _ => return None,
        },
    }
    // Drop placeholders; unnamed folders left with one guild dissolve.
    let mut out = Vec::with_capacity(e.len());
    for x in e {
        match x {
            Entry::Guild(g) if g == nil => {}
            Entry::Folder {
                name,
                color,
                guilds,
            } => {
                let guilds: Vec<_> = guilds.into_iter().filter(|g| *g != nil).collect();
                match guilds.len() {
                    0 => {}
                    1 if name.is_empty() => out.push(Entry::Guild(guilds[0])),
                    _ => out.push(Entry::Folder {
                        name,
                        color,
                        guilds,
                    }),
                }
            }
            x => out.push(x),
        }
    }
    Some(serialize(out))
}

fn serialize(e: Vec<Entry>) -> (Vec<GuildId>, Vec<GuildFolder>) {
    let mut order = Vec::new();
    let mut folders = Vec::new();
    for x in e {
        match x {
            Entry::Guild(g) => order.push(g),
            Entry::Folder {
                name,
                color,
                guilds,
            } => {
                order.extend(guilds.iter().copied());
                folders.push(GuildFolder {
                    name,
                    color,
                    guilds,
                });
            }
        }
    }
    (order, folders)
}

impl Store {
    /// [`rail_move`] against the current rail.
    pub fn rail_move(
        &self,
        drag: RailDrag,
        drop: RailDrop,
    ) -> Option<(Vec<GuildId>, Vec<GuildFolder>)> {
        rail_move(&self.rail_items(), drag, drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(n: u128) -> GuildId {
        GuildId(uuid::Uuid::from_u128(n))
    }
    fn folder(name: &str, gs: &[u128]) -> RailItem {
        RailItem::Folder {
            index: 0,
            name: name.into(),
            color: None,
            guilds: gs.iter().map(|x| g(*x)).collect(),
        }
    }
    fn ids(v: &[u128]) -> Vec<GuildId> {
        v.iter().map(|x| g(*x)).collect()
    }

    #[test]
    fn reorders_top_level() {
        let items = [
            RailItem::Guild(g(1)),
            RailItem::Guild(g(2)),
            RailItem::Guild(g(3)),
        ];
        let (o, f) = rail_move(
            &items,
            RailDrag::Guild(g(3)),
            RailDrop::Before {
                top: 0,
                inner: None,
            },
        )
        .unwrap();
        assert_eq!(o, ids(&[3, 1, 2]));
        assert!(f.is_empty());
        let (o, _) = rail_move(
            &items,
            RailDrag::Guild(g(1)),
            RailDrop::Before {
                top: 3,
                inner: None,
            },
        )
        .unwrap();
        assert_eq!(o, ids(&[2, 3, 1]));
    }

    #[test]
    fn dropping_onto_a_guild_makes_a_folder() {
        let items = [
            RailItem::Guild(g(1)),
            RailItem::Guild(g(2)),
            RailItem::Guild(g(3)),
        ];
        let (o, f) = rail_move(&items, RailDrag::Guild(g(3)), RailDrop::Into { top: 0 }).unwrap();
        assert_eq!(o, ids(&[1, 3, 2]));
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].guilds, ids(&[1, 3]));
        assert_eq!(
            rail_move(&items, RailDrag::Guild(g(1)), RailDrop::Into { top: 0 }),
            None
        );
    }

    #[test]
    fn into_and_out_of_folders() {
        let items = [folder("", &[1, 2]), RailItem::Guild(g(3))];
        // into the folder, at a position
        let (_, f) = rail_move(
            &items,
            RailDrag::Guild(g(3)),
            RailDrop::Before {
                top: 0,
                inner: Some(1),
            },
        )
        .unwrap();
        assert_eq!(f[0].guilds, ids(&[1, 3, 2]));
        // out of the folder: the unnamed folder with one guild left dissolves
        let (o, f) = rail_move(
            &items,
            RailDrag::Guild(g(1)),
            RailDrop::Before {
                top: 2,
                inner: None,
            },
        )
        .unwrap();
        assert_eq!(o, ids(&[2, 3, 1]));
        assert!(f.is_empty());
        // a named folder survives with one guild
        let items = [folder("Games", &[1, 2]), RailItem::Guild(g(3))];
        let (_, f) = rail_move(
            &items,
            RailDrag::Guild(g(1)),
            RailDrop::Before {
                top: 2,
                inner: None,
            },
        )
        .unwrap();
        assert_eq!(f[0].guilds, ids(&[2]));
        assert_eq!(f[0].name, "Games");
    }

    #[test]
    fn moves_folders_but_never_nests_them() {
        let items = [RailItem::Guild(g(3)), folder("A", &[1, 2])];
        let (o, f) = rail_move(
            &items,
            RailDrag::Folder(1),
            RailDrop::Before {
                top: 0,
                inner: None,
            },
        )
        .unwrap();
        assert_eq!(o, ids(&[1, 2, 3]));
        assert_eq!(f.len(), 1);
        assert_eq!(
            rail_move(&items, RailDrag::Folder(1), RailDrop::Into { top: 0 }),
            None
        );
        assert_eq!(
            rail_move(
                &items,
                RailDrag::Folder(1),
                RailDrop::Before {
                    top: 1,
                    inner: None
                }
            ),
            None
        );
    }
}
