//! User reports. Message reports go to the guild's moderators (and instance
//! admins); user and guild reports go to instance admins only.

use super::{Json, Path};
use crate::auth::Auth;
use crate::db;
use crate::error::{ApiError, ApiResult, Validator};
use crate::ratelimit::Quota;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::routing::{get, patch, post};
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use sqlx::Row;
use sqlx::postgres::PgRow;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::REPORTS, post(create_report))
        .route(r::GUILD_REPORTS, get(guild_reports))
        .route(r::REPORT, patch(update_report))
}

/// Who may handle a guild's reports.
pub const REPORT_MODERATOR: Permissions = Permissions::from_bits_truncate(
    Permissions::MANAGE_GUILD.bits() | Permissions::MODERATE_MEMBERS.bits(),
);

pub const REPORT_COLS: &str = "id, reporter_id, guild_id, target, reason, status, created_at";

pub fn report_from_row(r: &PgRow) -> sqlx::Result<Option<Report>> {
    let Ok(target) = serde_json::from_value::<ReportTarget>(r.try_get("target")?) else {
        return Ok(None);
    };
    Ok(Some(Report {
        id: ReportId(r.try_get("id")?),
        reporter_id: UserId(r.try_get("reporter_id")?),
        target,
        guild_id: r.try_get::<Option<uuid::Uuid>, _>("guild_id")?.map(GuildId),
        reason: r.try_get("reason")?,
        status: db::parse_enum_or(&r.try_get::<String, _>("status")?, ReportStatus::Open),
        created_at: r.try_get("created_at")?,
    }))
}

pub fn reports_from_rows(rows: &[PgRow]) -> sqlx::Result<Vec<Report>> {
    let mut out = vec![];
    for r in rows {
        if let Some(rep) = report_from_row(r)? {
            out.push(rep);
        }
    }
    Ok(out)
}

/// Check the reporter can see the target; returns the guild that should handle it.
async fn resolve_target(
    state: &AppState,
    user: UserId,
    t: &ReportTarget,
) -> ApiResult<Option<GuildId>> {
    match t {
        ReportTarget::Message {
            channel_id,
            message_id,
        } => {
            let access = state.perms.channel(user, *channel_id).await?;
            access.require(Permissions::READ_MESSAGE_HISTORY)?;
            let msg =
                crate::api::messages::load_message(state, user, *channel_id, *message_id).await?;
            if msg.author.id == user && msg.webhook_id.is_none() {
                return Err(ApiError::bad_request("you can't report your own message"));
            }
            Ok(access.guild_id)
        }
        ReportTarget::User { user_id } => {
            if *user_id == user {
                return Err(ApiError::bad_request("you can't report yourself"));
            }
            if !crate::api::users::can_see_user(state, user, *user_id).await? {
                return Err(ApiError::not_found("user"));
            }
            Ok(None)
        }
        ReportTarget::Guild { guild_id } => {
            let member = state.perms.member(*guild_id, user).await?.is_some();
            let discoverable: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM guilds WHERE id = $1 AND discoverable)",
            )
            .bind(guild_id.0)
            .fetch_one(&state.db)
            .await?;
            if !member && !discoverable {
                return Err(ApiError::not_found("guild"));
            }
            // Reports about a guild go to instance admins, not that guild's mods.
            Ok(None)
        }
    }
}

async fn create_report(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<CreateReportRequest>,
) -> ApiResult<axum::Json<Report>> {
    auth.require_human()?;
    state
        .ratelimit
        .enforce(&format!("report:{}", auth.user_id), Quota::new(5, 600))?;
    let reason = req.reason.trim().to_string();
    Validator::new()
        .check(
            "reason",
            if reason.is_empty() {
                Err("a reason is required")
            } else {
                validate::content_text(&reason, 1000)
            },
        )
        .finish()?;
    let guild = resolve_target(&state, auth.user_id, &req.target).await?;
    let dup: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM reports WHERE reporter_id = $1 AND target = $2 AND status = 'open')",
    )
    .bind(auth.user_id.0)
    .bind(serde_json::to_value(&req.target).unwrap_or_default())
    .fetch_one(&state.db)
    .await?;
    if dup {
        return Err(ApiError::conflict("you already reported this"));
    }
    let id = ReportId::new();
    let row = sqlx::query(&format!(
        "INSERT INTO reports (id, reporter_id, guild_id, target, reason) VALUES ($1,$2,$3,$4,$5) RETURNING {REPORT_COLS}"
    ))
    .bind(id.0)
    .bind(auth.user_id.0)
    .bind(guild.map(|g| g.0))
    .bind(serde_json::to_value(&req.target).unwrap_or_default())
    .bind(&reason)
    .fetch_one(&state.db)
    .await?;
    report_from_row(&row)?
        .map(axum::Json)
        .ok_or_else(ApiError::internal)
}

async fn guild_reports(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Vec<Report>>> {
    let access = state.perms.guild(auth.user_id, g).await?;
    if !access.perms.intersects(REPORT_MODERATOR) {
        return Err(ApiError::missing(Permissions::MODERATE_MEMBERS));
    }
    let rows = sqlx::query(&format!(
        "SELECT {REPORT_COLS} FROM reports WHERE guild_id = $1 ORDER BY created_at DESC LIMIT 200"
    ))
    .bind(g.0)
    .fetch_all(&state.db)
    .await?;
    Ok(axum::Json(reports_from_rows(&rows)?))
}

async fn update_report(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<ReportId>,
    Json(req): Json<UpdateReportRequest>,
) -> ApiResult<axum::Json<Report>> {
    let guild: Option<Option<uuid::Uuid>> =
        sqlx::query_scalar("SELECT guild_id FROM reports WHERE id = $1")
            .bind(id.0)
            .fetch_optional(&state.db)
            .await?;
    let not_found = || ApiError::not_found("report");
    let guild = guild.ok_or_else(not_found)?;
    if !auth.is_admin() {
        let g = guild.ok_or_else(not_found)?;
        let access = state
            .perms
            .guild(auth.user_id, GuildId(g))
            .await
            .map_err(|_| not_found())?;
        if !access.perms.intersects(REPORT_MODERATOR) {
            return Err(ApiError::missing(Permissions::MODERATE_MEMBERS));
        }
    }
    let row = sqlx::query(&format!(
        "UPDATE reports SET status = $2 WHERE id = $1 RETURNING {REPORT_COLS}"
    ))
    .bind(id.0)
    .bind(db::enum_str(&req.status))
    .fetch_one(&state.db)
    .await?;
    report_from_row(&row)?
        .map(axum::Json)
        .ok_or_else(ApiError::internal)
}
