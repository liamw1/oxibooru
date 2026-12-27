use crate::admin::input::PostEditor;
use crate::admin::{AdminResult, PRINT_INTERVAL, ProgressReporter, input};
use crate::api::context::Context;
use crate::api::error::ApiResult;
use crate::app::AppState;
use crate::content::hash::{Checksum, PostHash};
use crate::content::signature::SIGNATURE_VERSION;
use crate::content::thumbnail::ThumbnailType;
use crate::content::{decode, hash, signature, thumbnail};
use crate::model::enums::MimeType;
use crate::model::post::{CompressedSignature, NewPostSignature, Post, PostTag};
use crate::schema::{database_statistics, post, post_signature, post_tag};
use crate::search::Builder;
use crate::search::post::{QueryBuilder, Token};
use crate::snapshot::post::SnapshotData;
use crate::time::{DateTime, Timer};
use crate::update::tag::FetchMode;
use crate::{admin, filesystem, snapshot, update};
use diesel::dsl::exists;
use diesel::{Connection, ExpressionMethods, Insertable, OptionalExtension, QueryDsl, RunQueryDsl};
use rayon::iter::{IntoParallelIterator, ParallelIterator};
use std::collections::HashSet;
use tracing::{Level, error, info, warn};

/// Checks the integrity of all posts on the filesystem by comparing the stored
/// checksum with the checksum of the post content in its current state.
/// Meant to detect file corruption or silent modification.
pub fn check_integrity(state: &AppState, editor: &mut PostEditor) {
    input::user_input_loop(state, editor, |state: &AppState, editor: &mut PostEditor| {
        let post_ids = user_query(state, editor)?;

        let _timer = Timer::new("check_integrity");
        let progress = ProgressReporter::new(Level::INFO, "Posts checked", PRINT_INTERVAL);
        let failures = ProgressReporter::new(Level::WARN, "Integrity checks failed", None);
        post_ids
            .into_par_iter()
            .try_for_each(|post_id| check_integrity_in_parallel(state, post_id, &progress, &failures))?;
        Ok(())
    });
}

/// Recomputes posts checksums.
/// Useful when the way we compute checksums changes.
pub fn recompute_checksums(state: &AppState, editor: &mut PostEditor) {
    input::user_input_loop(state, editor, |state: &AppState, editor: &mut PostEditor| {
        let post_ids = user_query(state, editor)?;

        let _timer = Timer::new("recompute_checksums");
        let progress = ProgressReporter::new(Level::INFO, "Checksums computed", PRINT_INTERVAL);
        let duplicate_count = ProgressReporter::new(Level::WARN, "Duplicates found", PRINT_INTERVAL);
        post_ids
            .into_par_iter()
            .try_for_each(|post_id| recompute_checksum_in_parallel(state, post_id, &progress, &duplicate_count))?;
        Ok(())
    });
}

/// Recomputes both post signatures and signature indexes.
/// Useful when the post signature parameters change.
pub fn recompute_signatures(state: &AppState, editor: &mut PostEditor) {
    input::user_input_loop(state, editor, |state: &AppState, editor: &mut PostEditor| {
        let post_ids = user_query(state, editor)?;

        // Update signature version only after a successful data retrieval.
        // We do this before actually recomputing signatures so that server
        // can continue running during computation.
        diesel::update(database_statistics::table)
            .set(database_statistics::signature_version.eq(SIGNATURE_VERSION))
            .execute(&mut state.connection_pool.get_blocking()?)?;

        let _timer = Timer::new("recompute_signatures");
        let progress = ProgressReporter::new(Level::INFO, "Signatures computed", PRINT_INTERVAL);
        post_ids
            .into_par_iter()
            .try_for_each(|post_id| recompute_signature_in_parallel(state, post_id, &progress))
    });
}

/// Recomputes post signature indexes.
/// Useful when the post signature index parameters change.
///
/// This is much faster than recomputing the signatures, as this function doesn't require
/// reading post content from disk.
pub fn recompute_indexes(state: &AppState, editor: &mut PostEditor) {
    input::user_input_loop(state, editor, |state: &AppState, editor: &mut PostEditor| {
        let post_ids = user_query(state, editor)?;

        let _timer = Timer::new("recompute_indexes");
        let progress = ProgressReporter::new(Level::INFO, "Indexes computed", PRINT_INTERVAL);
        post_ids
            .into_par_iter()
            .try_for_each(|post_id| recompute_index_in_parallel(state, post_id, &progress))
    });
}

/// Recomputes post types.
/// Meant to apply changes to existing posts when post type definitions change.
pub fn recompute_post_types(state: &AppState, editor: &mut PostEditor) {
    input::user_input_loop(state, editor, |state: &AppState, editor: &mut PostEditor| {
        let post_ids = user_query(state, editor)?;

        let _timer = Timer::new("recompute_post_types");
        let progress = ProgressReporter::new(Level::INFO, "Post types computed", PRINT_INTERVAL);
        post_ids
            .into_par_iter()
            .try_for_each(|post_id| recompute_post_type_in_parallel(state, post_id, &progress))
    });
}

pub fn recompute_flash_dimensions(state: &AppState, editor: &mut PostEditor) {
    input::user_input_loop(state, editor, |state: &AppState, editor: &mut PostEditor| {
        let post_ids = user_query(state, editor)?;

        let _timer = Timer::new("recompute_flash_dimensions");
        let progress = ProgressReporter::new(Level::INFO, "Flash dimensions computed", PRINT_INTERVAL);
        post_ids
            .into_par_iter()
            .try_for_each(|post_id| recompute_flash_dimensions_in_parallel(state, post_id, &progress))
    });
}

pub fn regenerate_thumbnails(state: &AppState, editor: &mut PostEditor) {
    input::user_input_loop(state, editor, |state: &AppState, editor: &mut PostEditor| {
        let post_ids = user_query(state, editor)?;

        let _timer = Timer::new("regenerate_thumbnails");
        let progress = ProgressReporter::new(Level::INFO, "Thumbnails regenerated", PRINT_INTERVAL);
        post_ids
            .into_par_iter()
            .try_for_each(|post_id| regenerate_thumbnail_in_parallel(state, post_id, &progress))
    });
}

pub fn apply_implications(state: &AppState, editor: &mut PostEditor) {
    let ctx = Context::new(state.clone(), admin::client());

    input::user_input_loop(state, editor, |state: &AppState, editor: &mut PostEditor| {
        let post_ids = user_query(state, editor)?;

        let _timer = Timer::new("apply_implications");
        let progress = ProgressReporter::new(Level::INFO, "Posts processed", PRINT_INTERVAL);
        post_ids
            .into_par_iter()
            .try_for_each(|post_id| apply_implications_in_parallel(&ctx, post_id, &progress))
    });
}

/// Checks content integrity for post with id `post_id`. Designed to operate in a parallel iterator.
fn check_integrity_in_parallel(
    state: &AppState,
    post_id: i64,
    progress: &ProgressReporter,
    failures: &ProgressReporter,
) -> AdminResult<()> {
    admin::is_cancelled()?;

    let mut conn = state.connection_pool.get_blocking()?;
    let (mime_type, checksum): (_, Checksum) = match post::table
        .find(post_id)
        .select((post::mime_type, post::checksum))
        .first(&mut conn)
        .optional()
    {
        Ok(Some(metadata)) => metadata,
        Ok(None) => return Ok(()), // Post must have been deleted after starting task, skip
        Err(err) => {
            error!("Cannot retrieve metadata for post {post_id}. Reason: {err}");
            return Ok(());
        }
    };

    let content_path = PostHash::new(state, post_id, checksum, None).content_path(mime_type);
    let file_checksum = match hash::compute_checksums(&content_path) {
        Ok((checksum, _)) => checksum,
        Err(err) => {
            error!("Unable to read file for post {post_id}. Reason: {err}");
            return Ok(());
        }
    };

    if checksum != file_checksum {
        warn!("Post {post_id} failed integrity check. The file may have been corrupted or silently modified.");
        failures.increment();
    }
    progress.increment();
    Ok(())
}

/// Recomputes index for post with id `post_id`. Designed to operate in a parallel iterator.
fn recompute_index_in_parallel(state: &AppState, post_id: i64, progress: &ProgressReporter) -> AdminResult<()> {
    admin::is_cancelled()?;

    let mut conn = state.connection_pool.get_blocking()?;
    let signature: CompressedSignature = post_signature::table
        .find(post_id)
        .select(post_signature::signature)
        .for_no_key_update()
        .first(&mut conn)
        .unwrap();

    let indexes = signature::generate_indexes(&signature);
    match diesel::update(post_signature::table.find(post_id))
        .set(post_signature::words.eq(indexes.as_slice()))
        .execute(&mut conn)
    {
        Ok(_) => progress.increment(),
        Err(err) => error!("Index update failed for post {post_id}. Reason: {err}"),
    }
    Ok(())
}

/// Recomputes checksum for post with id `post_id`. Designed to operate in a parallel iterator.
fn recompute_checksum_in_parallel(
    state: &AppState,
    post_id: i64,
    progress: &ProgressReporter,
    duplicate_count: &ProgressReporter,
) -> AdminResult<()> {
    admin::is_cancelled()?;

    let mut conn = state.connection_pool.get_blocking()?;
    let (mime_type, old_checksum) = match post::table
        .find(post_id)
        .select((post::mime_type, post::checksum))
        .first(&mut conn)
        .optional()
    {
        Ok(Some(metadata)) => metadata,
        Ok(None) => return Ok(()), // Post must have been deleted after starting task, skip
        Err(err) => {
            error!("Cannot retrieve metadata for post {post_id}. Reason: {err}");
            return Ok(());
        }
    };

    let old_hash = PostHash::new(state, post_id, old_checksum, None);
    let old_path = old_hash.content_path(mime_type);
    let (checksum, md5_checksum) = match hash::compute_checksums(&old_path) {
        Ok(checksums) => checksums,
        Err(err) => {
            error!("Unable to compute checksum for post {post_id}. Reason: {err}");
            return Ok(());
        }
    };

    let duplicate: Option<i64> = match post::table
        .select(post::id)
        .filter(post::checksum.eq(&checksum))
        .filter(post::id.ne(post_id))
        .first(&mut conn)
        .optional()
    {
        Ok(dup) => dup,
        Err(err) => {
            error!("Duplicate check failed for post {post_id}. Reason: {err}");
            return Ok(());
        }
    };
    if let Some(dup_id) = duplicate {
        warn!("Potential duplicate post {dup_id} for post {post_id}");
        duplicate_count.increment();
        return Ok(());
    }

    let new_hash = PostHash::new(state, post_id, checksum, None);
    let new_path = new_hash.content_path(mime_type);
    if new_path != old_path
        && let Err(err) = filesystem::link_or_copy_file(&old_path, &new_path)
    {
        error!("Unable to rename content of post {post_id}. Reason: {err}");
        return Ok(());
    }

    if let Err(err) = diesel::update(post::table.find(post_id))
        .set((
            post::checksum.eq(checksum),
            post::checksum_md5.eq(md5_checksum),
            post::last_edit_time.eq(DateTime::now()),
        ))
        .execute(&mut conn)
    {
        error!("Checksum update failed for post {post_id}. Reason: {err}");
        return Ok(());
    }

    if new_path != old_path {
        if let Err(err) = filesystem::remove_if_exists(&old_path) {
            warn!("Unable to remove old content file of post {post_id}. Reason: {err}");
        }
        if let Err(err) =
            filesystem::move_file(&old_hash.generated_thumbnail_path(), &new_hash.generated_thumbnail_path())
        {
            warn!("Unable to rename generated thumbnail of post {post_id}. Reason: {err}");
        }
    }
    progress.increment();
    Ok(())
}

/// Recomputes signature for post with id `post_id`. Designed to operate in a parallel iterator.
fn recompute_signature_in_parallel(state: &AppState, post_id: i64, progress: &ProgressReporter) -> AdminResult<()> {
    admin::is_cancelled()?;

    let mut conn = state.connection_pool.get_blocking()?;
    let (mime_type, checksum) = match post::table
        .find(post_id)
        .select((post::mime_type, post::checksum))
        .first(&mut conn)
        .optional()
    {
        Ok(Some(metadata)) => metadata,
        Ok(None) => return Ok(()), // Post must have been deleted after starting task, skip
        Err(err) => {
            error!("Cannot retrieve metadata for post {post_id}. Reason: {err}");
            return Ok(());
        }
    };

    let content_path = PostHash::new(state, post_id, checksum, None).content_path(mime_type);
    let image = match decode::representative_image(&state.config, &content_path, mime_type) {
        Ok(image) => image,
        Err(err) => {
            error!("Unable to get representative image for post {post_id}. Reason: {err}");
            return Ok(());
        }
    };

    let image_signature = signature::compute(&image);
    let signature_indexes = signature::generate_indexes(&image_signature);
    let transaction_result = conn.transaction(|conn| {
        // Post may have been deleted, so make sure it still exists first
        let post_exists: bool = diesel::select(exists(post::table.find(post_id))).first(conn)?;
        if !post_exists {
            return Ok(0);
        }

        let signature_exists: bool = diesel::select(exists(post_signature::table.find(post_id))).first(conn)?;
        if signature_exists {
            diesel::update(post_signature::table.find(post_id))
                .set((
                    post_signature::signature.eq(image_signature.as_slice()),
                    post_signature::words.eq(signature_indexes.as_slice()),
                ))
                .execute(conn)
        } else {
            NewPostSignature {
                post_id,
                signature: image_signature.into(),
                words: signature_indexes.into(),
            }
            .insert_into(post_signature::table)
            .execute(conn)
        }
    });

    match transaction_result {
        Ok(_) => progress.increment(),
        Err(err) => error!("Unable to update post signature for post {post_id}. Reason: {err}"),
    }
    Ok(())
}

/// Recomputes post type for post with id `post_id`. Designed to operate in a parallel iterator.
fn recompute_post_type_in_parallel(state: &AppState, post_id: i64, progress: &ProgressReporter) -> AdminResult<()> {
    admin::is_cancelled()?;

    let mut conn = state.connection_pool.get_blocking()?;
    let (mime_type, checksum) = match post::table
        .find(post_id)
        .select((post::mime_type, post::checksum))
        .first(&mut conn)
        .optional()
    {
        Ok(Some(metadata)) => metadata,
        Ok(None) => return Ok(()), // Post must have been deleted after starting task, skip
        Err(err) => {
            error!("Cannot retrieve metadata for post {post_id}. Reason: {err}");
            return Ok(());
        }
    };

    let post_hash = PostHash::new(state, post_id, checksum, None);
    let content_path = post_hash.content_path(mime_type);
    let post_type = match decode::detect_post_type(&state.config, &content_path, mime_type) {
        Ok(type_) => type_,
        Err(err) => {
            error!("Cannot detect post type for post {post_id}. Reason: {err}");
            return Ok(());
        }
    };

    match diesel::update(post::table.find(post_id))
        .set(post::type_.eq(post_type))
        .execute(&mut conn)
    {
        Ok(_) => progress.increment(),
        Err(err) => error!("Type update failed for post {post_id}. Reason: {err}"),
    }
    Ok(())
}

fn recompute_flash_dimensions_in_parallel(
    state: &AppState,
    post_id: i64,
    progress: &ProgressReporter,
) -> AdminResult<()> {
    admin::is_cancelled()?;

    let mut conn = state.connection_pool.get_blocking()?;
    let checksum = match post::table
        .find(post_id)
        .filter(post::mime_type.eq(MimeType::Swf))
        .select(post::checksum)
        .first(&mut conn)
        .optional()
    {
        Ok(Some(metadata)) => metadata,
        Ok(None) => return Ok(()), // Not a Flash post, or deleted after starting task
        Err(err) => {
            error!("Cannot retrieve metadata for post {post_id}. Reason: {err}");
            return Ok(());
        }
    };

    let content_path = PostHash::new(state, post_id, checksum, None).content_path(MimeType::Swf);
    let stage_size = match decode::swf_stage_size(&content_path) {
        Ok(size) => size.and_then(|(width, height)| i32::try_from(width).ok().zip(i32::try_from(height).ok())),
        Err(err) => {
            error!("Cannot read stage size of post {post_id}. Reason: {err}");
            return Ok(());
        }
    };
    let Some((width, height)) = stage_size else {
        warn!("Post {post_id} does not have a valid stage size, skipping");
        return Ok(());
    };

    match diesel::update(post::table.find(post_id))
        .set((post::width.eq(width), post::height.eq(height)))
        .execute(&mut conn)
    {
        Ok(_) => progress.increment(),
        Err(err) => error!("Dimension update failed for post {post_id}. Reason: {err}"),
    }
    Ok(())
}

/// Regenerates thumbnail for post with id `post_id`. Designed to operate in a parallel iterator.
fn regenerate_thumbnail_in_parallel(state: &AppState, post_id: i64, progress: &ProgressReporter) -> AdminResult<()> {
    admin::is_cancelled()?;

    let mut conn = state.connection_pool.get_blocking()?;
    let (mime_type, checksum) = match post::table
        .find(post_id)
        .select((post::mime_type, post::checksum))
        .first(&mut conn)
        .optional()
    {
        Ok(Some(metadata)) => metadata,
        Ok(None) => return Ok(()), // Post must have been deleted after starting task, skip
        Err(err) => {
            error!("Cannot retrieve metadata for post {post_id}. Reason: {err}");
            return Ok(());
        }
    };

    let post_hash = PostHash::new(state, post_id, checksum, None);
    let content_path = post_hash.content_path(mime_type);
    let thumbnail = match decode::representative_image(&state.config, &content_path, mime_type) {
        Ok(image) => thumbnail::create(&state.config, image, ThumbnailType::Post),
        Err(err) => {
            error!("Cannot decode content for post {post_id}. Reason: {err}");
            return Ok(());
        }
    };
    let thumbnail_size = match filesystem::save_generated_thumbnail(&post_hash, thumbnail) {
        Ok(size) => size,
        Err(err) => {
            error!("Cannot save thumbnail for post {post_id}. Reason: {err}");
            return Ok(());
        }
    };
    if let Err(err) = diesel::update(post::table.find(post_id))
        .set(post::generated_thumbnail_size.eq(thumbnail_size))
        .execute(&mut conn)
    {
        error!("Cannot update generated thumbnail size for post {post_id}. Reason: {err}");
    } else {
        progress.increment();
    }
    Ok(())
}

/// Applies tags to posts implied by their existing tags. Designed to operate in a parallel iterator.
fn apply_implications_in_parallel(ctx: &Context, post_id: i64, progress: &ProgressReporter) -> AdminResult<()> {
    admin::is_cancelled()?;

    let mut conn = ctx.connection_pool.get_blocking()?;
    let result = conn.transaction(|conn| -> ApiResult<()> {
        let Some(old_post): Option<Post> = post::table.find(post_id).first(conn).optional()? else {
            return Ok(()); // Post must have been deleted after starting task, skip
        };

        let current_tag_ids: Vec<i64> = post_tag::table
            .select(post_tag::tag_id)
            .filter(post_tag::post_id.eq(post_id))
            .load(conn)?;
        let current_tag_ids: HashSet<i64> = current_tag_ids.into_iter().collect();
        let old_snapshot_data = SnapshotData::retrieve(conn, old_post)?;

        let (tag_ids, tag_names) =
            update::tag::get_or_create_tags(conn, ctx, &old_snapshot_data.tags, FetchMode::Deep)?;
        let mut missing_tags: Vec<_> = tag_ids
            .into_iter()
            .filter(|tag_id| !current_tag_ids.contains(tag_id))
            .map(|tag_id| PostTag { post_id, tag_id })
            .collect();
        if missing_tags.is_empty() {
            return Ok(());
        }

        // Statistics triggers hold locks on tag rows in insertion order,
        // so we use a consistent order to prevent deadlocks
        missing_tags.sort_unstable_by_key(|post_tag| post_tag.tag_id);
        missing_tags
            .insert_into(post_tag::table)
            .on_conflict_do_nothing()
            .execute(conn)?;
        diesel::update(post::table.find(post_id))
            .set(post::last_edit_time.eq(DateTime::now()))
            .execute(conn)?;

        let new_snapshot_data = SnapshotData {
            safety: old_snapshot_data.safety,
            tags: tag_names,
            checksum: old_snapshot_data.checksum,
            flags: old_snapshot_data.flags,
            source: old_snapshot_data.source.clone(),
            description: old_snapshot_data.description.clone(),
            relations: old_snapshot_data.relations.clone(),
            notes: old_snapshot_data.notes.clone(),
            featured: old_snapshot_data.featured,
        };
        snapshot::post::modification_snapshot(conn, ctx.client, post_id, old_snapshot_data, new_snapshot_data)
    });

    if let Err(err) = result {
        error!("Cannot update tags for post {post_id}. Reason: {err}");
    } else {
        progress.increment();
    }
    Ok(())
}

fn user_query(state: &AppState, editor: &mut PostEditor) -> AdminResult<Vec<i64>> {
    loop {
        let ctx = Context::new(state.clone(), admin::client());
        let user_input =
            input::read("Select posts (leave blank to select all, enter \"done\" when finished): ", editor)?;
        match QueryBuilder::new_with_anonymous_token(&ctx, &user_input, Token::Id) {
            Err(err) => error!("Could not parse query. Reason: {err}"),
            Ok(mut builder) => {
                let mut conn = state.connection_pool.get_blocking()?;
                let post_ids = conn.transaction(|conn| builder.load(conn))?;
                info!("Found {} posts", post_ids.len());
                return Ok(post_ids);
            }
        }
    }
}
