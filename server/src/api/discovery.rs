//! Instance-local guild discovery: guilds that opted in (`discoverable`).

use super::Query;
use crate::auth::Auth;
use crate::error::ApiResult;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::routing::get;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::DiscoveryQuery;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;

pub const PAGE: i64 = 24;

pub fn router() -> Router<AppState> {
    Router::new().route(r::DISCOVERY, get(discover))
}

async fn discover(
    State(state): State<AppState>,
    _auth: Auth,
    Query(q): Query<DiscoveryQuery>,
) -> ApiResult<axum::Json<Vec<GuildPreview>>> {
    let pattern =
        q.q.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                let mut p = String::from("%");
                for c in s.chars().take(100) {
                    if matches!(c, '%' | '_' | '\\') {
                        p.push('\\');
                    }
                    p.push(c);
                }
                p.push('%');
                p
            });
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT g.id FROM guilds g
         WHERE g.discoverable
           AND ($1::text IS NULL OR g.name ILIKE $1 ESCAPE '\\' OR g.description ILIKE $1 ESCAPE '\\')
         ORDER BY (SELECT count(*) FROM members m WHERE m.guild_id = g.id) DESC, g.id
         LIMIT $2 OFFSET $3",
    )
    .bind(pattern)
    .bind(PAGE)
    .bind(q.offset.unwrap_or(0).min(100_000) as i64)
    .fetch_all(&state.db)
    .await?;
    let mut out = Vec::with_capacity(ids.len());
    for g in ids {
        out.push(crate::api::invites::guild_preview(&state, GuildId(g)).await?);
    }
    Ok(axum::Json(out))
}
