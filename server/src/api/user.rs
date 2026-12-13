use crate::api::doc::USER_TAG;
use crate::api::error::{self, ApiError, ApiResult};
use crate::app::AppState;
use crate::auth::{password, session};
use crate::config::{Action, RegexType};
use crate::content::thumbnail::ThumbnailType;
use crate::content::upload::{PartName, UploadToken};
use crate::content::{Content, upload};
use crate::extract::{Ctx, DeleteBody, Json, JsonOrMultipart, PageParams, PagedResponse, Path, Query, ResourceParams};
use crate::model::enums::{AvatarStyle, ResourceProperty, ResourceType, UserRank};
use crate::model::user::NewUser;
use crate::resource::user::{Field, UserInfo, Visibility};
use crate::schema::{database_statistics, user};
use crate::search::Builder;
use crate::search::user::QueryBuilder;
use crate::string::{SecretString, SmallString, lower};
use crate::time::DateTime;
use crate::{api, filesystem, update};
use axum::extract::DefaultBodyLimit;
use diesel::dsl::exists;
use diesel::{ExpressionMethods, Insertable, OptionalExtension, QueryDsl, RunQueryDsl};
use serde::Deserialize;
use url::Url;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

pub fn routes(upload_limit: DefaultBodyLimit) -> OpenApiRouter<AppState> {
    let upload_capable_routes = OpenApiRouter::new()
        .routes(routes!(create))
        .routes(routes!(update))
        .route_layer(upload_limit);
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(get, delete))
        .merge(upload_capable_routes)
}

/// Searches for users.
///
/// **Anonymous tokens**
///
/// Same as `name` token.
///
/// **Named tokens**
///
/// | Key                                                              | Description                                     |
/// | ---------------------------------------------------------------- | ----------------------------------------------- |
/// | `name`                                                           | having given name (accepts wildcards)           |
/// | `creation-date`, `creation-time`                                 | registered at given date                        |
/// | `last-login-date`, `last-login-time`, `login-date`, `login-time` | whose most recent login date matches given date |
///
/// **Sort style tokens**
///
/// | Value                                                            | Description             |
/// | ---------------------------------------------------------------- | ----------------------- |
/// | `random`                                                         | as random as it can get |
/// | `name`                                                           | A to Z                  |
/// | `creation-date`, `creation-time`                                 | newest to oldest        |
/// | `last-login-date`, `last-login-time`, `login-date`, `login-time` | recently active first   |
///
/// **Special tokens**
///
/// None.
#[utoipa::path(
    get,
    path = "/users",
    tag = USER_TAG,
    params(ResourceParams, PageParams),
    responses(
        (status = 200, body = PagedResponse<UserInfo>),
        (status = 403, description = "Privileges are too low"),
    ),
)]
pub async fn list(
    Ctx(ctx, connection_pool): Ctx,
    Query(resource): Query<ResourceParams<Field>>,
    Query(page): Query<PageParams>,
) -> ApiResult<Json<PagedResponse<UserInfo>>> {
    ctx.verify_privilege(Action::UserView)?;
    ctx.verify_privilege(Action::UserList)?;

    let offset = page.offset.unwrap_or(0);
    let limit = page.limit();
    connection_pool
        .transaction(move |conn| {
            let mut query_builder = QueryBuilder::new(&ctx, resource.criteria())?;
            query_builder.set_offset_and_limit(offset, limit);

            let (total, selected_users) = query_builder.list(conn)?;
            Ok::<_, ApiError>(Json(PagedResponse {
                query: resource.query,
                offset,
                limit,
                total,
                results: UserInfo::new_batch_from_ids(
                    conn,
                    &ctx.config,
                    &selected_users,
                    resource.fields,
                    Visibility::new(&ctx),
                )?,
            }))
        })
        .await
}

/// Retrieves information about an existing user.
#[utoipa::path(
    get,
    path = "/user/{name}",
    tag = USER_TAG,
    params(
        ("name" = String, Path, description = "Username"),
        ResourceParams,
    ),
    responses(
        (status = 200, body = UserInfo),
        (status = 403, description = "Privileges are too low"),
        (status = 404, description = "User does not exist"),
    ),
)]
pub async fn get(
    Ctx(ctx, connection_pool): Ctx,
    Path(username): Path<SmallString>,
    Query(params): Query<ResourceParams<Field>>,
) -> ApiResult<Json<UserInfo>> {
    connection_pool
        .transaction(move |conn| {
            let user_id = user::table
                .select(user::id)
                .filter(user::name.eq(username))
                .first(conn)
                .optional()?
                .ok_or(ApiError::NotFound(ResourceType::User))?;

            let viewing_self = ctx.client.id == Some(user_id);
            if !viewing_self {
                ctx.verify_privilege(Action::UserView)?;
            }

            UserInfo::new_from_id(conn, &ctx.config, user_id, params.fields, Visibility::new(&ctx))
                .map(Json)
                .map_err(ApiError::from)
        })
        .await
}

/// Request body for creating a user.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserCreateBody {
    /// Username. Must match `user_name_regex` from server's configuration.
    pub name: SmallString,
    /// Password. Must match `password_regex` from server's configuration.
    pub password: SecretString,
    /// Email address.
    pub email: Option<SecretString>,
    /// User rank. Defaults to `default_rank` from server's configuration.
    pub rank: Option<UserRank>,
    /// Avatar style.
    pub avatar_style: Option<AvatarStyle>,
    /// Token referencing previously uploaded avatar.
    #[schema(value_type = Option<String>)]
    pub avatar_token: Option<UploadToken>,
    /// URL to fetch avatar from.
    pub avatar_url: Option<Url>,
}

/// Creates a new user using specified parameters.
///
/// Names and passwords must match `user_name_regex` and `password_regex` from
/// server's configuration, respectively. Email address, rank and avatar fields
/// are optional. Avatar style can be either `gravatar` or `manual`. `manual`
/// avatar style requires client to pass also `avatar` file - see
/// [file uploads](#Upload) for details. If the rank is empty and the
/// user happens to be the first user ever created, become an administrator,
/// whereas subsequent users will be given the rank indicated by `default_rank`
/// in the server's configuration.
#[utoipa::path(
    post,
    path = "/users",
    tag = USER_TAG,
    params(ResourceParams),
    request_body(
        content(
            (UserCreateBody = "application/json"),
            (Multipart<UserCreateBody> = "multipart/form-data"),
        )
    ),
    responses(
        (status = 200, body = UserInfo),
        (status = 400, description = "Avatar is missing for manual avatar style"),
        (status = 403, description = "Privileges are too low"),
        (status = 403, description = "Trying to set rank higher than own rank"),
        (status = 409, description = "A user with such name already exists"),
        (status = 422, description = "User name is missing or invalid"),
        (status = 422, description = "Password is missing or invalid"),
        (status = 422, description = "Email is invalid"),
        (status = 422, description = "Rank is invalid"),
    ),
)]
pub async fn create(
    ctx: Ctx,
    Query(params): Query<ResourceParams<Field>>,
    body: JsonOrMultipart<UserCreateBody>,
) -> ApiResult<Json<UserInfo>> {
    match body {
        JsonOrMultipart::Json(payload) => create_impl(ctx, params, payload).await,
        JsonOrMultipart::Multipart(payload) => {
            let decoded_body = upload::extract(&ctx.config, payload, [PartName::Avatar]).await?;
            let metadata = decoded_body.metadata.ok_or(ApiError::MissingMetadata)?;
            let mut new_user: UserCreateBody = serde_json::from_slice(&metadata)?;
            if let [Some(avatar_token)] = decoded_body.files {
                new_user.avatar_token = Some(avatar_token);
                create_impl(ctx, params, new_user).await
            } else {
                Err(ApiError::MissingFormData)
            }
        }
    }
}

/// Request body for updating a user.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserUpdateBody {
    /// Resource version. See [versioning](#Versioning).
    pub version: DateTime,
    /// New username. Must match `user_name_regex` from server's configuration.
    pub name: Option<SmallString>,
    /// New password. Must match `password_regex` from server's configuration.
    pub password: Option<SecretString>,
    /// Email address. Set to null to remove.
    #[schema(nullable)]
    #[serde(default, deserialize_with = "api::deserialize_some")]
    pub email: Option<Option<SecretString>>,
    /// User rank.
    pub rank: Option<UserRank>,
    /// Avatar style.
    pub avatar_style: Option<AvatarStyle>,
    /// Token referencing previously uploaded avatar.
    #[schema(value_type = Option<String>)]
    pub avatar_token: Option<UploadToken>,
    /// URL to fetch avatar from.
    pub avatar_url: Option<Url>,
}

/// Updates an existing user using specified parameters.
///
/// Names and passwords must match `user_name_regex` and `password_regex` from
/// server's configuration, respectively. Avatar style can be either `gravatar`
/// or `manual`. `manual` avatar style requires client to pass also `avatar`
/// file - see [file uploads](#Upload) for details. All fields except
/// `version` are optional - update concerns only provided fields. To update
/// last login time, see [authentication](#Authentication).
#[utoipa::path(
    put,
    path = "/user/{name}",
    tag = USER_TAG,
    params(
        ("name" = String, Path, description = "Username"),
        ResourceParams,
    ),
    request_body(
        content(
            (UserUpdateBody = "application/json"),
            (Multipart<UserUpdateBody> = "multipart/form-data"),
        )
    ),
    responses(
        (status = 200, body = UserInfo),
        (status = 400, description = "Avatar is missing for manual avatar style"),
        (status = 403, description = "Privileges are too low"),
        (status = 403, description = "Trying to set rank higher than own rank"),
        (status = 404, description = "User does not exist"),
        (status = 409, description = "Version is outdated"),
        (status = 409, description = "A user with new name already exists"),
        (status = 422, description = "User name is invalid"),
        (status = 422, description = "Password is invalid"),
        (status = 422, description = "Email is invalid"),
        (status = 422, description = "Rank is invalid"),
    ),
)]
pub async fn update(
    ctx: Ctx,
    Path(username): Path<SmallString>,
    Query(params): Query<ResourceParams<Field>>,
    body: JsonOrMultipart<UserUpdateBody>,
) -> ApiResult<Json<UserInfo>> {
    ctx.verify_privilege(Action::UserView)?;

    match body {
        JsonOrMultipart::Json(payload) => update_impl(ctx, username, params, payload).await,
        JsonOrMultipart::Multipart(payload) => {
            let decoded_body = upload::extract(&ctx.config, payload, [PartName::Avatar]).await?;
            let metadata = decoded_body.metadata.ok_or(ApiError::MissingMetadata)?;
            let mut user_update: UserUpdateBody = serde_json::from_slice(&metadata)?;
            if let [Some(avatar_token)] = decoded_body.files {
                user_update.avatar_token = Some(avatar_token);
                update_impl(ctx, username, params, user_update).await
            } else {
                Err(ApiError::MissingFormData)
            }
        }
    }
}

/// Deletes existing user.
#[utoipa::path(
    delete,
    path = "/user/{name}",
    tag = USER_TAG,
    params(
        ("name" = String, Path, description = "Username"),
    ),
    request_body = DeleteBody,
    responses(
        (status = 200, body = Object),
        (status = 403, description = "Privileges are too low"),
        (status = 404, description = "User does not exist"),
        (status = 409, description = "Version is outdated"),
    ),
)]
pub async fn delete(
    Ctx(ctx, connection_pool): Ctx,
    Path(username): Path<SmallString>,
    Json(client_version): Json<DeleteBody>,
) -> ApiResult<Json<()>> {
    ctx.verify_privilege(Action::UserDeleteSelf)?;

    connection_pool
        .transaction(move |conn| {
            let (user_id, user_version, target_rank) = user::table
                .select((user::id, user::last_edit_time, user::rank))
                .filter(user::name.eq(username))
                .first(conn)
                .optional()?
                .ok_or(ApiError::NotFound(ResourceType::User))?;

            if ctx.client.id != Some(user_id) {
                ctx.verify_privilege(Action::UserDeleteAny)?;
                api::verify_rank(ctx.client, target_rank)?;
            }
            api::verify_version(user_version, *client_version)?;

            diesel::delete(user::table.find(user_id)).execute(conn)?;
            Ok::<_, ApiError>(Json(()))
        })
        .await
}

#[allow(dead_code)]
#[derive(ToSchema)]
struct Multipart<T> {
    /// JSON metadata (same structure as JSON request body).
    metadata: T,
    /// Avatar file.
    #[schema(format = Binary)]
    avatar: Option<String>,
}

async fn create_impl(ctx: Ctx, params: ResourceParams<Field>, body: UserCreateBody) -> ApiResult<Json<UserInfo>> {
    ctx.verify_privilege(Action::UserCreateSelf)?;

    let creating_self = ctx.client.is_anon();
    if !creating_self {
        ctx.verify_privilege(Action::UserCreateAny)?;
    }

    if body.rank == Some(UserRank::Anonymous) {
        return Err(ApiError::InvalidUserRank);
    }

    if let Some(rank) = body.rank
        && rank > ctx.config.public_info.default_user_rank
    {
        api::verify_rank(ctx.client, rank)?;
    }

    api::verify_matches_regex(&ctx.config, &body.name, RegexType::Username)?;
    api::verify_matches_regex(&ctx.config, body.password.read(), RegexType::Password)?;
    api::verify_valid_email(body.email.as_ref().map(SecretString::read))?;

    let (hash, salt) = password::hash_password(&ctx.config, &body.password)?;

    let avatar_style = body.avatar_style.unwrap_or_default();
    let custom_avatar = match Content::new(body.avatar_token, body.avatar_url) {
        Some(content) => Some(content.thumbnail(ctx.clone(), ThumbnailType::Avatar).await?),
        None if avatar_style == AvatarStyle::Manual => {
            return Err(ApiError::MissingContent(ResourceType::User));
        }
        None => None,
    };

    let Ctx(ctx, connection_pool) = ctx;
    let user_id = connection_pool
        .transaction({
            let ctx = ctx.clone();
            move |conn| {
                let name_exists: bool =
                    diesel::select(exists(user::table.select(user::id).filter(user::name.eq(&body.name))))
                        .first(conn)?;
                if name_exists {
                    return Err(ApiError::AlreadyExists(ResourceProperty::UserName));
                }

                let user_count: i64 = database_statistics::table
                    .select(database_statistics::user_count)
                    .first(conn)?;
                let rank = if user_count > 0 {
                    body.rank.unwrap_or(ctx.config.public_info.default_user_rank)
                } else {
                    UserRank::Administrator
                };

                let (user_id, lowercase_name): (_, SmallString) = NewUser {
                    name: &body.name,
                    password_hash: hash.read(),
                    password_salt: salt.as_str(),
                    email: body.email.as_ref().map(SecretString::read),
                    rank,
                    avatar_style,
                }
                .insert_into(user::table)
                .returning((user::id, lower(user::name)))
                .on_conflict(user::email)
                .do_nothing()
                .get_result(conn)
                .optional()?
                .ok_or(ApiError::AlreadyExists(ResourceProperty::UserEmail))?;

                if let Some(avatar) = custom_avatar {
                    ctx.verify_privilege(Action::UserEditSelfAvatar)?;
                    if !creating_self {
                        ctx.verify_privilege(Action::UserEditAnyAvatar)?;
                    }

                    update::user::avatar(conn, &ctx.config, user_id, &lowercase_name, avatar)?;
                }

                Ok::<_, ApiError>(user_id)
            }
        })
        .await?;
    connection_pool
        .transaction(move |conn| {
            UserInfo::new_from_id(conn, &ctx.config, user_id, params.fields, Visibility::owner(user_id))
        })
        .await
        .map(Json)
}

async fn update_impl(
    ctx: Ctx,
    username: SmallString,
    params: ResourceParams<Field>,
    body: UserUpdateBody,
) -> ApiResult<Json<UserInfo>> {
    let custom_avatar = match Content::new(body.avatar_token, body.avatar_url) {
        Some(content) => Some(content.thumbnail(ctx.clone(), ThumbnailType::Avatar).await?),
        None if body.avatar_style == Some(AvatarStyle::Manual) => {
            return Err(ApiError::MissingContent(ResourceType::User));
        }
        None => None,
    };

    let Ctx(ctx, connection_pool) = ctx;
    let user_id = connection_pool
        .transaction({
            let ctx = ctx.clone();
            move |conn| {
                let (user_id, lowercase_name, user_version, target_rank): (_, SmallString, _, _) = user::table
                    .select((user::id, lower(user::name), user::last_edit_time, user::rank))
                    .filter(user::name.eq(&username))
                    .first(conn)
                    .optional()?
                    .ok_or(ApiError::NotFound(ResourceType::User))?;
                api::verify_version(user_version, body.version)?;

                let editing_self = ctx.client.id == Some(user_id);
                if !editing_self {
                    api::verify_rank(ctx.client, target_rank)?;
                }

                if let Some(password) = body.password {
                    ctx.verify_privilege(Action::UserEditSelfPass)?;
                    if !editing_self {
                        ctx.verify_privilege(Action::UserEditAnyPass)?;
                    }
                    api::verify_matches_regex(&ctx.config, password.read(), RegexType::Password)?;

                    let (hash, salt) = password::hash_password(&ctx.config, &password)?;
                    diesel::update(user::table.find(user_id))
                        .set((user::password_salt.eq(salt.as_str()), user::password_hash.eq(hash)))
                        .execute(conn)?;
                    session::revoke_all(conn, user_id)?;
                }
                if let Some(email) = body.email {
                    ctx.verify_privilege(Action::UserEditSelfEmail)?;
                    if !editing_self {
                        ctx.verify_privilege(Action::UserEditAnyEmail)?;
                    }
                    api::verify_valid_email(email.as_ref().map(SecretString::read))?;

                    let update_result = diesel::update(user::table.find(user_id))
                        .set(user::email.eq(email))
                        .execute(conn);
                    error::map_unique_violation(update_result, ResourceProperty::UserEmail)?;
                }
                if let Some(rank) = body.rank {
                    if rank == UserRank::Anonymous {
                        return Err(ApiError::InvalidUserRank);
                    }

                    ctx.verify_privilege(Action::UserEditSelfRank)?;
                    if !editing_self {
                        ctx.verify_privilege(Action::UserEditAnyRank)?;
                    }
                    api::verify_rank(ctx.client, rank)?;

                    diesel::update(user::table.find(user_id))
                        .set(user::rank.eq(rank))
                        .execute(conn)?;
                }
                if let Some(avatar_style) = body.avatar_style {
                    ctx.verify_privilege(Action::UserEditSelfAvatar)?;
                    if !editing_self {
                        ctx.verify_privilege(Action::UserEditAnyAvatar)?;
                    }

                    diesel::update(user::table.find(user_id))
                        .set(user::avatar_style.eq(avatar_style))
                        .execute(conn)?;
                }
                if let Some(avatar) = custom_avatar {
                    ctx.verify_privilege(Action::UserEditSelfAvatar)?;
                    if !editing_self {
                        ctx.verify_privilege(Action::UserEditAnyAvatar)?;
                    }

                    update::user::avatar(conn, &ctx.config, user_id, &lowercase_name, avatar)?;
                }
                if let Some(new_name) = body.name.as_deref() {
                    ctx.verify_privilege(Action::UserEditSelfName)?;
                    if !editing_self {
                        ctx.verify_privilege(Action::UserEditAnyName)?;
                    }
                    api::verify_matches_regex(&ctx.config, new_name, RegexType::Username)?;

                    // Update first to see if new name clashes with any existing names
                    let update_result = diesel::update(user::table.find(user_id))
                        .set(user::name.eq(new_name))
                        .returning(lower(user::name))
                        .get_result(conn);
                    let new_name_lowercase: SmallString =
                        error::map_unique_violation(update_result, ResourceProperty::UserName)?;

                    let old_custom_avatar_path = ctx.config.custom_avatar_path(&lowercase_name);
                    if old_custom_avatar_path.try_exists()? {
                        let new_custom_avatar_path = ctx.config.custom_avatar_path(&new_name_lowercase);
                        filesystem::move_file(&old_custom_avatar_path, &new_custom_avatar_path)?;
                    }
                }
                update::user::last_edit_time(conn, user_id)
                    .map(|()| user_id)
                    .map_err(ApiError::from)
            }
        })
        .await?;
    connection_pool
        .transaction(move |conn| {
            UserInfo::new_from_id(conn, &ctx.config, user_id, params.fields, Visibility::new(&ctx))
        })
        .await
        .map(Json)
}

#[cfg(test)]
mod test {
    use super::{Field, UserUpdateBody, update_impl};
    use crate::api::error::ApiResult;
    use crate::auth::{Client, session};
    use crate::model::enums::{ResourceType, SessionKind, UserRank};
    use crate::model::user::User;
    use crate::schema::{database_statistics, user, user_session, user_statistics};
    use crate::search::user::Token;
    use crate::string::{SecretString, SmallString};
    use crate::test::*;
    use crate::time::DateTime;
    use diesel::dsl::exists;
    use diesel::{ExpressionMethods, PgConnection, QueryDsl, QueryResult, RunQueryDsl, SelectableHelper};
    use serial_test::{parallel, serial};
    use strum::IntoEnumIterator;

    // Exclude fields that involve creation_time or last_edit_time
    const FIELDS: &str = "&fields=name,email,rank,avatarStyle,avatarUrl,commentCount,uploadedPostCount,likedPostCount,dislikedPostCount,favoritePostCount";

    #[tokio::test]
    #[parallel]
    async fn list() -> ApiResult<()> {
        const QUERY: &str = "GET /users/?query";
        const PARAMS: &str = "-sort:name&limit=40&fields=name";
        verify_response(&format!("{QUERY}=-sort:name&limit=40{FIELDS}"), "user/list/typical").await?;

        let filter_table = crate::search::user::filter_table();
        for token in Token::iter() {
            let filter = filter_table[token];
            let (sign, filter) = if filter.starts_with('-') {
                filter.split_at(1)
            } else {
                ("", filter)
            };
            let query = format!("{QUERY}={sign}{token}:{filter} {PARAMS}");
            let path = format!("user/list/{token}_filtered");
            verify_response(&query, &path).await?;

            let query = format!("{QUERY}=sort:{token} {PARAMS}");
            let path = format!("user/list/{token}_sorted");
            verify_response(&query, &path).await?;
        }
        Ok(())
    }

    #[tokio::test]
    #[parallel]
    async fn get() -> ApiResult<()> {
        const NAME: &str = "regular_user";
        let get_last_edit_time = |conn: &mut PgConnection| -> QueryResult<DateTime> {
            user::table
                .select(user::last_edit_time)
                .filter(user::name.eq(NAME))
                .first(conn)
        };

        let mut conn = get_connection()?;
        let last_edit_time = get_last_edit_time(&mut conn)?;

        verify_response(&format!("GET /user/{NAME}/?{FIELDS}"), "user/get/typical").await?;
        verify_response_with_user(UserRank::Regular, &format!("GET /user/{NAME}/?{FIELDS}"), "user/get/self").await?;
        verify_response_with_user(
            UserRank::Regular,
            &format!("GET /user/power_user/?{FIELDS}"),
            "user/get/email_hidden",
        )
        .await?;
        verify_response_with_user(
            UserRank::Moderator,
            &format!("GET /user/power_user/?{FIELDS}"),
            "user/get/email_lower_rank",
        )
        .await?;
        verify_response_with_user(
            UserRank::Moderator,
            &format!("GET /user/administrator/?{FIELDS}"),
            "user/get/email_higher_rank",
        )
        .await?;

        let new_last_edit_time = get_last_edit_time(&mut conn)?;
        assert_eq!(new_last_edit_time, last_edit_time);
        Ok(())
    }

    #[tokio::test]
    #[serial]
    async fn create() -> ApiResult<()> {
        let get_user_count = |conn: &mut PgConnection| -> QueryResult<i64> {
            database_statistics::table
                .select(database_statistics::user_count)
                .first(conn)
        };

        let mut conn = get_connection()?;
        let user_count = get_user_count(&mut conn)?;

        verify_response(&format!("POST /users/?{FIELDS}"), "user/create/typical").await?;

        let (user_id, name): (i64, String) = user::table
            .select((user::id, user::name))
            .order(user::id.desc())
            .first(&mut conn)?;

        let new_user_count = get_user_count(&mut conn)?;
        assert_eq!(new_user_count, user_count + 1);

        verify_response(&format!("DELETE /user/{name}"), "user/delete/typical").await?;

        let new_user_count = get_user_count(&mut conn)?;
        let has_user: bool = diesel::select(exists(user::table.find(user_id))).first(&mut conn)?;
        assert_eq!(new_user_count, user_count);
        assert!(!has_user);
        Ok(())
    }

    #[tokio::test]
    #[serial]
    async fn update() -> ApiResult<()> {
        const NAME: &str = "moderator";

        let mut conn = get_connection()?;
        let user_id: i64 = user::table
            .select(user::id)
            .filter(user::name.eq(NAME))
            .first(&mut conn)?;

        let get_user_info = |conn: &mut PgConnection| -> QueryResult<(User, i64, i64, i64)> {
            user::table
                .find(user_id)
                .inner_join(user_statistics::table)
                .select((
                    User::as_select(),
                    user_statistics::comment_count,
                    user_statistics::favorite_count,
                    user_statistics::upload_count,
                ))
                .first(conn)
        };

        let (user, comment_count, favorite_count, upload_count) = get_user_info(&mut conn)?;

        verify_response(&format!("PUT /user/{NAME}/?{FIELDS}"), "user/edit/typical").await?;

        let (new_user, new_comment_count, new_favorite_count, new_upload_count) = get_user_info(&mut conn)?;
        assert_eq!(new_user.id, user.id);
        assert_ne!(new_user.name, user.name);
        assert_eq!(new_user.password_hash, user.password_hash);
        assert_eq!(new_user.password_salt, user.password_salt);
        assert_ne!(new_user.email, user.email);
        assert_ne!(new_user.rank, user.rank);
        assert_eq!(new_user.avatar_style, user.avatar_style);
        assert_eq!(new_user.creation_time, user.creation_time);
        assert_eq!(new_user.last_login_time, user.last_login_time);
        assert!(new_user.last_edit_time > user.last_edit_time);
        assert_eq!(new_comment_count, comment_count);
        assert_eq!(new_favorite_count, favorite_count);
        assert_eq!(new_upload_count, upload_count);

        let new_name = &new_user.name;
        verify_response(&format!("PUT /user/{new_name}/?{FIELDS}"), "user/edit/restore").await?;

        let (new_user, new_comment_count, new_favorite_count, new_upload_count) = get_user_info(&mut conn)?;
        assert_eq!(new_user.id, user.id);
        assert_eq!(new_user.name, user.name);
        assert_eq!(new_user.password_hash, user.password_hash);
        assert_eq!(new_user.password_salt, user.password_salt);
        assert_eq!(new_user.email, user.email);
        assert_eq!(new_user.rank, user.rank);
        assert_eq!(new_user.avatar_style, user.avatar_style);
        assert_eq!(new_user.creation_time, user.creation_time);
        assert_eq!(new_user.last_login_time, user.last_login_time);
        assert!(new_user.last_edit_time > user.last_edit_time);
        assert_eq!(new_comment_count, comment_count);
        assert_eq!(new_favorite_count, favorite_count);
        assert_eq!(new_upload_count, upload_count);
        Ok(())
    }

    #[tokio::test]
    #[serial]
    async fn password_change_revokes_sessions() -> ApiResult<()> {
        const NAME: &str = "power_user";

        let state = get_state();
        let mut conn = get_connection()?;
        let (user_id, rank, password_hash, password_salt, version): (i64, UserRank, String, String, DateTime) =
            user::table
                .select((user::id, user::rank, user::password_hash, user::password_salt, user::last_edit_time))
                .filter(user::name.eq(NAME))
                .first(&mut conn)?;
        let session_count = |conn: &mut PgConnection| -> QueryResult<i64> {
            user_session::table
                .filter(user_session::user_id.eq(user_id))
                .count()
                .get_result(conn)
        };

        let initial_session_count = session_count(&mut conn)?;
        session::create(&mut conn, user_id, SessionKind::Transient)?;
        session::create(&mut conn, user_id, SessionKind::Persistent)?;
        assert_eq!(session_count(&mut conn)?, initial_session_count + 2);

        let body = UserUpdateBody {
            version,
            name: None,
            password: Some(SecretString::from("password_change")),
            email: None,
            rank: None,
            avatar_style: None,
            avatar_token: None,
            avatar_url: None,
        };
        let ctx = state.make_context(Client::new(Some(user_id), rank), None);
        update_impl(ctx, SmallString::from(NAME), [Field::Name].into(), body).await?;
        assert_eq!(session_count(&mut conn)?, 0);

        // Restore original password and API session
        diesel::update(user::table.find(user_id))
            .set((user::password_hash.eq(password_hash), user::password_salt.eq(password_salt)))
            .execute(&mut conn)?;
        create_test_sessions(&mut conn)?;
        Ok(())
    }

    #[tokio::test]
    #[parallel]
    async fn error() -> ApiResult<()> {
        verify_response("GET /user/fake_user", "user/get/nonexistent").await?;
        verify_response("PUT /user/fake_user", "user/edit/nonexistent").await?;
        verify_response("DELETE /user/fake_user", "user/delete/nonexistent").await?;

        simulate_upload("gradient.png", "image.png")?;
        verify_response("POST /users", "user/create/anonymous").await?;
        verify_response("POST /users", "user/create/name_clash").await?;
        verify_response("POST /users", "user/create/email_clash").await?;
        verify_response("POST /users", "user/create/invalid_name").await?;
        verify_response("POST /users", "user/create/invalid_rank").await?;
        verify_response("POST /users", "user/create/invalid_email").await?;
        verify_response("POST /users", "user/create/invalid_password").await?;
        verify_response("POST /users", "user/create/invalid_avatar_token").await?;
        verify_response("POST /users", "user/create/missing_custom_avatar").await?;
        verify_response("POST /users", "user/create/avatar_too_wide").await?;
        verify_response("POST /users", "user/create/avatar_too_tall").await?;
        verify_response("POST /users", "user/create/avatar_too_large").await?;

        verify_response("PUT /user/regular_user", "user/edit/anonymous").await?;
        verify_response("PUT /user/regular_user", "user/edit/name_clash").await?;
        verify_response("PUT /user/regular_user", "user/edit/email_clash").await?;
        verify_response("PUT /user/regular_user", "user/edit/invalid_name").await?;
        verify_response("PUT /user/regular_user", "user/edit/invalid_rank").await?;
        verify_response("PUT /user/regular_user", "user/edit/invalid_email").await?;
        verify_response("PUT /user/regular_user", "user/edit/invalid_password").await?;
        verify_response("PUT /user/regular_user", "user/edit/invalid_avatar_token").await?;
        verify_response("PUT /user/regular_user", "user/edit/missing_custom_avatar").await?;
        verify_response("PUT /user/regular_user", "user/edit/avatar_too_wide").await?;
        verify_response("PUT /user/regular_user", "user/edit/avatar_too_tall").await?;
        verify_response("PUT /user/regular_user", "user/edit/avatar_too_large").await?;

        // Check user can't create or promote another user to higher rank
        verify_response_with_user(UserRank::Regular, "POST /users", "user/create/higher_rank").await?;
        verify_response_with_user(UserRank::Regular, "PUT /user/restricted_user", "user/edit/higher_rank").await?;

        reset_sequence(ResourceType::User)
    }

    #[tokio::test]
    #[parallel]
    async fn unauthorized() -> ApiResult<()> {
        const USER: UserRank = UserRank::Regular;
        const SELF: &str = "regular_user";
        const OTHER: &str = "restricted_user";

        verify_response_with_user(USER, "GET /users?limit=1", "user/list/unauthorized").await?;
        verify_response_with_user(USER, &format!("GET /user/{OTHER}"), "user/get/unauthorized").await?;
        verify_response_with_user(UserRank::Anonymous, "POST /users", "user/create/self_unauthorized").await?;
        verify_response_with_user(USER, "POST /users", "user/create/any_unauthorized").await?;
        verify_response_with_user(USER, &format!("PUT /user/{SELF}"), "user/edit/own_name_unauthorized").await?;
        verify_response_with_user(USER, &format!("PUT /user/{SELF}"), "user/edit/own_password_unauthorized").await?;
        verify_response_with_user(USER, &format!("PUT /user/{SELF}"), "user/edit/own_email_unauthorized").await?;
        verify_response_with_user(USER, &format!("PUT /user/{SELF}"), "user/edit/own_avatar_unauthorized").await?;
        verify_response_with_user(USER, &format!("PUT /user/{SELF}"), "user/edit/own_rank_unauthorized").await?;
        verify_response_with_user(USER, &format!("PUT /user/{OTHER}"), "user/edit/any_name_unauthorized").await?;
        verify_response_with_user(USER, &format!("PUT /user/{OTHER}"), "user/edit/any_password_unauthorized").await?;
        verify_response_with_user(USER, &format!("PUT /user/{OTHER}"), "user/edit/any_email_unauthorized").await?;
        verify_response_with_user(USER, &format!("PUT /user/{OTHER}"), "user/edit/any_avatar_unauthorized").await?;
        verify_response_with_user(USER, &format!("PUT /user/{OTHER}"), "user/edit/any_rank_unauthorized").await?;
        verify_response_with_user(USER, &format!("DELETE /user/{SELF}"), "user/delete/self_unauthorized").await?;
        verify_response_with_user(USER, &format!("DELETE /user/{OTHER}"), "user/delete/any_unauthorized").await?;

        // Ensure users can't get around lack of view privileges via other actions
        verify_response_with_user(USER, "GET /users?limit=1", "user/list/view_unauthorized").await?;
        verify_response_with_user(USER, &format!("PUT /user/{OTHER}"), "user/edit/view_unauthorized").await?;

        // Ensure users can't download files from web without authorization
        verify_response_with_user(USER, "POST /users", "user/create/download_avatar_unauthorized").await?;
        verify_response_with_user(USER, &format!("PUT /user/{OTHER}"), "user/edit/download_avatar_unauthorized").await
    }

    #[tokio::test]
    #[serial]
    async fn percent_encoding_edge_cases() -> ApiResult<()> {
        // Create a user that requires percent encoding on avatar path
        simulate_upload("1_pixel.png", "avatar.png")?;
        verify_response(&format!("POST /users?{FIELDS}"), "user/create/encoded_name").await?;

        // Create another user whose name is the percent-encoding of the previous user
        simulate_upload("1_pixel.png", "avatar.png")?;
        verify_response(&format!("POST /users?{FIELDS}"), "user/create/double_encoded_name").await?;

        reset_database();
        Ok(())
    }

    #[tokio::test]
    #[parallel]
    async fn malicious_token() -> ApiResult<()> {
        // Place a file outside of the temporary uploads directory
        simulate_upload("1_pixel.png", "../upload.png")?;

        // Test responses that attempt to access file outside temporary uploads directory
        verify_response("POST /users", "user/create/malicious_avatar_token").await?;
        verify_response("PUT /user/regular_user", "user/edit/malicious_avatar_token").await
    }

    #[tokio::test]
    #[serial]
    async fn malicious_username() -> ApiResult<()> {
        // Place a file outside of the temporary uploads directory
        simulate_upload("1_pixel.png", "../upload.png")?;

        // Test usernames that attempt to access file outside temporary uploads directory
        simulate_upload("1_pixel.png", "actual_avatar.png")?;
        verify_response("POST /users?fields=name,avatarUrl", "user/create/malicious_username").await?;
        simulate_upload("1_pixel.png", "actual_avatar.png")?;
        verify_response("PUT /user/regular_user?fields=name,avatarUrl", "user/edit/malicious_username").await?;

        reset_database();
        Ok(())
    }
}
