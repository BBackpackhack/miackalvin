//! Public instance info and cosmetics catalogue.

use crate::error::ApiResult;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::routing::get;
use miackalvin_proto::models::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use sqlx::Row;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::INSTANCE, get(instance))
        .route(r::COSMETICS, get(cosmetics))
}

async fn instance(State(state): State<AppState>) -> ApiResult<axum::Json<InstanceInfo>> {
    Ok(axum::Json(
        crate::gateway::ready::instance_info(&state).await?,
    ))
}

pub async fn load_cosmetics(db: &sqlx::PgPool) -> sqlx::Result<CosmeticsCatalog> {
    let effects = sqlx::query("SELECT id, name, description, renderer, preview_key, pack FROM profile_effects ORDER BY pack, name")
        .fetch_all(db)
        .await?
        .iter()
        .filter_map(|r| {
            Some(ProfileEffect {
                id: EffectId(r.try_get("id").ok()?),
                name: r.try_get("name").ok()?,
                description: r.try_get("description").ok()?,
                renderer: serde_json::from_value(r.try_get("renderer").ok()?).ok()?,
                preview: crate::db::asset(r.try_get("preview_key").ok()?, false),
                pack: r.try_get("pack").ok()?,
            })
        })
        .collect();
    let decorations = sqlx::query(
        "SELECT id, name, image_key, animated, pack FROM avatar_decorations ORDER BY pack, name",
    )
    .fetch_all(db)
    .await?
    .iter()
    .filter_map(|r| {
        Some(AvatarDecoration {
            id: DecorationId(r.try_get("id").ok()?),
            name: r.try_get("name").ok()?,
            image: Asset {
                key: r.try_get("image_key").ok()?,
                animated: r.try_get("animated").ok()?,
            },
            pack: r.try_get("pack").ok()?,
        })
    })
    .collect();
    Ok(CosmeticsCatalog {
        effects,
        decorations,
    })
}

async fn cosmetics(State(state): State<AppState>) -> ApiResult<axum::Json<CosmeticsCatalog>> {
    Ok(axum::Json(load_cosmetics(&state.db).await?))
}
