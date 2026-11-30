//! TODO(features): emoji, stickers, soundboard routes. The loaders below are
//! used by GUILD_CREATE and must keep their signatures.

use crate::state::AppState;
use axum::Router;
use miackalvin_proto::models::*;
use miackalvin_proto::*;

pub fn router() -> Router<AppState> {
    Router::new()
}

pub async fn load_emojis(_db: &sqlx::PgPool, _guild: GuildId) -> sqlx::Result<Vec<Emoji>> {
    Ok(vec![])
}

pub async fn load_stickers(_db: &sqlx::PgPool, _guild: GuildId) -> sqlx::Result<Vec<Sticker>> {
    Ok(vec![])
}

/// `guild = None` → instance default sounds.
pub async fn load_sounds(_db: &sqlx::PgPool, _guild: Option<GuildId>) -> sqlx::Result<Vec<Sound>> {
    Ok(vec![])
}
