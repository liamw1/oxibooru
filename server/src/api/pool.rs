use crate::api::context::Context;
use crate::api::doc::POOL_TAG;
use crate::api::error::{ApiError, ApiResult};
use crate::app::AppState;
use crate::config::Action;
use crate::extract::{DeleteBody, Json, MergeBody, PageParams, PagedResponse, Path, Query, ResourceParams};
use crate::model::enums::ResourceType;
use crate::model::pool::{NewPool, Pool};
use crate::resource::pool::{Field, PoolInfo};
use crate::schema::{pool, pool_category, pool_name};
use crate::search::Builder;
use crate::search::pool::QueryBuilder;
use crate::snapshot::pool::SnapshotData;
use crate::string::{LargeString, SmallString};
use crate::time::DateTime;
use crate::{api, snapshot, update};
use diesel::{ExpressionMethods, Insertable, OptionalExtension, PgConnection, QueryDsl, RunQueryDsl, SaveChangesDsl};
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(create))
        .routes(routes!(get, update, delete))
        .routes(routes!(merge))
}

/// Searches for pools.
///
/// **Anonymous tokens**
///
/// Same as `name` token.
///
/// **Named tokens**
///
/// | Key                                                          | Description                               |
/// | ------------------------------------------------------------ | ----------------------------------------- |
/// | `name`                                                       | having given name (accepts wildcards)     |
/// | `category`                                                   | having given category (accepts wildcards) |
/// | `creation-date`, `creation-time`                             | created at given date                     |
/// | `last-edit-date`, `last-edit-time`, `edit-date`, `edit-time` | edited at given date                      |
/// | `post-count`                                                 | used in given number of posts             |
///
/// **Sort style tokens**
///
/// | Value                                                        | Description              |
/// | ------------------------------------------------------------ | ------------------------ |
/// | `random`                                                     | as random as it can get  |
/// | `name`                                                       | A to Z                   |
/// | `category`                                                   | category (A to Z)        |
/// | `creation-date`, `creation-time`                             | recently created first   |
/// | `last-edit-date`, `last-edit-time`, `edit-date`, `edit-time` | recently edited first    |
/// | `post-count`                                                 | used in most posts first |
///
/// **Special tokens**
///
/// None.
#[utoipa::path(
    get,
    path = "/pools",
    tag = POOL_TAG,
    params(ResourceParams, PageParams),
    responses(
        (status = 200, body = PagedResponse<PoolInfo>),
        (status = 403, description = "Privileges are too low"),
    ),
)]
pub async fn list(
    ctx: Context,
    Query(resource): Query<ResourceParams<Field>>,
    Query(page): Query<PageParams>,
) -> ApiResult<Json<PagedResponse<PoolInfo>>> {
    ctx.verify_privilege(Action::PoolView)?;
    ctx.verify_privilege(Action::PoolList)?;

    let offset = page.offset.unwrap_or(0);
    let limit = page.limit();
    ctx.transaction(move |conn, ctx| {
        let mut query_builder = QueryBuilder::new(ctx, resource.criteria())?;
        query_builder.set_offset_and_limit(offset, limit);

        let (total, selected_pools) = query_builder.list(conn)?;
        Ok::<_, ApiError>(Json(PagedResponse {
            query: resource.query,
            offset,
            limit,
            total,
            results: PoolInfo::new_batch_from_ids(conn, ctx, &selected_pools, resource.fields)?,
        }))
    })
    .await
}

/// Retrieves information about an existing pool.
#[utoipa::path(
    get,
    path = "/pool/{name}",
    tag = POOL_TAG,
    params(
        ("name" = String, Path, description = "Pool name"),
        ResourceParams,
    ),
    responses(
        (status = 200, body = PoolInfo),
        (status = 403, description = "Privileges are too low"),
        (status = 404, description = "Pool does not exist"),
    ),
)]
pub async fn get(
    ctx: Context,
    Path(name): Path<SmallString>,
    Query(params): Query<ResourceParams<Field>>,
) -> ApiResult<Json<PoolInfo>> {
    ctx.verify_privilege(Action::PoolView)?;

    ctx.transaction(move |conn, ctx| {
        let pool_id = get_id(conn, &name)?;
        PoolInfo::new_from_id(conn, ctx, pool_id, params.fields)
            .map(Json)
            .map_err(ApiError::from)
    })
    .await
}

/// Request body for creating a pool.
#[derive(Deserialize, ToSchema)]
pub struct PoolCreateBody {
    /// Pool names. Must match `pool_name_regex` from server's configuration.
    pub names: Vec<SmallString>,
    /// Category name. Must match an existing pool category.
    pub category: SmallString,
    /// Pool description.
    pub description: Option<LargeString>,
    /// List of post IDs to include in the pool.
    pub posts: Option<Vec<i64>>,
}

/// Creates a new pool using specified parameters.
///
/// Names must match `pool_name_regex` from server's configuration.
/// Category must exist and is the same as `name` field within the
/// pool category resource. `posts` is an optional list of integer post IDs.
/// If the specified posts do not exist, an error will be thrown.
#[utoipa::path(
    post,
    path = "/pool",
    tag = POOL_TAG,
    params(ResourceParams),
    request_body = PoolCreateBody,
    responses(
        (status = 200, body = PoolInfo),
        (status = 403, description = "Privileges are too low"),
        (status = 404, description = "At least one post ID does not exist"),
        (status = 409, description = "Any name is used by an existing pool"),
        (status = 409, description = "There is at least one duplicate post"),
        (status = 422, description = "A name is invalid"),
        (status = 422, description = "No name was specified"),
        (status = 422, description = "Category is missing or invalid"),
    ),
)]
pub async fn create(
    ctx: Context,
    Query(params): Query<ResourceParams<Field>>,
    Json(body): Json<PoolCreateBody>,
) -> ApiResult<Json<PoolInfo>> {
    ctx.verify_privilege(Action::PoolCreate)?;

    if body.names.is_empty() {
        return Err(ApiError::NoNamesGiven(ResourceType::Pool));
    }

    let pool = ctx
        .transaction(move |conn, ctx| {
            let (category_id, category) = pool_category::table
                .select((pool_category::id, pool_category::name))
                .filter(pool_category::name.eq(body.category))
                .first(conn)
                .optional()?
                .ok_or(ApiError::NotFound(ResourceType::PoolCategory))?;
            let pool: Pool = NewPool {
                category_id,
                description: body.description.as_deref().unwrap_or(""),
            }
            .insert_into(pool::table)
            .get_result(conn)?;

            let posts = body.posts.unwrap_or_default();

            // Set names and posts
            update::pool::set_names(conn, &ctx.config, pool.id, &body.names)?;
            update::pool::add_posts(conn, pool.id, 0, &posts)?;

            let pool_data = SnapshotData {
                description: body.description.unwrap_or_default(),
                category,
                names: body.names,
                posts,
            };
            snapshot::pool::creation_snapshot(conn, ctx.client, pool_data)?;
            Ok::<_, ApiError>(pool)
        })
        .await?;
    ctx.transaction(move |conn, ctx| PoolInfo::new(conn, ctx, pool, params.fields))
        .await
        .map(Json)
}

/// Removes source pool and merges all of its posts and aliases with the target pool.
///
/// Other pool properties such as category do not get transferred and are discarded.
#[utoipa::path(
    post,
    path = "/pool-merge",
    tag = POOL_TAG,
    params(ResourceParams),
    request_body = MergeBody<SmallString>,
    responses(
        (status = 200, body = PoolInfo),
        (status = 403, description = "Privileges are too low"),
        (status = 404, description = "Source or target pool does not exist"),
        (status = 409, description = "Version of either pool is outdated"),
        (status = 422, description = "Source pool is the same as the target pool"),
    ),
)]
pub async fn merge(
    ctx: Context,
    Query(params): Query<ResourceParams<Field>>,
    Json(body): Json<MergeBody<SmallString>>,
) -> ApiResult<Json<PoolInfo>> {
    ctx.verify_privilege(Action::PoolView)?;
    ctx.verify_privilege(Action::PoolMerge)?;

    let get_pool_info = |conn: &mut PgConnection, name: &str| {
        let pool_id = get_id(conn, name)?;
        pool::table
            .find(pool_id)
            .select(pool::last_edit_time)
            .first(conn)
            .optional()?
            .ok_or(ApiError::NotFound(ResourceType::Pool))
            .map(|last_edit_time| (pool_id, last_edit_time))
    };

    let merged_pool_id = ctx
        .transaction(move |conn, ctx| {
            let (absorbed_id, absorbed_version) = get_pool_info(conn, &body.remove)?;
            let (merge_to_id, merge_to_version) = get_pool_info(conn, &body.merge_to)?;
            if absorbed_id == merge_to_id {
                return Err(ApiError::SelfMerge(ResourceType::Pool));
            }
            api::verify_version(absorbed_version, body.remove_version)?;
            api::verify_version(merge_to_version, body.merge_to_version)?;

            update::pool::merge(conn, absorbed_id, merge_to_id)?;
            snapshot::pool::merge_snapshot(conn, ctx.client, body.remove, &body.merge_to)?;
            Ok::<_, ApiError>(merge_to_id)
        })
        .await?;
    ctx.transaction(move |conn, ctx| PoolInfo::new_from_id(conn, ctx, merged_pool_id, params.fields))
        .await
        .map(Json)
}

/// Request body for updating a pool.
#[derive(Deserialize, ToSchema)]
pub struct PoolUpdateBody {
    /// Resource version. See [versioning](#Versioning).
    pub version: DateTime,
    /// Category name. Must match an existing pool category.
    pub category: Option<SmallString>,
    /// Pool description.
    pub description: Option<LargeString>,
    /// Pool names. Must match `pool_name_regex` from server's configuration.
    pub names: Option<Vec<SmallString>>,
    /// List of post IDs. Replaces the previous list.
    pub posts: Option<Vec<i64>>,
}

/// Updates an existing pool using specified parameters.
///
/// Names must match `pool_name_regex` from server's configuration.
/// Category must exist and is the same as `name` field within the
/// pool category resource. `posts` is an optional list of integer post IDs.
/// If the specified posts do not exist yet, an error will be thrown.
/// The full list of post IDs must be provided if they are being updated,
/// and the previous list of posts will be replaced with the new one.
/// All fields except `version` are optional - update concerns only provided fields.
#[utoipa::path(
    put,
    path = "/pool/{name}",
    tag = POOL_TAG,
    params(
        ("name" = String, Path, description = "Pool name"),
        ResourceParams,
    ),
    request_body = PoolUpdateBody,
    responses(
        (status = 200, body = PoolInfo),
        (status = 403, description = "Privileges are too low"),
        (status = 404, description = "Pool does not exist"),
        (status = 404, description = "At least one post ID does not exist"),
        (status = 409, description = "Version is outdated"),
        (status = 409, description = "Any name is used by an existing pool"),
        (status = 409, description = "There is at least one duplicate post"),
        (status = 422, description = "A name is invalid"),
        (status = 422, description = "No name was specified"),
        (status = 422, description = "Category is invalid"),
    ),
)]
pub async fn update(
    ctx: Context,
    Path(name): Path<SmallString>,
    Query(params): Query<ResourceParams<Field>>,
    Json(body): Json<PoolUpdateBody>,
) -> ApiResult<Json<PoolInfo>> {
    ctx.verify_privilege(Action::PoolView)?;

    let pool_id = ctx
        .transaction(move |conn, ctx| {
            let pool_id = get_id(conn, &name)?;
            let old_pool: Pool = pool::table
                .find(pool_id)
                .first(conn)
                .optional()?
                .ok_or(ApiError::NotFound(ResourceType::Pool))?;
            api::verify_version(old_pool.last_edit_time, body.version)?;

            let mut new_pool = old_pool.clone();
            let old_snapshot_data = SnapshotData::retrieve(conn, old_pool)?;
            let mut new_snapshot_data = old_snapshot_data.clone();

            if let Some(category) = body.category {
                ctx.verify_privilege(Action::PoolEditCategory)?;

                let category_id: i64 = pool_category::table
                    .select(pool_category::id)
                    .filter(pool_category::name.eq(&category))
                    .first(conn)
                    .optional()?
                    .ok_or(ApiError::NotFound(ResourceType::PoolCategory))?;
                new_pool.category_id = category_id;
                new_snapshot_data.category = category;
            }
            if let Some(description) = body.description {
                ctx.verify_privilege(Action::PoolEditDescription)?;
                new_pool.description = description.clone();
                new_snapshot_data.description = description;
            }
            if let Some(names) = body.names {
                ctx.verify_privilege(Action::PoolEditName)?;
                if names.is_empty() {
                    return Err(ApiError::NoNamesGiven(ResourceType::Pool));
                }

                update::pool::set_names(conn, &ctx.config, pool_id, &names)?;
                new_snapshot_data.names = names;
            }
            if let Some(mut posts) = body.posts {
                ctx.verify_privilege(Action::PoolEditPost)?;

                update::pool::set_posts(conn, ctx, pool_id, &mut posts)?;
                new_snapshot_data.posts = posts;
            }

            new_pool.last_edit_time = DateTime::now();
            let _: Pool = new_pool.save_changes(conn)?;
            snapshot::pool::modification_snapshot(conn, ctx.client, old_snapshot_data, new_snapshot_data)?;
            Ok(pool_id)
        })
        .await?;
    ctx.transaction(move |conn, ctx| PoolInfo::new_from_id(conn, ctx, pool_id, params.fields))
        .await
        .map(Json)
}

/// Deletes existing pool.
///
/// All posts in the pool will only have their relation to the pool removed.
#[utoipa::path(
    delete,
    path = "/pool/{name}",
    tag = POOL_TAG,
    params(
        ("name" = String, Path, description = "Pool name"),
    ),
    request_body = DeleteBody,
    responses(
        (status = 200, body = ()),
        (status = 403, description = "Privileges are too low"),
        (status = 404, description = "Pool does not exist"),
        (status = 409, description = "Version is outdated"),
    ),
)]
pub async fn delete(
    ctx: Context,
    Path(name): Path<SmallString>,
    Json(client_version): Json<DeleteBody>,
) -> ApiResult<Json<()>> {
    ctx.verify_privilege(Action::PoolDelete)?;

    ctx.transaction(move |conn, ctx| {
        let pool_id = get_id(conn, &name)?;
        let pool: Pool = pool::table
            .find(pool_id)
            .first(conn)
            .optional()?
            .ok_or(ApiError::NotFound(ResourceType::Pool))?;
        api::verify_version(pool.last_edit_time, *client_version)?;

        let pool_data = SnapshotData::retrieve(conn, pool)?;
        snapshot::pool::deletion_snapshot(conn, ctx.client, pool_data)?;

        diesel::delete(pool::table.find(pool_id)).execute(conn)?;
        Ok::<_, ApiError>(Json(()))
    })
    .await
}

fn get_id(conn: &mut PgConnection, name: &str) -> ApiResult<i64> {
    pool_name::table
        .select(pool_name::pool_id)
        .filter(pool_name::name.eq(name))
        .first(conn)
        .optional()?
        .ok_or(ApiError::NotFound(ResourceType::Pool))
}

#[cfg(test)]
mod test {
    use crate::api::error::ApiResult;
    use crate::model::enums::{ResourceType, UserRank};
    use crate::model::pool::Pool;
    use crate::schema::{database_statistics, pool, pool_name, pool_statistics, snapshot};
    use crate::search::pool::Token;
    use crate::string::SmallString;
    use crate::test::*;
    use crate::time::DateTime;
    use diesel::dsl::exists;
    use diesel::{ExpressionMethods, PgConnection, QueryDsl, QueryResult, RunQueryDsl, SelectableHelper};
    use serial_test::{parallel, serial};
    use strum::IntoEnumIterator;

    // Exclude fields that involve creation_time or last_edit_time
    const FIELDS: &str = "&fields=description,category,names,posts,postCount";

    #[tokio::test]
    #[parallel]
    async fn list() -> ApiResult<()> {
        const QUERY: &str = "GET /pools/?query";
        const PARAMS: &str = "-sort:creation-time&limit=40&fields=names";
        verify_response(&format!("{QUERY}=-sort:creation-time&limit=40{FIELDS}"), "pool/list/typical").await?;

        let filter_table = crate::search::pool::filter_table();
        for token in Token::iter() {
            let filter = filter_table[token];
            let (sign, filter) = if filter.starts_with('-') {
                filter.split_at(1)
            } else {
                ("", filter)
            };
            let query = format!("{QUERY}={sign}{token}:{filter} {PARAMS}");
            let path = format!("pool/list/{token}_filtered");
            verify_response(&query, &path).await?;

            let query = format!("{QUERY}=sort:{token} {PARAMS}");
            let path = format!("pool/list/{token}_sorted");
            verify_response(&query, &path).await?;
        }
        Ok(())
    }

    #[tokio::test]
    #[parallel]
    async fn get() -> ApiResult<()> {
        const NAME: &str = "cyberpunk";
        let get_last_edit_time = |conn: &mut PgConnection| -> QueryResult<DateTime> {
            pool::table
                .select(pool::last_edit_time)
                .inner_join(pool_name::table)
                .filter(pool_name::name.eq(NAME))
                .first(conn)
        };

        let mut conn = get_connection()?;
        let last_edit_time = get_last_edit_time(&mut conn)?;

        verify_response(&format!("GET /pool/{NAME}/?{FIELDS}"), "pool/get/typical").await?;

        let new_last_edit_time = get_last_edit_time(&mut conn)?;
        assert_eq!(new_last_edit_time, last_edit_time);
        Ok(())
    }

    #[tokio::test]
    #[serial]
    async fn create() -> ApiResult<()> {
        let get_pool_count = |conn: &mut PgConnection| -> QueryResult<i64> {
            database_statistics::table
                .select(database_statistics::pool_count)
                .first(conn)
        };

        let mut conn = get_connection()?;
        let pool_count = get_pool_count(&mut conn)?;

        verify_response(&format!("POST /pool/?{FIELDS}"), "pool/create/typical").await?;

        let (pool_id, name): (i64, SmallString) = pool_name::table
            .select((pool_name::pool_id, pool_name::name))
            .order((pool_name::pool_id.desc(), pool_name::order))
            .first(&mut conn)?;
        assert_eq!(get_snapshot_resource_id(&mut conn)?, name);

        let new_pool_count = get_pool_count(&mut conn)?;
        let post_count: i64 = pool_statistics::table
            .select(pool_statistics::post_count)
            .filter(pool_statistics::pool_id.eq(pool_id))
            .first(&mut conn)?;
        assert_eq!(new_pool_count, pool_count + 1);
        assert_eq!(post_count, 2);

        verify_response(&format!("DELETE /pool/{name}/?{FIELDS}"), "pool/delete/typical").await?;
        assert_eq!(get_snapshot_resource_id(&mut conn)?, name);

        let new_pool_count = get_pool_count(&mut conn)?;
        let has_pool: bool = diesel::select(exists(pool::table.find(pool_id))).first(&mut conn)?;
        assert_eq!(new_pool_count, pool_count);
        assert!(!has_pool);
        Ok(())
    }

    #[tokio::test]
    #[serial]
    async fn merge() -> ApiResult<()> {
        const REMOVE: &str = "fantasy";
        const MERGE_TO: &str = "abstract";
        let get_pool_info = |conn: &mut PgConnection| -> QueryResult<(Pool, i64)> {
            pool::table
                .inner_join(pool_statistics::table)
                .inner_join(pool_name::table)
                .select((Pool::as_select(), pool_statistics::post_count))
                .filter(pool_name::name.eq(MERGE_TO))
                .first(conn)
        };

        let mut conn = get_connection()?;
        let (pool, post_count) = get_pool_info(&mut conn)?;
        let remove_id: i64 = pool_name::table
            .select(pool_name::pool_id)
            .filter(pool_name::name.eq(REMOVE))
            .first(&mut conn)?;

        verify_response(&format!("POST /pool-merge/?{FIELDS}"), "pool/merge/typical").await?;
        assert_eq!(&*get_snapshot_resource_id(&mut conn)?, REMOVE);

        let has_pool: bool = diesel::select(exists(pool::table.find(remove_id))).first(&mut conn)?;
        assert!(!has_pool);

        let (new_pool, new_post_count) = get_pool_info(&mut conn)?;
        assert_eq!(new_pool.id, pool.id);
        assert_eq!(new_pool.category_id, pool.category_id);
        assert_eq!(new_pool.description, pool.description);
        assert_eq!(new_pool.creation_time, pool.creation_time);
        assert!(new_pool.last_edit_time > pool.last_edit_time);
        assert_ne!(new_post_count, post_count);
        reset_database();
        Ok(())
    }

    #[tokio::test]
    #[serial]
    async fn update() -> ApiResult<()> {
        const NAME: &str = "fantasy";
        const NEW_NAME: &str = "cool";
        let get_pool_info = |conn: &mut PgConnection, name: &str| -> QueryResult<(Pool, i64)> {
            pool::table
                .inner_join(pool_statistics::table)
                .inner_join(pool_name::table)
                .select((Pool::as_select(), pool_statistics::post_count))
                .filter(pool_name::name.eq(name))
                .first(conn)
        };

        let mut conn = get_connection()?;
        let (pool, post_count) = get_pool_info(&mut conn, NAME)?;

        verify_response(&format!("PUT /pool/{NAME}/?{FIELDS}"), "pool/edit/typical").await?;
        assert_eq!(&*get_snapshot_resource_id(&mut conn)?, NAME);

        let (new_pool, new_post_count) = get_pool_info(&mut conn, NEW_NAME)?;
        assert_eq!(new_pool.id, pool.id);
        assert_ne!(new_pool.category_id, pool.category_id);
        assert_ne!(new_pool.description, pool.description);
        assert_eq!(new_pool.creation_time, pool.creation_time);
        assert!(new_pool.last_edit_time > pool.last_edit_time);
        assert_ne!(new_post_count, post_count);

        verify_response(&format!("PUT /pool/{NEW_NAME}/?{FIELDS}"), "pool/edit/restore").await?;
        assert_eq!(&*get_snapshot_resource_id(&mut conn)?, NEW_NAME);

        let (new_pool, new_post_count) = get_pool_info(&mut conn, NAME)?;
        assert_eq!(new_pool.id, pool.id);
        assert_eq!(new_pool.category_id, pool.category_id);
        assert_eq!(new_pool.description, pool.description);
        assert_eq!(new_pool.creation_time, pool.creation_time);
        assert!(new_pool.last_edit_time > pool.last_edit_time);
        assert_eq!(new_post_count, post_count);
        Ok(())
    }

    #[tokio::test]
    #[serial]
    async fn preferences() -> ApiResult<()> {
        verify_response_with_user(
            UserRank::Anonymous,
            "GET /pools/?query=-sort:creation-time&limit=40&fields=names,posts,postCount",
            "pool/list/with_preferences",
        )
        .await?;
        verify_response_with_user(
            UserRank::Anonymous,
            "PUT /pool/fantasy/?fields=names,posts,postCount",
            "pool/edit/with_preferences",
        )
        .await?;

        reset_database();
        Ok(())
    }

    #[tokio::test]
    #[parallel]
    async fn error() -> ApiResult<()> {
        verify_response("GET /pool/nonexistent", "pool/get/nonexistent").await?;
        verify_response("POST /pool-merge", "pool/merge/to_nonexistent").await?;
        verify_response("POST /pool-merge", "pool/merge/with_nonexistent").await?;
        verify_response("PUT /pool/nonexistent", "pool/edit/nonexistent").await?;
        verify_response("DELETE /pool/nonexistent", "pool/delete/nonexistent").await?;

        verify_response("POST /pool", "pool/create/nameless").await?;
        verify_response("POST /pool", "pool/create/name_clash").await?;
        verify_response("POST /pool", "pool/create/invalid_name").await?;
        verify_response("POST /pool", "pool/create/invalid_post").await?;
        verify_response("POST /pool", "pool/create/invalid_category").await?;
        verify_response("POST /pool", "pool/create/duplicate_post").await?;
        verify_response("POST /pool-merge", "pool/merge/with_self").await?;

        verify_response("PUT /pool/favs", "pool/edit/nameless").await?;
        verify_response("PUT /pool/favs", "pool/edit/name_clash").await?;
        verify_response("PUT /pool/favs", "pool/edit/invalid_name").await?;
        verify_response("PUT /pool/favs", "pool/edit/invalid_post").await?;
        verify_response("PUT /pool/favs", "pool/edit/invalid_category").await?;
        verify_response("PUT /pool/favs", "pool/edit/duplicate_post").await?;

        reset_sequence(ResourceType::Pool)
    }

    #[tokio::test]
    #[parallel]
    async fn unauthorized() -> ApiResult<()> {
        const USER: UserRank = UserRank::Regular;

        verify_response_with_user(USER, "GET /pools?limit=1", "pool/list/unauthorized").await?;
        verify_response_with_user(USER, "GET /pool/favs", "pool/get/unauthorized").await?;
        verify_response_with_user(USER, "POST /pool", "pool/create/unauthorized").await?;
        verify_response_with_user(USER, "POST /pool-merge", "pool/merge/unauthorized").await?;
        verify_response_with_user(USER, "PUT /pool/favs", "pool/edit/name_unauthorized").await?;
        verify_response_with_user(USER, "PUT /pool/favs", "pool/edit/category_unauthorized").await?;
        verify_response_with_user(USER, "PUT /pool/favs", "pool/edit/description_unauthorized").await?;
        verify_response_with_user(USER, "PUT /pool/favs", "pool/edit/post_unauthorized").await?;
        verify_response_with_user(USER, "DELETE /pool/favs", "pool/delete/unauthorized").await?;

        // Ensure users can't get around lack of view privileges via other actions
        verify_response_with_user(USER, "GET /pools?limit=1", "pool/list/view_unauthorized").await?;
        verify_response_with_user(USER, "POST /pool-merge", "pool/merge/view_unauthorized").await?;
        verify_response_with_user(USER, "PUT /pool/favs", "pool/edit/view_unauthorized").await
    }

    #[tokio::test]
    #[serial]
    async fn unicode_edge_cases() -> ApiResult<()> {
        verify_response("POST /pool", "pool/create/unicode_name_clash").await?;

        reset_database();
        Ok(())
    }

    fn get_snapshot_resource_id(conn: &mut PgConnection) -> QueryResult<SmallString> {
        snapshot::table
            .select(snapshot::resource_id)
            .order(snapshot::id.desc())
            .first(conn)
    }
}
