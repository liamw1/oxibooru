use crate::api::context::Context;
use crate::content::hash::{Checksum, PostHash};
use crate::model::enums::{MimeType, PostSafety, PostType};
use crate::model::pool::{Pool, PoolName, PoolPost};
use crate::resource;
use crate::resource::NotRequested;
use crate::resource::field::{Batcher, Mask};
use crate::resource::post::MicroPost;
use crate::schema::{pool, pool_category, pool_name, pool_post, pool_statistics, post};
use crate::string::{LargeString, SmallString};
use crate::time::DateTime;
use diesel::dsl::{exists, not};
use diesel::{
    BelongingToDsl, ExpressionMethods, GroupedBy, Identifiable, PgConnection, QueryDsl, QueryResult, RunQueryDsl,
    SelectableHelper,
};
use serde::Serialize;
use server_macros::resource;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use strum::EnumString;
use utoipa::ToSchema;

/// A pool resource stripped down to `id`, `names`, `category`, `description` and `postCount` fields.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MicroPool {
    /// List of pool names (aliases).
    #[schema(value_type = Vec<SmallString>)]
    pub names: Arc<[SmallString]>,
    /// The name of the category the given pool belongs to.
    pub category: SmallString,
    /// The pool description (instructions how to use, history etc.). The client should render it as Markdown.
    pub description: LargeString,
    /// The number of posts the pool has.
    pub post_count: i64,
}

impl MicroPool {
    pub fn primary_name(&self) -> &str {
        &self.names[0]
    }
}

#[derive(Clone, Copy, EnumString, ToSchema)]
#[strum(serialize_all = "camelCase")]
pub enum Field {
    Version,
    Description,
    CreationTime,
    LastEditTime,
    Category,
    Names,
    Posts,
    PostCount,
}

impl From<Field> for u64 {
    fn from(value: Field) -> Self {
        value as u64
    }
}

/// An ordered list of posts, with a description and category.
#[resource]
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PoolInfo {
    /// Resource version. See [versioning](#Versioning).
    pub version: DateTime,
    /// The pool description (instructions how to use, history etc.). The client should render it as Markdown.
    pub description: LargeString,
    /// Time the pool was created.
    pub creation_time: DateTime,
    /// Time the pool was last edited.
    pub last_edit_time: DateTime,
    /// The name of the category the given pool belongs to.
    pub category: SmallString,
    /// A list of pool names (aliases).
    pub names: Vec<SmallString>,
    /// An ordered list of posts. Posts are ordered by insertion by default.
    pub posts: Vec<MicroPost>,
    /// The number of posts the pool has.
    pub post_count: i64,
}

impl PoolInfo {
    pub fn primary_name(&self) -> Result<&str, NotRequested> {
        self.names().map(|names| names[0].as_str())
    }

    pub fn new(conn: &mut PgConnection, ctx: &Context, pool: Pool, fields: Mask<Field>) -> QueryResult<Self> {
        Self::new_batch(conn, ctx, vec![pool], fields).map(resource::single)
    }

    pub fn new_from_id(conn: &mut PgConnection, ctx: &Context, pool_id: i64, fields: Mask<Field>) -> QueryResult<Self> {
        Self::new_batch_from_ids(conn, ctx, &[pool_id], fields).map(resource::single)
    }

    pub fn new_batch(
        conn: &mut PgConnection,
        ctx: &Context,
        pools: Vec<Pool>,
        fields: Mask<Field>,
    ) -> QueryResult<Vec<Self>> {
        let f = Batcher::new(fields, pools.len());
        let mut categories = f.exec(Field::Category, || get_categories(conn, &pools))?;
        let mut names = f.exec(Field::Names, || get_names(conn, &pools))?;
        let mut posts = f.exec(Field::Posts, || get_posts(conn, ctx, &pools))?;
        let mut post_counts = f.exec(Field::PostCount, || get_post_counts(conn, &pools))?;

        let mut results = pools
            .into_iter()
            .rev()
            .map(|pool| Self {
                version: fields[Field::Version].then_some(pool.last_edit_time),
                description: fields[Field::Description].then_some(pool.description),
                creation_time: fields[Field::CreationTime].then_some(pool.creation_time),
                last_edit_time: fields[Field::LastEditTime].then_some(pool.last_edit_time),
                category: categories.pop(),
                names: names.pop(),
                posts: posts.pop(),
                post_count: post_counts.pop(),
            })
            .collect::<Vec<_>>();
        results.reverse();
        Ok(results)
    }

    pub fn new_batch_from_ids(
        conn: &mut PgConnection,
        ctx: &Context,
        pool_ids: &[i64],
        fields: Mask<Field>,
    ) -> QueryResult<Vec<Self>> {
        let unordered_pools = pool::table.filter(pool::id.eq_any(pool_ids)).load(conn)?;
        let pools = resource::order_as(unordered_pools, pool_ids);
        Self::new_batch(conn, ctx, pools, fields)
    }
}

fn get_categories(conn: &mut PgConnection, pools: &[Pool]) -> QueryResult<Vec<SmallString>> {
    let category_ids: HashSet<_> = pools.iter().map(|pool| pool.category_id).collect();
    let categories: HashMap<i64, SmallString> = pool_category::table
        .select((pool_category::id, pool_category::name))
        .filter(pool_category::id.eq_any(category_ids))
        .load(conn)?
        .into_iter()
        .collect();

    Ok(pools
        .iter()
        .map(|pool| categories.get(&pool.category_id).expect("Pool must have a category"))
        .cloned()
        .collect())
}

fn get_names(conn: &mut PgConnection, pools: &[Pool]) -> QueryResult<Vec<Vec<SmallString>>> {
    Ok(PoolName::belonging_to(pools)
        .order(pool_name::order)
        .load::<PoolName>(conn)?
        .grouped_by(pools)
        .into_iter()
        .map(|pool_names| pool_names.into_iter().map(|pool_name| pool_name.name).collect())
        .collect())
}

fn get_posts(conn: &mut PgConnection, ctx: &Context, pools: &[Pool]) -> QueryResult<Vec<Vec<MicroPost>>> {
    let mut pool_posts = PoolPost::belonging_to(pools)
        .inner_join(post::table)
        .select((
            PoolPost::as_select(),
            post::type_,
            post::safety,
            post::mime_type,
            post::checksum,
            post::custom_thumbnail_size,
        ))
        .order((pool_post::order, pool_post::post_id))
        .into_boxed();

    // Apply preference filters to pool posts
    if let Some(hidden_posts) = ctx.preferences().hidden_posts(pool_post::post_id) {
        pool_posts = pool_posts.filter(not(exists(hidden_posts)));
    }

    Ok(pool_posts
        .load::<(PoolPost, PostType, PostSafety, MimeType, Checksum, i64)>(conn)?
        .grouped_by(pools)
        .into_iter()
        .map(|posts_in_pool| {
            posts_in_pool
                .into_iter()
                .map(|(pool_post, type_, safety, mime_type, checksum, custom_thumbnail_size)| {
                    let post_hash = PostHash::new(ctx, pool_post.post_id, checksum, Some(custom_thumbnail_size));
                    MicroPost::new(&post_hash, type_, safety, mime_type)
                })
                .collect()
        })
        .collect())
}

fn get_post_counts(conn: &mut PgConnection, pools: &[Pool]) -> QueryResult<Vec<i64>> {
    let pool_ids: Vec<_> = pools.iter().map(Identifiable::id).copied().collect();
    pool_statistics::table
        .select((pool_statistics::pool_id, pool_statistics::post_count))
        .filter(pool_statistics::pool_id.eq_any(&pool_ids))
        .load(conn)
        .map(|usages| {
            resource::order_transformed_as(usages, &pool_ids, |&(id, _)| id)
                .into_iter()
                .map(|(_, post_count)| post_count)
                .collect()
        })
}
