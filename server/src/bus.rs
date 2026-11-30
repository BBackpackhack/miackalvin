//! Event dispatch. Handlers call [`AppState::dispatch`] after committing a
//! change; the bus resolves the audience (respecting channel permissions) and
//! pushes the event to every matching gateway session. Internal subscribers
//! (search indexer, embed worker, voice) can listen via [`EventBus::subscribe`].

use crate::perms::PermService;
use crate::state::AppState;
use miackalvin_proto::gateway::Event;
use miackalvin_proto::*;
use std::sync::Arc;
use tokio::sync::broadcast;

/// Who should receive an event.
#[derive(Clone, Debug)]
pub enum Target {
    User(UserId),
    Users(Vec<UserId>),
    /// Every online member of the guild.
    Guild(GuildId),
    /// Online guild members who have `perm` in `channel` (VIEW_CHANNEL implied).
    GuildChannel {
        guild: GuildId,
        channel: ChannelId,
        perm: Permissions,
    },
    /// Online guild members with a guild-level permission (e.g. audit/mod events).
    GuildPerm {
        guild: GuildId,
        perm: Permissions,
    },
    /// A single gateway session (e.g. ephemeral replies, voice signalling).
    GatewaySession(String),
    /// Every online user (admin notices).
    Everyone,
}

#[derive(Clone, Debug)]
pub struct Dispatched {
    pub target: Target,
    pub event: Arc<Event>,
}

pub struct EventBus {
    tx: broadcast::Sender<Arc<Dispatched>>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(4096);
        Self { tx }
    }
    /// Internal listeners (lossy if they lag).
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Dispatched>> {
        self.tx.subscribe()
    }
}

impl AppState {
    /// Send `event` to `target`. Never fails: errors resolving audiences are logged.
    pub async fn dispatch(&self, target: Target, event: Event) {
        let event = Arc::new(event);
        let users = match self.resolve(&target).await {
            Ok(u) => u,
            Err(e) => {
                tracing::warn!(
                    ?e,
                    event = event.name(),
                    "failed to resolve dispatch target"
                );
                return;
            }
        };
        match users {
            Audience::Sessions(ids) => {
                for id in ids {
                    if let Some(s) = self.registry.session(&id) {
                        s.push(event.clone());
                    }
                }
            }
            Audience::Users(users) => {
                for u in users {
                    for s in self.registry.sessions_of(u) {
                        s.push(event.clone());
                    }
                }
            }
        }
        let _ = self.bus.tx.send(Arc::new(Dispatched { target, event }));
    }

    /// The users a dispatch to `target` would reach right now (for guild
    /// targets: online members passing the permission check). For events
    /// whose payload differs per recipient: resolve once, then dispatch
    /// tailored copies with [`Target::Users`]. Session targets yield nobody.
    pub async fn audience_users(&self, target: &Target) -> crate::ApiResult<Vec<UserId>> {
        Ok(match self.resolve(target).await? {
            Audience::Users(users) => users,
            Audience::Sessions(_) => vec![],
        })
    }

    async fn resolve(&self, target: &Target) -> crate::ApiResult<Audience> {
        Ok(match target {
            Target::User(u) => Audience::Users(vec![*u]),
            Target::Users(us) => {
                let mut v = us.clone();
                v.sort();
                v.dedup();
                Audience::Users(v)
            }
            Target::Guild(g) => Audience::Users(self.registry.online_in_guild(*g)),
            Target::GuildChannel {
                guild,
                channel,
                perm,
            } => {
                let snap = self.perms.snapshot(*guild).await?;
                let mut out = vec![];
                for u in self.registry.online_in_guild(*guild) {
                    let Some(m) = self.perms.member(*guild, u).await? else {
                        continue;
                    };
                    let p = PermService::compute(&snap, &m, u, *channel).unwrap_or_default();
                    if p.contains(Permissions::VIEW_CHANNEL | *perm) {
                        out.push(u);
                    }
                }
                Audience::Users(out)
            }
            Target::GuildPerm { guild, perm } => {
                let mut out = vec![];
                for u in self.registry.online_in_guild(*guild) {
                    if let Ok(a) = self.perms.guild(u, *guild).await
                        && a.perms.contains(*perm)
                    {
                        out.push(u);
                    }
                }
                Audience::Users(out)
            }
            Target::GatewaySession(id) => Audience::Sessions(vec![id.clone()]),
            Target::Everyone => Audience::Users(self.registry.online_users()),
        })
    }
}

enum Audience {
    Users(Vec<UserId>),
    Sessions(Vec<String>),
}
