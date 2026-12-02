//! Guild onboarding: rules screening, welcome screen and role-picker prompts.
//!
//! `invites::add_member` marks new members `pending` when onboarding is
//! enabled with rules; `PermService` restricts pending members to read-only.
//! Completing onboarding accepts the rules, grants the roles of the selected
//! options and clears `pending`.

use super::{Json, Path};
use crate::auth::Auth;
use crate::bus::Target;
use crate::db;
use crate::error::{ApiError, ApiResult, Validator};
use crate::perms::GuildAccess;
use crate::ratelimit::quotas;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::routing::{get, post};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use std::collections::HashSet;

const MAX_RULES: usize = 20;
const MAX_PROMPTS: usize = 15;
const MAX_OPTIONS: usize = 50;
const MAX_OPTION_ROLES: usize = 10;
const MAX_FEATURED: usize = 5;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::GUILD_ONBOARDING, get(get_onboarding).put(put_onboarding))
        .route(r::GUILD_ONBOARDING_COMPLETE, post(complete))
}

pub async fn load_onboarding(db: &sqlx::PgPool, g: GuildId) -> ApiResult<Onboarding> {
    let v: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT onboarding FROM guilds WHERE id = $1")
            .bind(g.0)
            .fetch_optional(db)
            .await?;
    let v = v.ok_or_else(|| ApiError::not_found("guild"))?;
    Ok(serde_json::from_value(v).unwrap_or_default())
}

async fn get_onboarding(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Onboarding>> {
    state.perms.guild(auth.user_id, g).await?;
    Ok(axum::Json(load_onboarding(&state.db, g).await?))
}

fn check_emoji(e: &Option<ReactionEmoji>) -> Result<(), &'static str> {
    match e {
        None => Ok(()),
        Some(ReactionEmoji::Unicode { value }) => {
            let n = value.chars().count();
            if n == 0 || n > 16 || value.chars().any(validate::is_forbidden_char) {
                Err("invalid emoji")
            } else {
                Ok(())
            }
        }
        Some(ReactionEmoji::Custom { name, .. }) => validate::emoji_name(name),
    }
}

/// Validate the document shape; returns the role ids it references.
fn validate_shape(ob: &Onboarding, v: &mut Validator) -> Vec<RoleId> {
    v.check(
        "welcome_message",
        validate::content_text(&ob.welcome_message, 2000),
    );
    if ob.rules.len() > MAX_RULES {
        v.fail("rules", "too many rules");
    }
    for r in &ob.rules {
        if r.trim().is_empty() || validate::content_text(r, 500).is_err() {
            v.fail("rules", "rules must be 1-500 characters");
        }
    }
    if ob.prompts.len() > MAX_PROMPTS {
        v.fail("prompts", "too many prompts");
    }
    let mut prompt_ids = HashSet::new();
    let mut option_ids = HashSet::new();
    let mut roles = vec![];
    for p in &ob.prompts {
        if !prompt_ids.insert(p.id) {
            v.fail("prompts", "duplicate prompt id");
        }
        v.check("prompts.title", validate::display_text(&p.title, 1, 100));
        if p.options.is_empty() || p.options.len() > MAX_OPTIONS {
            v.fail("prompts.options", "1-50 options per prompt");
        }
        for o in &p.options {
            if !option_ids.insert(o.id) {
                v.fail("prompts.options", "option ids must be unique");
            }
            v.check(
                "prompts.options.label",
                validate::display_text(&o.label, 1, 100),
            );
            if let Some(d) = &o.description {
                v.check(
                    "prompts.options.description",
                    validate::content_text(d, 200),
                );
            }
            v.check("prompts.options.emoji", check_emoji(&o.emoji));
            if o.role_ids.len() > MAX_OPTION_ROLES {
                v.fail("prompts.options.role_ids", "too many roles");
            }
            roles.extend(o.role_ids.iter().copied());
        }
    }
    if ob.featured_channels.len() > MAX_FEATURED {
        v.fail("featured_channels", "at most 5 featured channels");
    }
    for c in &ob.featured_channels {
        v.check(
            "featured_channels.description",
            validate::content_text(&c.description, 200),
        );
        v.check("featured_channels.emoji", check_emoji(&c.emoji));
    }
    roles.sort();
    roles.dedup();
    roles
}

async fn put_onboarding(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(ob): Json<Onboarding>,
) -> ApiResult<axum::Json<Onboarding>> {
    let access: GuildAccess = state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_GUILD)
        .await?;
    state.ratelimit.enforce(
        &format!("onboarding:{}", auth.user_id),
        quotas::GENERAL_WRITE,
    )?;
    let mut v = Validator::new();
    let role_ids = validate_shape(&ob, &mut v);
    // Roles: in this guild, not @everyone, not bot-managed, below the actor, and
    // carrying only permissions the actor holds. Onboarding grants roles to
    // members as a self-service action, so — exactly like a direct role grant
    // (`roles::member_role_checks`) — the configurer must be allowed to hand out
    // every permission the role carries. Checking only position would let a
    // MANAGE_GUILD moderator wire an ADMINISTRATOR role into a prompt and have
    // any member self-escalate by completing onboarding.
    if !role_ids.is_empty() {
        let rows: Vec<(uuid::Uuid, i32, bool, i64)> = sqlx::query_as(
            "SELECT id, position, managed, permissions FROM roles WHERE guild_id = $1 AND id = ANY($2)",
        )
        .bind(g.0)
        .bind(role_ids.iter().map(|r| r.0).collect::<Vec<_>>())
        .fetch_all(&state.db)
        .await?;
        let highest = access.highest_position();
        for rid in &role_ids {
            match rows.iter().find(|r| r.0 == rid.0) {
                _ if rid.is_everyone_of(g) => {
                    v.fail("prompts.options.role_ids", "@everyone cannot be granted");
                }
                None => {
                    v.fail("prompts.options.role_ids", "unknown role");
                }
                Some((_, _, true, _)) => {
                    v.fail(
                        "prompts.options.role_ids",
                        "managed roles cannot be granted",
                    );
                }
                Some((_, pos, _, _)) if !access.is_owner() && *pos >= highest => {
                    v.fail(
                        "prompts.options.role_ids",
                        "roles must be below your highest role",
                    );
                }
                Some((_, _, _, perms)) => {
                    let role_perms = Permissions::from_bits_truncate(*perms as u64);
                    if crate::api::roles::can_grant(&access, role_perms).is_err() {
                        v.fail(
                            "prompts.options.role_ids",
                            "you cannot grant a role with permissions you don't have",
                        );
                    }
                }
            }
        }
    }
    if !ob.featured_channels.is_empty() {
        let ids: Vec<uuid::Uuid> = ob
            .featured_channels
            .iter()
            .map(|c| c.channel_id.0)
            .collect();
        let n: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT id) FROM channels WHERE guild_id = $1 AND id = ANY($2)",
        )
        .bind(g.0)
        .bind(&ids)
        .fetch_one(&state.db)
        .await?;
        if n as usize != ids.iter().collect::<HashSet<_>>().len() {
            v.fail("featured_channels", "unknown channel");
        }
    }
    v.finish()?;
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE guilds SET onboarding = $2 WHERE id = $1")
        .bind(g.0)
        .bind(serde_json::to_value(&ob).unwrap_or_default())
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::OnboardingUpdate,
        None,
        serde_json::json!({ "enabled": { "new": ob.enabled } }),
        None,
    )
    .await?;
    tx.commit().await?;
    state
        .dispatch(
            Target::Guild(g),
            Event::GuildOnboardingUpdate {
                guild_id: g,
                onboarding: ob.clone(),
            },
        )
        .await;
    Ok(axum::Json(ob))
}

async fn complete(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(req): Json<CompleteOnboardingRequest>,
) -> ApiResult<axum::Json<Member>> {
    // Membership (pending members are members too).
    state
        .perms
        .member(g, auth.user_id)
        .await?
        .ok_or_else(|| ApiError::not_found("guild"))?;
    state.ratelimit.enforce(
        &format!("onboarding:{}", auth.user_id),
        quotas::GENERAL_WRITE,
    )?;
    let ob = load_onboarding(&state.db, g).await?;
    let mut v = Validator::new();
    if ob.enabled && !ob.rules.is_empty() && !req.accepted_rules {
        v.fail("accepted_rules", "you must accept the rules");
    }
    let selected: HashSet<u32> = req.options.iter().copied().collect();
    let known: HashSet<u32> = ob
        .prompts
        .iter()
        .flat_map(|p| p.options.iter().map(|o| o.id))
        .collect();
    if !selected.is_subset(&known) {
        v.fail("options", "unknown option");
    }
    let mut roles: Vec<RoleId> = vec![];
    for p in &ob.prompts {
        let chosen: Vec<&OnboardingOption> = p
            .options
            .iter()
            .filter(|o| selected.contains(&o.id))
            .collect();
        if p.single_select && chosen.len() > 1 {
            v.fail(
                "options",
                format!("choose only one option for “{}”", p.title),
            );
        }
        if ob.enabled && p.required && chosen.is_empty() {
            v.fail("options", format!("“{}” is required", p.title));
        }
        roles.extend(chosen.iter().flat_map(|o| o.role_ids.iter().copied()));
    }
    v.finish()?;
    roles.sort();
    roles.dedup();
    let mut tx = state.db.begin().await?;
    if !roles.is_empty() {
        // Re-check at grant time: roles may have changed since the PUT.
        sqlx::query(
            "INSERT INTO member_roles (guild_id, user_id, role_id)
             SELECT $1, $2, r.id FROM roles r WHERE r.guild_id = $1 AND r.id = ANY($3) AND NOT r.managed AND r.id <> $1
             ON CONFLICT DO NOTHING",
        )
        .bind(g.0)
        .bind(auth.user_id.0)
        .bind(roles.iter().map(|r| r.0).collect::<Vec<_>>())
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("UPDATE members SET pending = FALSE WHERE guild_id = $1 AND user_id = $2")
        .bind(g.0)
        .bind(auth.user_id.0)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    state.perms.invalidate_member(g, auth.user_id);
    let member = db::load_member(&state.db, g, auth.user_id)
        .await?
        .ok_or_else(|| ApiError::not_found("guild"))?;
    state
        .dispatch(Target::Guild(g), Event::MemberUpdate(member.clone()))
        .await;
    Ok(axum::Json(member))
}
