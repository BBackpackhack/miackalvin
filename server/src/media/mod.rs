//! Media storage, upload bookkeeping and safe outbound fetching.
//!
//! * [`Storage`] abstracts the blob backend (local filesystem by default).
//! * Uploads are a two-step flow: `POST /uploads` stores + processes the file
//!   and records an `uploads` row owned by the uploader; later requests
//!   reference it by `upload_id` and call [`claim_upload`], which verifies
//!   ownership/kind and marks it claimed.

pub mod fetch;
pub mod process;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use async_trait::async_trait;
use miackalvin_proto::rest::UploadKind;
use miackalvin_proto::validate::is_safe_storage_key;
use miackalvin_proto::{AttachmentId, UserId};
use std::path::PathBuf;

#[async_trait]
pub trait Storage: Send + Sync {
    async fn put(&self, key: &str, data: bytes::Bytes, content_type: &str) -> anyhow::Result<()>;
    async fn get(&self, key: &str) -> anyhow::Result<Option<bytes::Bytes>>;
    async fn delete(&self, key: &str) -> anyhow::Result<()>;
    async fn exists(&self, key: &str) -> anyhow::Result<bool> {
        Ok(self.get(key).await?.is_some())
    }
}

/// Filesystem storage rooted at a directory. Keys are validated so they can't
/// escape the root.
pub struct FsStorage {
    root: PathBuf,
}

impl FsStorage {
    pub fn new(root: PathBuf) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    fn path(&self, key: &str) -> anyhow::Result<PathBuf> {
        anyhow::ensure!(is_safe_storage_key(key), "unsafe storage key");
        Ok(self.root.join(key))
    }
}

#[async_trait]
impl Storage for FsStorage {
    async fn put(&self, key: &str, data: bytes::Bytes, _ct: &str) -> anyhow::Result<()> {
        let p = self.path(key)?;
        if let Some(parent) = p.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let tmp = p.with_extension(format!("tmp{}", crate::util::random_code(6)));
        tokio::fs::write(&tmp, &data).await?;
        tokio::fs::rename(&tmp, &p).await?;
        Ok(())
    }

    async fn get(&self, key: &str) -> anyhow::Result<Option<bytes::Bytes>> {
        let p = self.path(key)?;
        match tokio::fs::read(&p).await {
            Ok(d) => Ok(Some(d.into())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    async fn delete(&self, key: &str) -> anyhow::Result<()> {
        let p = self.path(key)?;
        match tokio::fs::remove_file(&p).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

/// An `uploads` row.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct UploadRow {
    pub id: uuid::Uuid,
    pub owner_id: uuid::Uuid,
    pub kind: String,
    pub key: String,
    pub filename: String,
    pub content_type: String,
    pub size: i64,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub duration_secs: Option<f32>,
    pub thumbnail_key: Option<String>,
    pub animated: bool,
}

/// Verify `upload_id` belongs to `owner`, has one of `kinds`, and is unclaimed; mark it claimed.
pub async fn claim_upload<'e, E: sqlx::Executor<'e, Database = sqlx::Postgres>>(
    db: E,
    owner: UserId,
    upload_id: AttachmentId,
    kinds: &[UploadKind],
) -> ApiResult<UploadRow> {
    let kinds: Vec<String> = kinds.iter().map(crate::db::enum_str).collect();
    sqlx::query_as::<_, UploadRow>(
        "UPDATE uploads SET claimed = TRUE
         WHERE id = $1 AND owner_id = $2 AND kind = ANY($3) AND NOT claimed
         RETURNING id, owner_id, kind, key, filename, content_type, size, width, height, duration_secs, thumbnail_key, animated",
    )
    .bind(upload_id.0)
    .bind(owner.0)
    .bind(&kinds)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| ApiError::field("upload_id", "unknown or already used upload"))
}

/// Resolve an image reference given in a PATCH body: an `upload_id` (UUID) of
/// the right kind owned by the user. Returns `(key, animated)`.
pub async fn resolve_image_ref(
    state: &AppState,
    owner: UserId,
    reference: &str,
    kinds: &[UploadKind],
) -> ApiResult<(String, bool)> {
    let id: AttachmentId = reference
        .parse()
        .map_err(|_| ApiError::field("upload_id", "expected an upload id"))?;
    let row = claim_upload(&state.db, owner, id, kinds).await?;
    Ok((row.key, row.animated))
}
