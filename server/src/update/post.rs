use crate::api::context::Context;
use crate::api::error::{self, ApiResult};
use crate::content::hash::PostHash;
use crate::filesystem;
use crate::model::comment::OrphanedComment;
use crate::model::enums::{ResourceProperty, ResourceType};
use crate::model::pool::PoolPost;
use crate::model::post::{
    CompressedSignature, OrphanedPostFeature, Post, PostFavorite, PostRelation, PostScore, PostTag, SignatureIndexes,
};
use crate::resource::post::Note;
use crate::schema::{
    comment, pool_post, post, post_favorite, post_feature, post_note, post_relation, post_score, post_signature,
    post_tag,
};
use crate::time::DateTime;
use crate::update;
use diesel::dsl::{exists, max};
use diesel::{ExpressionMethods, Insertable, PgConnection, QueryDsl, QueryResult, RunQueryDsl};
use std::collections::{HashMap, HashSet};

/// Updates `last_edit_time` of post associated with `post_id`.
pub fn last_edit_time(conn: &mut PgConnection, post_id: i64) -> ApiResult<()> {
    diesel::update(post::table.find(post_id))
        .set(post::last_edit_time.eq(DateTime::now()))
        .execute(conn)?;
    Ok(())
}

/// Replaces the current set of relations with `relations` for post associated with `post_id`.
pub fn set_relations(
    conn: &mut PgConnection,
    ctx: &Context,
    post_id: i64,
    new_related_posts: &mut Vec<i64>,
) -> ApiResult<()> {
    // Add relations client doesn't know about
    if let Some(hidden_posts) = ctx.preferences().hidden_posts(post_relation::child_id) {
        let hidden_relations: Vec<i64> = post_relation::table
            .select(post_relation::child_id)
            .filter(post_relation::parent_id.eq(post_id))
            .filter(exists(hidden_posts))
            .load(conn)?;
        new_related_posts.extend(hidden_relations);
    }

    // Delete old relations and return old related posts ids.
    // Post relations are bi-directional, so it doesn't matter whether we return parent_id or child_id.
    let old_related_posts: HashSet<_> = diesel::delete(post_relation::table)
        .filter(post_relation::parent_id.eq(post_id))
        .or_filter(post_relation::child_id.eq(post_id))
        .returning(post_relation::child_id)
        .get_results(conn)?
        .into_iter()
        .collect();

    add_relations(conn, post_id, new_related_posts)?;

    // Update last edit time for any posts involved in removed or added relations.
    let new_related_posts: HashSet<_> = new_related_posts.iter().copied().collect();
    let updated_posts: Vec<_> = old_related_posts
        .symmetric_difference(&new_related_posts)
        .copied()
        .collect();
    diesel::update(post::table)
        .set(post::last_edit_time.eq(DateTime::now()))
        .filter(post::id.eq_any(updated_posts))
        .execute(conn)?;
    Ok(())
}

/// Inserts relations between `post_id` and `new_related_posts`, bidirectionally.
pub fn add_relations(conn: &mut PgConnection, post_id: i64, new_related_posts: &[i64]) -> ApiResult<()> {
    let new_relations: Vec<_> = new_related_posts
        .iter()
        .filter(|&&id| id != post_id)
        .flat_map(|&other_id| PostRelation::new_pair(post_id, other_id))
        .collect();
    let insert_result = new_relations.insert_into(post_relation::table).execute(conn);
    error::map_unique_or_foreign_key_violation(insert_result, ResourceProperty::PostRelation, ResourceType::Post)?;
    Ok(())
}

/// Replaces the current set of tags with `tags` for post associated with `post_id`.
pub fn set_tags(conn: &mut PgConnection, post_id: i64, tags: &[i64]) -> QueryResult<()> {
    diesel::delete(post_tag::table)
        .filter(post_tag::post_id.eq(post_id))
        .filter(post_tag::tag_id.ne_all(tags))
        .execute(conn)?;

    let post_tags: Vec<_> = tags.iter().map(|&tag_id| PostTag { post_id, tag_id }).collect();
    post_tags
        .insert_into(post_tag::table)
        .on_conflict_do_nothing()
        .execute(conn)?;
    Ok(())
}

pub fn set_pools(conn: &mut PgConnection, post_id: i64, pools: &[i64]) -> QueryResult<()> {
    let removed_from: Vec<i64> = diesel::delete(pool_post::table)
        .filter(pool_post::post_id.eq(post_id))
        .filter(pool_post::pool_id.ne_all(pools))
        .returning(pool_post::pool_id)
        .get_results(conn)?;

    let orders: HashMap<i64, Option<i64>> = pool_post::table
        .group_by(pool_post::pool_id)
        .select((pool_post::pool_id, max(pool_post::order) + 1))
        .filter(pool_post::pool_id.eq_any(pools))
        .load(conn)?
        .into_iter()
        .collect();

    let new_pool_posts: Vec<_> = pools
        .iter()
        .map(|&pool_id| PoolPost {
            post_id,
            pool_id,
            order: orders.get(&pool_id).copied().flatten().unwrap_or(0),
        })
        .collect();
    let added_to: Vec<i64> = new_pool_posts
        .insert_into(pool_post::table)
        .on_conflict_do_nothing()
        .returning(pool_post::pool_id)
        .get_results(conn)?;

    removed_from
        .into_iter()
        .chain(added_to)
        .try_for_each(|pool_id| update::pool::last_edit_time(conn, pool_id))
}

/// Replaces the current set of notes with `notes` for post associated with `post_id`.
pub fn set_notes(conn: &mut PgConnection, post_id: i64, notes: &[Note]) -> ApiResult<()> {
    notes.iter().try_for_each(Note::verify)?;
    let new_post_notes: Vec<_> = notes.iter().map(|note| note.to_new_post_note(post_id)).collect();

    diesel::delete(post_note::table)
        .filter(post_note::post_id.eq(post_id))
        .execute(conn)?;
    new_post_notes.insert_into(post_note::table).execute(conn)?;
    Ok(())
}

/// Merges `absorbed_post` to `merge_to_post`.
///
/// Merged post resources typically follow a delete-then-insert pattern even
/// if just updating the rows is more efficient. This is because we use triggers
/// to count post statistics like tag count, comment count, etc. and most of
/// these triggers only fire when inserting or deleting rows.
pub fn merge(
    conn: &mut PgConnection,
    ctx: &Context,
    absorbed_post: &Post,
    merge_to_post: &Post,
    replace_content: bool,
) -> ApiResult<()> {
    let absorbed_id = absorbed_post.id;
    let merge_to_id = merge_to_post.id;

    // Merge relations
    let involved_relations: Vec<PostRelation> = post_relation::table
        .filter(post_relation::parent_id.eq(absorbed_id))
        .or_filter(post_relation::child_id.eq(absorbed_id))
        .or_filter(post_relation::parent_id.eq(merge_to_id))
        .or_filter(post_relation::child_id.eq(merge_to_id))
        .load(conn)?;
    let merged_relations: HashSet<_> = involved_relations
        .iter()
        .copied()
        .map(|mut relation| {
            if relation.parent_id == absorbed_id {
                relation.parent_id = merge_to_id;
            } else if relation.child_id == absorbed_id {
                relation.child_id = merge_to_id;
            }
            relation
        })
        .filter(|relation| relation.parent_id != relation.child_id)
        .collect();
    diesel::delete(post_relation::table)
        .filter(post_relation::parent_id.eq(merge_to_id))
        .or_filter(post_relation::child_id.eq(merge_to_id))
        .execute(conn)?;
    let merged_relations: Vec<_> = merged_relations.into_iter().collect();
    merged_relations.insert_into(post_relation::table).execute(conn)?;

    // Merge tags
    let merge_to_tags = post_tag::table
        .select(post_tag::tag_id)
        .filter(post_tag::post_id.eq(merge_to_id))
        .into_boxed();
    let new_tags: Vec<_> = post_tag::table
        .select(post_tag::tag_id)
        .filter(post_tag::post_id.eq(absorbed_id))
        .filter(post_tag::tag_id.ne_all(merge_to_tags))
        .load(conn)?
        .into_iter()
        .map(|tag_id| PostTag {
            post_id: merge_to_id,
            tag_id,
        })
        .collect();
    new_tags.insert_into(post_tag::table).execute(conn)?;

    // Merge pools
    let merge_to_pools = pool_post::table
        .select(pool_post::pool_id)
        .filter(pool_post::post_id.eq(merge_to_id))
        .into_boxed();
    let new_pools: Vec<_> = pool_post::table
        .select((pool_post::pool_id, pool_post::order))
        .filter(pool_post::post_id.eq(absorbed_id))
        .filter(pool_post::pool_id.ne_all(merge_to_pools))
        .load(conn)?
        .into_iter()
        .map(|(pool_id, order)| PoolPost {
            pool_id,
            post_id: merge_to_id,
            order,
        })
        .collect();
    new_pools.insert_into(pool_post::table).execute(conn)?;

    // Merge scores
    let merge_to_scores = post_score::table
        .select(post_score::user_id)
        .filter(post_score::post_id.eq(merge_to_id))
        .into_boxed();
    let new_scores: Vec<_> = post_score::table
        .select((post_score::user_id, post_score::score, post_score::time))
        .filter(post_score::post_id.eq(absorbed_id))
        .filter(post_score::user_id.ne_all(merge_to_scores))
        .load(conn)?
        .into_iter()
        .map(|(user_id, score, time)| PostScore {
            post_id: merge_to_id,
            user_id,
            score,
            time,
        })
        .collect();
    new_scores.insert_into(post_score::table).execute(conn)?;

    // Merge favorites
    let merge_to_favorites = post_favorite::table
        .select(post_favorite::user_id)
        .filter(post_favorite::post_id.eq(merge_to_id))
        .into_boxed();
    let new_favorites: Vec<_> = post_favorite::table
        .select((post_favorite::user_id, post_favorite::time))
        .filter(post_favorite::post_id.eq(absorbed_id))
        .filter(post_favorite::user_id.ne_all(merge_to_favorites))
        .load(conn)?
        .into_iter()
        .map(|(user_id, time)| PostFavorite {
            post_id: merge_to_id,
            user_id,
            time,
        })
        .collect();
    new_favorites.insert_into(post_favorite::table).execute(conn)?;

    // Merge features
    let new_features: Vec<_> = diesel::delete(post_feature::table.filter(post_feature::post_id.eq(absorbed_id)))
        .returning((post_feature::user_id, post_feature::time))
        .get_results(conn)?
        .into_iter()
        .map(|(user_id, time)| OrphanedPostFeature {
            post_id: merge_to_id,
            user_id,
            time,
        })
        .collect();
    new_features.insert_into(post_feature::table).execute(conn)?;

    // Merge comments
    let removed_comments: Vec<(_, String, _, _)> =
        diesel::delete(comment::table.filter(comment::post_id.eq(absorbed_id)))
            .returning((comment::user_id, comment::text, comment::creation_time, comment::last_edit_time))
            .get_results(conn)?;
    let new_comments: Vec<_> = removed_comments
        .into_iter()
        .map(|(user_id, text, creation_time, last_edit_time)| OrphanedComment {
            user_id,
            post_id: merge_to_id,
            text,
            creation_time,
            last_edit_time,
        })
        .collect();
    new_comments.insert_into(comment::table).execute(conn)?;

    // Merge descriptions
    let merged_description = merge_to_post.description.to_string() + "\n\n" + &absorbed_post.description;
    diesel::update(post::table.find(merge_to_id))
        .set(post::description.eq(merged_description.trim()))
        .execute(conn)?;

    // If replacing content, update post signature. This needs to be done before deletion because post signatures cascade
    if replace_content {
        let (signature, indexes): (CompressedSignature, SignatureIndexes) = post_signature::table
            .find(absorbed_id)
            .select((post_signature::signature, post_signature::words))
            .first(conn)?;
        diesel::update(post_signature::table.find(merge_to_id))
            .set((post_signature::signature.eq(signature), post_signature::words.eq(indexes)))
            .execute(conn)?;
    }

    diesel::delete(post::table.find(absorbed_id)).execute(conn)?;

    if replace_content {
        // Existing files stay in place until the merge is committed, after which
        // they are handled by `clean_up_merged_files`.
        let old_hash = PostHash::new(ctx, absorbed_id, absorbed_post.checksum, None);
        let new_hash = PostHash::new(ctx, merge_to_id, absorbed_post.checksum, None);
        filesystem::link_or_copy_file(
            &old_hash.content_path(absorbed_post.mime_type),
            &new_hash.content_path(absorbed_post.mime_type),
        )?;
        filesystem::link_or_copy_file(&old_hash.generated_thumbnail_path(), &new_hash.generated_thumbnail_path())?;

        // If replacing content, update metadata. This needs to be done after deletion because checksum has UNIQUE constraint
        diesel::update(post::table.find(merge_to_post.id))
            .set((
                post::file_size.eq(absorbed_post.file_size),
                post::width.eq(absorbed_post.width),
                post::height.eq(absorbed_post.height),
                post::type_.eq(absorbed_post.type_),
                post::mime_type.eq(absorbed_post.mime_type),
                post::checksum.eq(&absorbed_post.checksum),
                post::checksum_md5.eq(&absorbed_post.checksum_md5),
                post::flags.eq(absorbed_post.flags),
                post::source.eq(&absorbed_post.source),
                post::generated_thumbnail_size.eq(absorbed_post.generated_thumbnail_size),
                post::custom_thumbnail_size.eq(absorbed_post.custom_thumbnail_size),
            ))
            .execute(conn)?;
    }

    last_edit_time(conn, merge_to_id)?;
    Ok(())
}

pub fn clean_up_merged_files(
    ctx: &Context,
    absorbed_post: &Post,
    merge_to_post: &Post,
    replace_content: bool,
) -> std::io::Result<()> {
    let absorbed_hash = PostHash::new(ctx, absorbed_post.id, absorbed_post.checksum, None);
    let merge_to_hash = PostHash::new(ctx, merge_to_post.id, merge_to_post.checksum, None);

    let (unused_hash, unused_mime_type) = if replace_content {
        // Cleanup old thumbnails
        let custom_thumbnail_path = absorbed_hash.custom_thumbnail_path();
        if custom_thumbnail_path.try_exists()? {
            filesystem::move_file(&custom_thumbnail_path, &merge_to_hash.custom_thumbnail_path())?;
        } else {
            filesystem::delete_custom_thumbnail(&merge_to_hash)?;
        }
        filesystem::remove_if_exists(&merge_to_hash.generated_thumbnail_path())?;

        // This content was already linked to the surviving post in `merge`, so only the old name is removed
        filesystem::remove_if_exists(&absorbed_hash.content_path(absorbed_post.mime_type))?;
        (&merge_to_hash, merge_to_post.mime_type)
    } else {
        (&absorbed_hash, absorbed_post.mime_type)
    };

    filesystem::delete_thumbnails(&absorbed_hash)?;
    filesystem::delete_content(&ctx.config, unused_hash, unused_mime_type)
}
