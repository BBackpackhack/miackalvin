//! Guild rail: home/DMs, guilds and folders with unread pills and mention
//! badges, add-server and explore actions.

use super::media;
use crate::components::*;
use crate::logic::format::{hue_of, initials};
use crate::state::{AppCtx, ModalKind, use_app};
use crate::t;
use leptos::prelude::*;
use miackalvin_client_core::store::{RailDrag, RailDrop, RailItem, Slices};
use miackalvin_proto::GuildId;
use wasm_bindgen::JsCast;

const BADGE_SLICES: Slices = Slices::READ_STATES
    .union(Slices::CHANNELS)
    .union(Slices::ROLES)
    .union(Slices::GUILDS);

#[component]
pub fn GuildRail() -> impl IntoView {
    let ctx = use_app();
    let items = move || ctx.store(Slices::GUILDS | Slices::SETTINGS, |s| s.rail_items());
    let home_badge = move || ctx.store(Slices::READ_STATES | Slices::CHANNELS, |s| s.dm_badge());
    let home_selected = move || ctx.ui.guild.get().is_none();
    let drag = StoredValue::new_local(DragState::default());
    let numbered = move || items().into_iter().enumerate().collect::<Vec<_>>();
    let rail_key = |(top, i): &(usize, RailItem)| match i {
        RailItem::Guild(g) => format!("{top}-g{g}"),
        RailItem::Folder {
            index,
            guilds,
            name,
            color,
        } => format!("{top}-f{index}-{guilds:?}-{name}-{color:?}"),
    };
    view! {
        <nav
            class="rail"
            aria-label=t!("a11y.servers")
            on:pointerdown=move |ev| drag.update_value(|d| d.down(&ev))
            on:pointermove=move |ev| drag.update_value(|d| d.moved(ctx, &ev))
            on:pointerup=move |ev| {
                let done = drag.try_update_value(|d| d.up(&ev)).flatten();
                if let Some((from, to)) = done {
                    apply_move(ctx, from, to);
                }
            }
            on:pointercancel=move |_| drag.update_value(|d| d.reset())
        >
            <div class=move || format!("rail-item{}", if home_selected() { " selected" } else { "" })>
                <span class="rail-pill"></span>
                <button
                    class="rail-btn rail-home"
                    aria-label=t!("shell.home")
                    data-tooltip=t!("shell.direct_messages")
                    data-tooltip-pos="right"
                    aria-current=move || home_selected().then_some("page")
                    on:click=move |_| ctx.open_home_from_rail()
                >
                    <LogoMark size=30/>
                    {move || {
                        let b = home_badge();
                        (b.mentions > 0).then(|| view! { <Badge count=b.mentions/> })
                    }}
                </button>
            </div>
            <div class="rail-sep" role="separator"></div>
            <For
                each=numbered
                key=rail_key
                let:item
            >
                {match item {
                    (top, RailItem::Guild(g)) => view! { <RailGuild guild=g top=top/> }.into_any(),
                    (top, RailItem::Folder { index, name, color, guilds }) => view! {
                        <RailFolder top=top index=index name=name color=color.map(|c| c.to_css()) guilds=guilds/>
                    }.into_any(),
                }}
            </For>
            <RailAction icon=IconName::Plus label=t!("shell.add_guild") on_click=move || ctx.ui.modal.set(Some(ModalKind::CreateGuild))/>
            // community: full discovery page
            <RailAction icon=IconName::Compass label=t!("shell.discover") on_click=crate::screens::community::open_discovery/>
        </nav>
    }
}

#[component]
fn RailAction(icon: IconName, label: &'static str, on_click: impl Fn() + 'static) -> impl IntoView {
    view! {
        <div class="rail-item" data-rail-end="">
            <span class="rail-pill"></span>
            <button class="rail-btn action" aria-label=label data-tooltip=label data-tooltip-pos="right" on:click=move |_| on_click()>
                <Icon name=icon/>
            </button>
        </div>
    }
}

fn guild_menu(ctx: AppCtx, g: GuildId) -> Vec<MenuEntry> {
    let mut v = vec![MenuEntry::item(
        t!("shell.mark_read"),
        IconName::Check,
        move || {
            let unread: Vec<_> = ctx.peek(|s| {
                s.channels()
                    .filter(|c| c.guild_id == Some(g) && s.is_unread(c.id))
                    .map(|c| c.id)
                    .collect()
            });
            if let Some(c) = ctx.client() {
                leptos::task::spawn_local(async move {
                    for ch in unread {
                        let _ = c.ack(ch).await;
                    }
                });
            }
        },
    )];
    if let Some(ch) = ctx.peek(|s| s.default_channel(g)) {
        v.push(MenuEntry::item(
            t!("shell.invite_people"),
            IconName::UserPlus,
            move || {
                ctx.ui.modal.set(Some(ModalKind::Invite {
                    guild: g,
                    channel: ch,
                }))
            },
        ));
    }
    v.push(MenuEntry::Separator);
    v.push(MenuEntry::item(
        t!("shell.copy_id"),
        IconName::Copy,
        move || {
            crate::platform::copy_to_clipboard(&g.to_string());
            ctx.toaster.success(t!("common.copied"));
        },
    ));
    let owner = ctx.peek(|s| {
        s.guild(g)
            .map(|x| Some(x.guild.owner_id) == s.my_user_id())
            .unwrap_or(false)
    });
    if !owner {
        v.push(MenuEntry::danger(
            t!("shell.leave_server"),
            IconName::LogOut,
            move || ctx.ui.modal.set(Some(ModalKind::LeaveGuild(g))),
        ));
    }
    v
}

/// Icon tile for a guild (image or initials).
#[component]
pub fn GuildIcon(guild: GuildId) -> impl IntoView {
    let ctx = use_app();
    let info = move || {
        ctx.store(Slices::GUILDS, |s| {
            s.guild(guild).map(|g| {
                (
                    g.guild.name.clone(),
                    g.guild.icon.as_ref().map(|i| i.key.clone()),
                )
            })
        })
    };
    move || {
        let (name, icon) = info().unwrap_or_default();
        match icon.and_then(|k| media(&k)) {
            Some(src) => view! { <img src=src alt="" draggable="false"/> }.into_any(),
            None => view! {
                <span class="rail-initials" style=format!("--hue:{}", hue_of(&guild.0))>{initials(&name)}</span>
            }
            .into_any(),
        }
    }
}

#[component]
fn RailGuild(
    guild: GuildId,
    /// Position in the rail (top-level item, or the folder holding it).
    top: usize,
    /// Position inside its folder, if any.
    #[prop(optional)]
    inner: Option<usize>,
) -> impl IntoView {
    let ctx = use_app();
    let name = move || {
        ctx.store(Slices::GUILDS, |s| {
            s.guild(guild)
                .map(|g| g.guild.name.clone())
                .unwrap_or_default()
        })
    };
    let badge = move || ctx.store(BADGE_SLICES, |s| s.guild_badge(guild));
    let selected = move || ctx.ui.guild.get() == Some(guild);
    view! {
        <div class=move || {
            let b = badge();
            format!(
                "rail-item{}{}",
                if selected() { " selected" } else { "" },
                if b.unread { " unread" } else { "" }
            )
        }
            data-rail-top=top
            data-rail-inner=inner
        >
            <span class="rail-pill"></span>
            <button
                class="rail-btn"
                data-drag-guild=guild.to_string()
                aria-label=move || {
                    let b = badge();
                    let mut l = name();
                    if b.mentions > 0 {
                        l.push_str(&format!(", {} mentions", b.mentions));
                    } else if b.unread {
                        l.push_str(", unread messages");
                    }
                    l
                }
                data-tooltip=name
                data-tooltip-pos="right"
                aria-current=move || selected().then_some("page")
                on:click=move |_| ctx.open_guild(guild)
                on:contextmenu=move |ev: web_sys::MouseEvent| {
                    ev.prevent_default();
                    ctx.ui.context_menu.set(Some(ContextMenuState {
                        x: ev.client_x() as f64,
                        y: ev.client_y() as f64,
                        entries: guild_menu(ctx, guild),
                    }));
                }
            >
                <GuildIcon guild=guild/>
                <Badge count=Signal::derive(move || badge().mentions)/>
            </button>
        </div>
    }
}

#[component]
fn RailFolder(
    top: usize,
    index: usize,
    name: String,
    color: Option<String>,
    guilds: Vec<GuildId>,
) -> impl IntoView {
    let ctx = use_app();
    let open = move || ctx.ui.open_folders.with(|f| f.contains(&index));
    let toggle = move |_| {
        ctx.ui.open_folders.update(|f| {
            if !f.remove(&index) {
                f.insert(index);
            }
        })
    };
    let gl = StoredValue::new(guilds);
    let badge = move || {
        ctx.store(BADGE_SLICES, |s| {
            gl.with_value(|g| {
                let mut b = miackalvin_client_core::store::Badge::default();
                for x in g {
                    let gb = s.guild_badge(*x);
                    b.unread |= gb.unread;
                    b.mentions += gb.mentions;
                }
                b
            })
        })
    };
    // Unnamed folders are labelled by their servers, like "A, B, C".
    let label = if name.is_empty() {
        let names: Vec<String> = ctx.peek(|s| {
            gl.with_value(|g| {
                g.iter()
                    .filter_map(|x| s.guild(*x).map(|g| g.guild.name.clone()))
                    .collect()
            })
        });
        if names.is_empty() {
            t!("rail.folder").to_string()
        } else {
            names.join(", ")
        }
    } else {
        name.clone()
    };
    let selected_inside = move || {
        let cur = ctx.ui.guild.get();
        gl.with_value(|g| cur.is_some_and(|c| g.contains(&c)))
    };
    let style = color.clone().map(|c| format!("--folder-color:{c}"));
    let settings_open = RwSignal::new(false);
    let menu = move |ev: web_sys::MouseEvent| {
        ev.prevent_default();
        let entries = vec![
            MenuEntry::item(t!("rail.folder_settings"), IconName::Settings, move || {
                settings_open.set(true)
            }),
            MenuEntry::item(t!("shell.mark_read"), IconName::Check, move || {
                let unread: Vec<_> = ctx.peek(|s| {
                    gl.with_value(|g| {
                        s.channels()
                            .filter(|c| {
                                c.guild_id.is_some_and(|x| g.contains(&x)) && s.is_unread(c.id)
                            })
                            .map(|c| c.id)
                            .collect()
                    })
                });
                if let Some(c) = ctx.client() {
                    leptos::task::spawn_local(async move {
                        for ch in unread {
                            let _ = c.ack(ch).await;
                        }
                    });
                }
            }),
        ];
        ctx.ui.context_menu.set(Some(ContextMenuState {
            x: ev.client_x() as f64,
            y: ev.client_y() as f64,
            entries,
        }));
    };
    let (fname, fcolor) = (name, color);
    view! {
        <div
            class=move || format!(
                "rail-item rail-folder-item{}{}",
                if badge().unread && !open() { " unread" } else { "" },
                if selected_inside() && !open() { " selected" } else { "" },
            )
            data-rail-top=top
        >
            <span class="rail-pill"></span>
            <div class=move || if open() { "rail-folder open" } else { "rail-folder" } style=style>
                <button
                    class="rail-folder-btn"
                    data-drag-folder=top
                    aria-label=label.clone()
                    aria-expanded=move || if open() { "true" } else { "false" }
                    data-tooltip=label.clone()
                    data-tooltip-pos="right"
                    on:click=toggle
                    on:contextmenu=menu
                >
                    <span class="folder-face folder-icon" aria-hidden="true"><Icon name=IconName::Folder/></span>
                    <span class="folder-face folder-grid" aria-hidden="true">
                        {gl.with_value(|g| g.iter().take(4).map(|x| view! { <span class="mini"><GuildIcon guild=*x/></span> }).collect_view())}
                    </span>
                    {move || {
                        let b = badge();
                        (b.mentions > 0 && !open()).then(|| view! { <Badge count=b.mentions/> })
                    }}
                </button>
                <div class="rail-folder-guilds">
                    <Show when=open>
                        {gl.with_value(|g| g.iter().enumerate().map(|(k, x)| view! { <RailGuild guild=*x top=top inner=k/> }).collect_view())}
                    </Show>
                </div>
            </div>
            <Show when=move || settings_open.get()>
                <FolderSettings index=index name=fname.clone() color=fcolor.clone() on_close=Callback::new(move |_| settings_open.set(false))/>
            </Show>
        </div>
    }
}

const FOLDER_COLORS: &[&str] = &[
    "#7565ff", "#4f8cff", "#2bb5a8", "#3ecf8e", "#f5b84a", "#ff7a3d", "#f2545b", "#e467b0",
    "#8d96a8",
];

/// Rename / recolour a folder (saved to the synced settings).
#[component]
fn FolderSettings(
    index: usize,
    name: String,
    color: Option<String>,
    on_close: Callback<()>,
) -> impl IntoView {
    let ctx = use_app();
    let name = RwSignal::new(name);
    let color = RwSignal::new(color.unwrap_or_else(|| FOLDER_COLORS[0].to_string()));
    let save = move || {
        let Some(c) = ctx.client() else { return };
        let (n, col) = (
            name.get_untracked().trim().to_string(),
            color.get_untracked(),
        );
        let toaster = ctx.toaster;
        leptos::task::spawn_local(async move {
            let res = c
                .update_settings(move |s| {
                    if let Some(f) = s.guild_folders.get_mut(index) {
                        f.name = n.chars().take(32).collect();
                        f.color = miackalvin_proto::models::Color::parse_css(&col);
                    }
                })
                .await;
            if let Err(e) = res {
                toaster.error(t!("shell.rail_save_failed"), e.user_message());
            }
        });
        on_close.run(());
    };
    view! {
        <Modal title=t!("rail.folder_settings").to_string() on_close=on_close>
            <form class="modal-body" on:submit=move |ev| { ev.prevent_default(); save(); }>
                <Input value=name label=t!("rail.folder_name") placeholder=t!("rail.folder_name.placeholder").to_string() autofocus=true/>
                <ColorPicker
                    label=t!("rail.folder_color")
                    value=Signal::derive(move || color.get())
                    on_change=Callback::new(move |c: String| color.set(c))
                    presets=FOLDER_COLORS
                />
                <div class="row-end">
                    <Button variant=Variant::Ghost on_click=move |_| on_close.run(())>{t!("common.cancel")}</Button>
                    <Button submit=true>{t!("common.save")}</Button>
                </div>
            </form>
        </Modal>
    }
}

// ─── drag to rearrange ────────────────────────────────────────────────────

/// Pointer-driven (not HTML5 drag-and-drop, which the desktop webview's
/// file-drop handling disables on Windows).
#[derive(Default)]
struct DragState {
    start: Option<(f64, f64, i32)>,
    what: Option<RailDrag>,
    active: bool,
    target: Option<RailDrop>,
    hinted: Option<web_sys::Element>,
}

const DRAG_THRESHOLD: f64 = 5.0;

fn attr(el: &web_sys::Element, name: &str) -> Option<String> {
    el.closest(&format!("[{name}]"))
        .ok()
        .flatten()
        .and_then(|e| e.get_attribute(name))
}

impl DragState {
    fn reset(&mut self) {
        if let Some(h) = self.hinted.take() {
            let _ = h.remove_attribute("data-drop");
        }
        if self.active
            && let Some(b) = crate::platform::document().and_then(|d| d.body())
        {
            let _ = b.class_list().remove_1("rail-dragging");
        }
        *self = Self::default();
    }

    fn down(&mut self, ev: &web_sys::PointerEvent) {
        self.reset();
        if ev.button() != 0 {
            return;
        }
        let Some(el) = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        else {
            return;
        };
        self.what = if let Some(g) = attr(&el, "data-drag-guild") {
            uuid::Uuid::parse_str(&g)
                .ok()
                .map(|u| RailDrag::Guild(GuildId(u)))
        } else {
            attr(&el, "data-drag-folder")
                .and_then(|i| i.parse().ok())
                .map(RailDrag::Folder)
        };
        if self.what.is_some() {
            self.start = Some((ev.client_x() as f64, ev.client_y() as f64, ev.pointer_id()));
        }
    }

    fn moved(&mut self, ctx: AppCtx, ev: &web_sys::PointerEvent) {
        let Some((x0, y0, id)) = self.start else {
            return;
        };
        let (x, y) = (ev.client_x() as f64, ev.client_y() as f64);
        if !self.active {
            if (x - x0).hypot(y - y0) < DRAG_THRESHOLD {
                return;
            }
            self.active = true;
            // Capturing the pointer also keeps the release from clicking the
            // button the drag started on.
            if let Some(t) = ev
                .current_target()
                .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            {
                let _ = t.set_pointer_capture(id);
            }
            if let Some(b) = crate::platform::document().and_then(|d| d.body()) {
                let _ = b.class_list().add_1("rail-dragging");
            }
        }
        ev.prevent_default();
        let (target, el, zone) = self.drop_at(ctx, x, y).unwrap_or((None, None, ""));
        if self.hinted != el
            && let Some(h) = self.hinted.take()
        {
            let _ = h.remove_attribute("data-drop");
        }
        if let Some(e) = &el {
            let _ = e.set_attribute("data-drop", zone);
        }
        self.hinted = el;
        self.target = target;
    }

    /// Drop target under the pointer, the element to highlight and how.
    #[allow(clippy::type_complexity)]
    fn drop_at(
        &self,
        ctx: AppCtx,
        x: f64,
        y: f64,
    ) -> Option<(Option<RailDrop>, Option<web_sys::Element>, &'static str)> {
        let what = self.what?;
        let doc = crate::platform::document()?;
        let hit = doc.element_from_point(x as f32, y as f32)?;
        let folder_drag = matches!(what, RailDrag::Folder(_));
        if let Some(end) = hit.closest("[data-rail-end]").ok().flatten() {
            let len = ctx.peek(|s| s.rail_items().len());
            return Some((
                Some(RailDrop::Before {
                    top: len,
                    inner: None,
                }),
                Some(end),
                "before",
            ));
        }
        let item = hit.closest("[data-rail-top]").ok().flatten()?;
        let top: usize = item.get_attribute("data-rail-top")?.parse().ok()?;
        let r = item.get_bounding_client_rect();
        let f = ((y - r.top()) / r.height().max(1.0)).clamp(0.0, 1.0);
        let inner = item
            .get_attribute("data-rail-inner")
            .and_then(|k| k.parse::<usize>().ok());
        Some(match inner {
            // a guild inside an open folder
            Some(k) if !folder_drag => {
                if f < 0.5 {
                    (
                        Some(RailDrop::Before {
                            top,
                            inner: Some(k),
                        }),
                        Some(item),
                        "before",
                    )
                } else {
                    (
                        Some(RailDrop::Before {
                            top,
                            inner: Some(k + 1),
                        }),
                        Some(item),
                        "after",
                    )
                }
            }
            _ => {
                // top-level item (or, for a folder drag, its whole folder)
                let item = if inner.is_some() {
                    item.parent_element()?
                        .closest("[data-rail-top]")
                        .ok()
                        .flatten()?
                } else {
                    item
                };
                let (lo, hi) = if folder_drag {
                    (0.5, 0.5)
                } else {
                    (0.25, 0.75)
                };
                if f < lo {
                    (
                        Some(RailDrop::Before { top, inner: None }),
                        Some(item),
                        "before",
                    )
                } else if f > hi {
                    (
                        Some(RailDrop::Before {
                            top: top + 1,
                            inner: None,
                        }),
                        Some(item),
                        "after",
                    )
                } else {
                    (Some(RailDrop::Into { top }), Some(item), "into")
                }
            }
        })
    }

    fn up(&mut self, _ev: &web_sys::PointerEvent) -> Option<(RailDrag, RailDrop)> {
        let out = if self.active {
            self.what.zip(self.target)
        } else {
            None
        };
        self.reset();
        out
    }
}

fn apply_move(ctx: AppCtx, from: RailDrag, to: RailDrop) {
    let Some((order, folders)) = ctx.peek(|s| s.rail_move(from, to)) else {
        return;
    };
    let Some(client) = ctx.client() else { return };
    // Keep open the folders that were open (matched by their guilds), plus
    // the one just dropped into.
    let old = ctx.peek(|s| s.settings().guild_folders.clone());
    let mut keep: Vec<GuildId> = ctx.ui.open_folders.with_untracked(|o| {
        o.iter()
            .filter_map(|i| old.get(*i))
            .flat_map(|f| f.guilds.clone())
            .collect()
    });
    if let (RailDrag::Guild(g), RailDrop::Before { inner: Some(_), .. }) = (from, to) {
        keep.push(g);
    }
    let open: std::collections::HashSet<usize> = folders
        .iter()
        .enumerate()
        .filter(|(_, f)| f.guilds.iter().any(|g| keep.contains(g)))
        .map(|(i, _)| i)
        .collect();
    ctx.ui.open_folders.set(open);
    let toaster = ctx.toaster;
    leptos::task::spawn_local(async move {
        if let Err(e) = client
            .update_settings(move |s| {
                s.guild_order = order;
                s.guild_folders = folders;
            })
            .await
        {
            toaster.error(t!("shell.rail_save_failed"), e.user_message());
        }
    });
}
