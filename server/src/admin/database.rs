use crate::admin::{AdminResult, PRINT_INTERVAL, ProgressReporter};
use crate::app::AppState;
use crate::content::hash::{Checksum, PostHash};
use crate::filesystem::Directory;
use crate::model::enums::MimeType;
use crate::schema::{
    comment, comment_score, comment_statistics, database_statistics, pool, pool_category, pool_category_statistics,
    pool_post, pool_statistics, post, post_favorite, post_feature, post_note, post_relation, post_score,
    post_statistics, post_tag, tag, tag_category, tag_category_statistics, tag_implication, tag_statistics,
    tag_suggestion, user, user_statistics,
};
use crate::time::{DateTime, Timer};
use crate::{admin, filesystem};
use diesel::dsl::{count, max, sum};
use diesel::{ExpressionMethods, NullableExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl};
use std::ffi::OsStr;
use tracing::{Level, debug, error, trace};
use walkdir::WalkDir;

/// Renames post files and thumbnails.
/// Useful when the content hash changes.
pub fn reset_filenames(state: &AppState) {
    if let Err(err) = reset_filenames_impl(state) {
        error!("{err}");
    }
}

pub fn reset_filenames_impl(state: &AppState) -> AdminResult<()> {
    let _timer = Timer::new("reset_filenames");
    let mut conn = state.connection_pool.get_blocking()?;

    if state.config.path(Directory::GeneratedThumbnails).try_exists()? {
        let progress = ProgressReporter::new(Level::INFO, "Generated thumbnails renamed", PRINT_INTERVAL);
        for entry in WalkDir::new(state.config.path(Directory::GeneratedThumbnails)) {
            admin::is_cancelled()?;

            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                continue;
            }

            let Some(post_id) = admin::get_post_id(path) else {
                error!("Could not find post_id of {}", path.display());
                continue;
            };

            let Some(checksum): Option<Checksum> = post::table
                .find(post_id)
                .select(post::checksum)
                .first(&mut conn)
                .optional()?
            else {
                trace!("Orphaned generated thumbnail: {}", path.display());
                continue; // Post was deleted, so its thumbnail doesn't need a valid name
            };

            let new_path = PostHash::new(state, post_id, checksum, None).generated_thumbnail_path();
            if path != new_path {
                if let Err(err) = filesystem::move_file(path, &new_path) {
                    error!("Could not move {} to {}. Reason: {err}", path.display(), new_path.display());
                }
                progress.increment();
            }
        }
    }
    if state.config.path(Directory::CustomThumbnails).try_exists()? {
        let progress = ProgressReporter::new(Level::INFO, "Custom thumbnails renamed", PRINT_INTERVAL);
        for entry in WalkDir::new(state.config.path(Directory::CustomThumbnails)) {
            admin::is_cancelled()?;

            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                continue;
            }

            let Some(post_id) = admin::get_post_id(path) else {
                error!("Could not find post_id of {}", path.display());
                continue;
            };

            let Some(checksum): Option<Checksum> = post::table
                .find(post_id)
                .select(post::checksum)
                .first(&mut conn)
                .optional()?
            else {
                trace!("Orphaned custom thumbnail: {}", path.display());
                continue; // Post was deleted, so its thumbnail doesn't need a valid name
            };

            let new_path = PostHash::new(state, post_id, checksum, None).custom_thumbnail_path();
            if path != new_path {
                if let Err(err) = filesystem::move_file(path, &new_path) {
                    error!("Could not move {} to {}. Reason: {err}", path.display(), new_path.display());
                }
                progress.increment();
            }
        }
    }

    let posts_directory = state.config.path(Directory::Posts);
    if posts_directory.try_exists()? {
        let progress = ProgressReporter::new(Level::INFO, "Posts renamed", PRINT_INTERVAL);
        for entry in WalkDir::new(&posts_directory) {
            admin::is_cancelled()?;

            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                continue;
            }

            let Some(post_id) = admin::get_post_id(path) else {
                error!("Could not find post_id of {}", path.display());
                continue;
            };

            let Some((checksum, mime_type)): Option<(Checksum, MimeType)> = post::table
                .find(post_id)
                .select((post::checksum, post::mime_type))
                .first(&mut conn)
                .optional()?
            else {
                let relative_path = path.strip_prefix(&posts_directory).map_err(|err| err.to_string())?;
                let new_path = state.config.path(Directory::DeletedPosts).join(relative_path);
                if let Err(err) = filesystem::move_file(path, &new_path) {
                    error!("Could not move {} to {}. Reason: {err}", path.display(), new_path.display());
                } else {
                    debug!("Orphaned post content moved to {}", new_path.display());
                }
                progress.increment();
                continue;
            };

            let new_path = PostHash::new(state, post_id, checksum, None).content_path(mime_type);
            if path != new_path {
                if let Err(err) = filesystem::move_file(path, &new_path) {
                    error!("Could not move {} to {}. Reason: {err}", path.display(), new_path.display());
                }
                progress.increment();
            }
        }
    }
    Ok(())
}

/// Updates database values for thumbnail size.
pub fn reset_thumbnail_sizes(state: &AppState) {
    if let Err(err) = reset_thumbnail_sizes_impl(state) {
        error!("{err}");
    }
}

pub fn reset_thumbnail_sizes_impl(state: &AppState) -> AdminResult<()> {
    let _timer = Timer::new("reset_thumbnail_sizes");
    let mut conn = state.connection_pool.get_blocking()?;
    if state.config.path(Directory::Avatars).try_exists()? {
        let progress = ProgressReporter::new(Level::INFO, "Avatar sizes cached", PRINT_INTERVAL);
        for entry in WalkDir::new(state.config.path(Directory::Avatars)) {
            admin::is_cancelled()?;

            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                continue;
            }

            let Some(username) = path.file_name().map(OsStr::to_string_lossy) else {
                error!("Unable to convert file name of {} to string", path.display());
                continue;
            };

            let file_size = filesystem::file_size(path)?;
            diesel::update(user::table)
                .set(user::custom_avatar_size.eq(file_size))
                .filter(user::name.eq(username))
                .execute(&mut conn)?;
            progress.increment();
        }
    }
    if state.config.path(Directory::CustomThumbnails).try_exists()? {
        let progress = ProgressReporter::new(Level::INFO, "Custom thumbnails sizes cached", PRINT_INTERVAL);
        for entry in WalkDir::new(state.config.path(Directory::CustomThumbnails)) {
            admin::is_cancelled()?;

            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                continue;
            }

            let Some(post_id) = admin::get_post_id(path) else {
                error!("Could not find post_id of {}", path.display());
                continue;
            };

            let file_size = filesystem::file_size(path)?;
            diesel::update(post::table)
                .set(post::custom_thumbnail_size.eq(file_size))
                .filter(post::id.eq(post_id))
                .execute(&mut conn)?;
            progress.increment();
        }
    }
    if state.config.path(Directory::GeneratedThumbnails).try_exists()? {
        let progress = ProgressReporter::new(Level::INFO, "Generated thumbnail sizes cached", PRINT_INTERVAL);
        for entry in WalkDir::new(state.config.path(Directory::GeneratedThumbnails)) {
            admin::is_cancelled()?;

            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                continue;
            }

            let Some(post_id) = admin::get_post_id(path) else {
                error!("Could not find post_id of {}", path.display());
                continue;
            };

            let file_size = filesystem::file_size(path)?;
            diesel::update(post::table)
                .set(post::generated_thumbnail_size.eq(file_size))
                .filter(post::id.eq(post_id))
                .execute(&mut conn)?;
            progress.increment();
        }
    }
    Ok(())
}

/// Recomputes database table statistics. Useful for when new statistics are added
/// or a bug is found in statistics updaters.
///
/// Because it computes statistics one row at a time, this function is fairly slow.
/// A much faster version of this is done in `scripts/convert_szuru_database.sql`,
/// but it would be very tricky to implement in Diesel.
pub fn reset_relation_stats(state: &AppState) -> AdminResult<()> {
    let mut conn = state.connection_pool.get_blocking()?;

    let comment_count: i64 = comment::table.count().first(&mut conn)?;
    let pool_count: i64 = pool::table.count().first(&mut conn)?;
    let post_count: i64 = post::table.count().first(&mut conn)?;
    let tag_count: i64 = tag::table.count().first(&mut conn)?;
    let user_count: i64 = user::table.count().first(&mut conn)?;
    diesel::update(database_statistics::table)
        .set((
            database_statistics::comment_count.eq(comment_count),
            database_statistics::pool_count.eq(pool_count),
            database_statistics::post_count.eq(post_count),
            database_statistics::tag_count.eq(tag_count),
            database_statistics::user_count.eq(user_count),
        ))
        .execute(&mut conn)?;

    let comment_stats: Vec<(i64, Option<i64>)> = comment::table
        .left_join(comment_score::table)
        .group_by(comment::id)
        .select((comment::id, sum(comment_score::score).nullable()))
        .load(&mut conn)?;
    let progress = ProgressReporter::new(Level::INFO, "Comment statistics calculated", PRINT_INTERVAL);
    for (comment_id, score) in comment_stats {
        admin::is_cancelled()?;
        diesel::update(comment_statistics::table.find(comment_id))
            .set(comment_statistics::score.eq(score.unwrap_or(0)))
            .execute(&mut conn)?;
        progress.increment();
    }

    let pool_category_stats: Vec<(i64, Option<i64>)> = pool_category::table
        .left_join(pool::table)
        .group_by(pool_category::id)
        .select((pool_category::id, count(pool::id).nullable()))
        .load(&mut conn)?;
    let progress = ProgressReporter::new(Level::INFO, "Pool category statistics calculated", PRINT_INTERVAL);
    for (category_id, usage_count) in pool_category_stats {
        admin::is_cancelled()?;
        diesel::update(pool_category_statistics::table.find(category_id))
            .set(pool_category_statistics::usage_count.eq(usage_count.unwrap_or(0)))
            .execute(&mut conn)?;
        progress.increment();
    }

    let pool_stats: Vec<(i64, Option<i64>)> = pool::table
        .left_join(pool_post::table)
        .group_by(pool::id)
        .select((pool::id, count(pool_post::post_id).nullable()))
        .load(&mut conn)?;
    let progress = ProgressReporter::new(Level::INFO, "Pool statistics calculated", PRINT_INTERVAL);
    for (pool_id, post_count) in pool_stats {
        admin::is_cancelled()?;
        diesel::update(pool_statistics::table.find(pool_id))
            .set(pool_statistics::post_count.eq(post_count.unwrap_or(0)))
            .execute(&mut conn)?;
        progress.increment();
    }

    let tag_category_stats: Vec<(i64, Option<i64>)> = tag_category::table
        .left_join(tag::table)
        .group_by(tag_category::id)
        .select((tag_category::id, count(tag::id).nullable()))
        .load(&mut conn)?;
    let progress = ProgressReporter::new(Level::INFO, "Tag category statistics calculated", PRINT_INTERVAL);
    for (category_id, usage_count) in tag_category_stats {
        admin::is_cancelled()?;
        diesel::update(tag_category_statistics::table.find(category_id))
            .set(tag_category_statistics::usage_count.eq(usage_count.unwrap_or(0)))
            .execute(&mut conn)?;
        progress.increment();
    }

    let tag_ids: Vec<i64> = tag::table.select(tag::id).load(&mut conn)?;
    let progress = ProgressReporter::new(Level::INFO, "Tag statistics calculated", PRINT_INTERVAL);
    for tag_id in tag_ids {
        admin::is_cancelled()?;
        let usage_count: i64 = post_tag::table
            .filter(post_tag::tag_id.eq(tag_id))
            .count()
            .first(&mut conn)?;
        let implication_count: i64 = tag_implication::table
            .filter(tag_implication::child_id.eq(tag_id))
            .count()
            .first(&mut conn)?;
        let suggestion_count: i64 = tag_suggestion::table
            .filter(tag_suggestion::child_id.eq(tag_id))
            .count()
            .first(&mut conn)?;
        diesel::update(tag_statistics::table.find(tag_id))
            .set((
                tag_statistics::usage_count.eq(usage_count),
                tag_statistics::implication_count.eq(implication_count),
                tag_statistics::suggestion_count.eq(suggestion_count),
            ))
            .execute(&mut conn)?;
        progress.increment();
    }

    let user_ids: Vec<i64> = user::table.select(user::id).load(&mut conn)?;
    let progress = ProgressReporter::new(Level::INFO, "User statistics calculated", PRINT_INTERVAL);
    for user_id in user_ids {
        admin::is_cancelled()?;
        let comment_count: i64 = comment::table
            .filter(comment::user_id.eq(user_id))
            .count()
            .first(&mut conn)?;
        let favorite_count: i64 = post_favorite::table
            .filter(post_favorite::user_id.eq(user_id))
            .count()
            .first(&mut conn)?;
        let upload_count: i64 = post::table.filter(post::user_id.eq(user_id)).count().first(&mut conn)?;
        diesel::update(user_statistics::table.find(user_id))
            .set((
                user_statistics::comment_count.eq(comment_count),
                user_statistics::favorite_count.eq(favorite_count),
                user_statistics::upload_count.eq(upload_count),
            ))
            .execute(&mut conn)?;
        progress.increment();
    }

    let post_ids: Vec<i64> = post::table.select(post::id).load(&mut conn)?;
    let progress = ProgressReporter::new(Level::INFO, "Post statistics calculated", PRINT_INTERVAL);
    for post_id in post_ids {
        admin::is_cancelled()?;
        let tag_count: i64 = post_tag::table
            .filter(post_tag::post_id.eq(post_id))
            .count()
            .first(&mut conn)?;
        let pool_count: i64 = pool_post::table
            .filter(pool_post::post_id.eq(post_id))
            .count()
            .first(&mut conn)?;
        let note_count: i64 = post_note::table
            .filter(post_note::post_id.eq(post_id))
            .count()
            .first(&mut conn)?;
        let comment_count: i64 = comment::table
            .filter(comment::post_id.eq(post_id))
            .count()
            .first(&mut conn)?;
        let relation_count: i64 = post_relation::table
            .filter(post_relation::child_id.eq(post_id))
            .count()
            .first(&mut conn)?;
        let score: Option<i64> = post_score::table
            .select(sum(post_score::score))
            .filter(post_score::post_id.eq(post_id))
            .first(&mut conn)?;
        let favorite_count: i64 = post_favorite::table
            .filter(post_favorite::post_id.eq(post_id))
            .count()
            .first(&mut conn)?;
        let feature_count: i64 = post_feature::table
            .filter(post_feature::post_id.eq(post_id))
            .count()
            .first(&mut conn)?;
        let last_comment_time: Option<DateTime> = comment::table
            .select(max(comment::creation_time))
            .filter(comment::post_id.eq(post_id))
            .first(&mut conn)?;
        let last_favorite_time: Option<DateTime> = post_favorite::table
            .select(max(post_favorite::time))
            .filter(post_favorite::post_id.eq(post_id))
            .first(&mut conn)?;
        let last_feature_time: Option<DateTime> = post_feature::table
            .select(max(post_feature::time))
            .filter(post_feature::post_id.eq(post_id))
            .first(&mut conn)?;
        diesel::update(post_statistics::table.find(post_id))
            .set((
                post_statistics::tag_count.eq(tag_count),
                post_statistics::pool_count.eq(pool_count),
                post_statistics::note_count.eq(note_count),
                post_statistics::comment_count.eq(comment_count),
                post_statistics::relation_count.eq(relation_count),
                post_statistics::score.eq(score.unwrap_or(0)),
                post_statistics::favorite_count.eq(favorite_count),
                post_statistics::feature_count.eq(feature_count),
                post_statistics::last_comment_time.eq(last_comment_time),
                post_statistics::last_favorite_time.eq(last_favorite_time),
                post_statistics::last_feature_time.eq(last_feature_time),
            ))
            .execute(&mut conn)?;
        progress.increment();
    }
    Ok(())
}

/// Recalculates cached file sizes, row counts, and table statistics.
/// Useful for when the statistics become inconsistent with database
/// or when migrating from an older version without statistics.
pub fn reset_statistics(state: &AppState) {
    if let Err(err) = reset_statistics_impl(state) {
        error!("{err}");
    }
}

pub fn reset_statistics_impl(state: &AppState) -> AdminResult<()> {
    let _timer = Timer::new("reset_statistics");

    // Disk usage will automatically be incremented via triggers as we calculate
    // content, thumbnail, and avatar sizes
    let mut conn = state.connection_pool.get_blocking()?;
    diesel::update(database_statistics::table)
        .set(database_statistics::disk_usage.eq(0))
        .execute(&mut conn)?;

    if state.config.path(Directory::Posts).try_exists()? {
        let progress = ProgressReporter::new(Level::INFO, "Posts content sizes cached", PRINT_INTERVAL);
        for entry in WalkDir::new(state.config.path(Directory::Posts)) {
            admin::is_cancelled()?;

            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                continue;
            }

            let Some(post_id) = admin::get_post_id(path) else {
                error!("Could not find post_id of {}", path.display());
                continue;
            };

            let file_size = filesystem::file_size(path)?;
            diesel::update(post::table)
                .set(post::file_size.eq(file_size))
                .filter(post::id.eq(post_id))
                .execute(&mut conn)?;
            progress.increment();
        }
    }
    reset_thumbnail_sizes_impl(state)?;
    reset_relation_stats(state)
}
