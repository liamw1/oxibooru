use crate::api::error::{ApiError, ApiResult};
use crate::config::Config;
use crate::content::decode;
use crate::content::hash::PostHash;
use crate::content::upload::UploadToken;
use crate::model::enums::MimeType;
use axum::body::Bytes;
use futures_core::Stream;
use image::error::ImageError;
use image::{DynamicImage, ImageResult};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;
use strum::{Display, IntoStaticStr};
use tokio::fs::File;
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio::time::MissedTickBehavior;
use tracing::warn;

/// Represents important data directories.
#[derive(Clone, Copy, PartialEq, Eq, Display, IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub enum Directory {
    Avatars,
    CustomThumbnails,
    DeletedPosts,
    GeneratedThumbnails,
    Posts,
    TemporaryUploads,
}

/// Returns the size of the file at `path` in bytes as an i64
pub fn file_size(path: &Path) -> std::io::Result<i64> {
    path.metadata()
        .map(|metadata| i64::try_from(metadata.len()).expect("File size must be less than i64::MAX"))
}

/// Saves streamed file contents to the temporary uploads, inferring the MIME type from the
/// content's magic bytes. Returns the name of the file written.
///
/// Does not perform cleanup on error. It instead relies on the cleanup task spawned from
/// `spawn_temporary_uploads_cleanup_task` to clean out failed uploads.
pub async fn save_uploaded_file<S, E>(config: &Config, stream: S) -> ApiResult<UploadToken>
where
    S: Stream<Item = Result<Bytes, E>>,
    ApiError: From<E>,
{
    const KB: usize = 1024;
    const MB: usize = 1024 * KB;
    const SNIFF_LEN: usize = KB / 2;
    const BUFFER_CAPACITY: usize = 4 * MB;

    let mut stream = pin!(stream);
    let mut next_chunk = async || std::future::poll_fn(|ctx| stream.as_mut().poll_next(ctx)).await;
    let max_upload_size = usize::try_from(config.limits.max_upload_size).unwrap_or(usize::MAX);

    // Buffer enough of the stream to infer MIME type
    let mut total = 0;
    let mut prefix = Vec::with_capacity(SNIFF_LEN);
    while prefix.len() < SNIFF_LEN
        && let Some(chunk) = next_chunk().await
    {
        let chunk = chunk?;
        total += chunk.len();
        if total > max_upload_size {
            return Err(ApiError::ContentTooLarge);
        }
        prefix.extend_from_slice(&chunk);
    }
    let mime_type = decode::infer_mime_type(&prefix)?;

    std::fs::create_dir_all(config.path(Directory::TemporaryUploads))?;

    let upload_token = UploadToken::new(mime_type);
    let upload_path = upload_token.path(config);

    // Create a buffered writer to reduce frequency of syscalls when writing file
    let file = File::create(upload_path).await?;
    let mut writer = BufWriter::with_capacity(BUFFER_CAPACITY, file);

    writer.write_all(&prefix).await?;
    while let Some(chunk) = next_chunk().await {
        let chunk = chunk?;
        total += chunk.len();
        if total > max_upload_size {
            return Err(ApiError::ContentTooLarge);
        }
        writer.write_all(&chunk).await?;
    }
    writer.flush().await?;

    Ok(upload_token)
}

/// Saves `thumbnail` of the temporary upload represented by `token` to disk.
pub fn save_upload_thumbnail(config: &Config, token: &UploadToken, thumbnail: DynamicImage) -> ImageResult<()> {
    thumbnail.into_rgb8().save(token.thumbnail_path(config))
}

/// Saves custom avatar `thumbnail` for user with lowercase name `lowercase_username` to disk.
/// Returns size of the thumbnail in bytes.
pub fn save_custom_avatar(config: &Config, lowercase_username: &str, thumbnail: DynamicImage) -> ImageResult<i64> {
    std::fs::create_dir_all(config.path(Directory::Avatars))?;

    let avatar_path = config.custom_avatar_path(lowercase_username);
    thumbnail.into_rgb8().save(&avatar_path)?;
    file_size(&avatar_path).map_err(ImageError::from)
}

/// Deletes custom avatar for user with lowercase name `lowercase_username` from disk, if it exists.
pub fn delete_custom_avatar(config: &Config, lowercase_username: &str) -> std::io::Result<()> {
    let custom_avatar_path = config.custom_avatar_path(lowercase_username);
    remove_if_exists(&custom_avatar_path)
}

/// Saves generated `thumbnail` of `post` to disk. Returns size of the thumbnail in bytes.
pub fn save_generated_thumbnail(post: &PostHash, thumbnail: DynamicImage) -> ImageResult<i64> {
    save_post_thumbnail(&post.generated_thumbnail_path(), thumbnail)
}

/// Saves custom `thumbnail` of `post` to disk. Returns size of the thumbnail in bytes.
pub fn save_custom_thumbnail(post: &PostHash, thumbnail: DynamicImage) -> ImageResult<i64> {
    save_post_thumbnail(&post.custom_thumbnail_path(), thumbnail)
}

/// Delete custom thumbnail of `post` from disk.
pub fn delete_custom_thumbnail(post: &PostHash) -> std::io::Result<()> {
    remove_if_exists(&post.custom_thumbnail_path())
}

/// Deletes generated and custom thumbnails of `post` from disk.
pub fn delete_thumbnails(post: &PostHash) -> std::io::Result<()> {
    remove_if_exists(&post.generated_thumbnail_path())?;
    delete_custom_thumbnail(post)
}

pub fn delete_content(config: &Config, post: &PostHash, mime_type: MimeType) -> std::io::Result<()> {
    let content_path = post.content_path(mime_type);
    if config.delete_source_files {
        remove_if_exists(&content_path)
    } else if content_path.try_exists()? {
        move_file(&content_path, &post.deleted_content_path(mime_type))
    } else {
        Ok(())
    }
}

/// Moves file from `from` to `to`.
/// Tries simply renaming first and falls back to copy/remove if `from` and `to`
/// are on different file systems.
pub fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to.parent().unwrap_or(Path::new("")))?;
    if let Err(err) = std::fs::rename(from, to) {
        if err.kind() == ErrorKind::CrossesDevices {
            std::fs::copy(from, to)?;
            std::fs::remove_file(from)?;
        } else {
            return Err(err);
        }
    }

    // Set appropriate permissions since we usually use this function to move
    // content to a permanent location
    if let Err(err) = set_permissions(to) {
        warn!("Failed to set permissions for {}. Reason: {err}", to.display());
    }
    Ok(())
}

pub fn link_or_copy_file(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to.parent().unwrap_or(Path::new("")))?;
    remove_if_exists(to)?;
    // Not all file systems support hard links
    if std::fs::hard_link(from, to).is_err() {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

/// Removes `file` if it exists.
pub fn remove_if_exists(file: &Path) -> std::io::Result<()> {
    if let Err(err) = std::fs::remove_file(file)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        Err(err)
    } else {
        Ok(())
    }
}

/// Spawns an asynchronous task that periodically checks the temporary
/// upload directory for stale file uploads and deletes them.
pub fn spawn_temporary_uploads_cleanup_task(config: Arc<Config>) {
    const SWEEP_INTERVAL: Duration = Duration::from_hours(4);

    tokio::spawn(async move {
        let mut uploads = HashMap::new();
        let mut interval = tokio::time::interval(SWEEP_INTERVAL);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            remove_stale_uploads(&config, &mut uploads);
        }
    });
}

fn save_post_thumbnail(path: &Path, thumbnail: DynamicImage) -> ImageResult<i64> {
    remove_if_exists(path)?;
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new("")))?;

    thumbnail.into_rgb8().save(path)?;
    file_size(path).map_err(ImageError::from)
}

/// Removes any stale files in the temporary uploads directory that are contained within `uploads`.
fn remove_stale_uploads(config: &Config, uploads: &mut HashMap<PathBuf, u64>) {
    let temporary_uploads_path = config.path(Directory::TemporaryUploads);
    let directory_iter = match std::fs::read_dir(temporary_uploads_path) {
        Ok(iter) => iter,
        Err(err) => {
            if err.kind() == ErrorKind::NotFound {
                // Directory must have been deleted after startup. Clear uploads map
                uploads.clear();
            } else {
                warn!("Failed to cleanup temporary uploads directory: {err}");
            }
            return;
        }
    };

    let mut seen_files = HashSet::new();
    for file in directory_iter {
        let path = match file {
            Ok(entry) => entry.path(),
            Err(err) => {
                warn!("Failed to read directory entry: {err}");
                continue;
            }
        };
        let filesize = match path.metadata() {
            Ok(metadata) => metadata.len(),
            Err(err) => {
                if err.kind() != ErrorKind::NotFound {
                    warn!("Failed to read metadata for {}: {err}", path.display());
                    seen_files.insert(path);
                }
                continue;
            }
        };

        match uploads.entry(path.clone()) {
            Entry::Occupied(mut entry) => {
                // If filesize has grown, assume file is still downloading and don't delete
                if filesize > *entry.get() {
                    *entry.get_mut() = filesize;
                    seen_files.insert(path);
                } else if let Err(err) = remove_if_exists(&path) {
                    warn!("Failed to remove {}: {err}", path.display());
                    seen_files.insert(path);
                } else {
                    entry.remove();
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(filesize);
                seen_files.insert(path);
            }
        }
    }

    // Drop entries for files that no longer exist
    uploads.retain(|path, _| seen_files.contains(path));
}

/// Makes `path` readable to world. Used to avoid permissions issues on some systems.
fn set_permissions(path: &Path) -> std::io::Result<()> {
    const STANDARD_PERMISSIONS: u32 = 0o644;

    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(STANDARD_PERMISSIONS);
    std::fs::set_permissions(path, permissions)
}
