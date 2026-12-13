use crate::api;
use crate::api::doc::USER_TOKEN_TAG;
use crate::api::error::{self, ApiError, ApiResult};
use crate::app::{AppState, Context};
use crate::auth::session;
use crate::config::Action;
use crate::content::hash::Checksum;
use crate::extract::{Ctx, Json, Path, Query, ResourceParams, UnpagedResponse};
use crate::model::enums::{ResourceProperty, ResourceType, SessionKind};
use crate::model::user::UserSession;
use crate::resource::user_token::{Field, UserTokenInfo};
use crate::schema::{user, user_session};
use crate::string::SmallString;
use crate::time::DateTime;
use diesel::{ExpressionMethods, OptionalExtension, PgConnection, QueryDsl, RunQueryDsl, SelectableHelper};
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(create))
        .routes(routes!(delete))
}

/// Lists the API tokens of the given user.
///
/// The token values themselves are not included and are only returned when a token is created.
#[utoipa::path(
    get,
    path = "/user-tokens/{username}",
    tag = USER_TOKEN_TAG,
    params(
        ("username" = String, Path, description = "Username"),
        ResourceParams,
    ),
    responses(
        (status = 200, body = UnpagedResponse<UserTokenInfo>),
        (status = 403, description = "Privileges are too low"),
        (status = 404, description = "User does not exist"),
    ),
)]
pub async fn list(
    Ctx(ctx, connection_pool): Ctx,
    Path(username): Path<SmallString>,
    Query(params): Query<ResourceParams<Field>>,
) -> ApiResult<Json<UnpagedResponse<UserTokenInfo>>> {
    ctx.verify_privilege(Action::UserTokenListSelf)?;

    connection_pool
        .transaction(move |conn| {
            let user_id = verify_target(conn, &ctx, &username, Action::UserTokenListAny)?;

            session::delete_expired(conn)?;
            let results = user_session::table
                .select(UserSession::as_select())
                .filter(user_session::user_id.eq(user_id))
                .filter(user_session::kind.eq(SessionKind::Api))
                .order(user_session::creation_time.desc())
                .load(conn)?
                .into_iter()
                .map(|session| UserTokenInfo::new(session, None, params.fields))
                .collect();
            Ok::<_, ApiError>(Json(UnpagedResponse { results }))
        })
        .await
}

/// Request body for creating an API token.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserTokenCreateBody {
    /// Name of the token. Must be unique among the user's tokens and at most 64 characters long.
    pub name: String,
    /// Optional expiration time for the token. Must be in the future. The token never expires if not present.
    pub expiration_time: Option<DateTime>,
}

/// Creates a new API token for the given user.
///
/// The token is only returned in this response and cannot be retrieved later.
#[utoipa::path(
    post,
    path = "/user-token/{username}",
    tag = USER_TOKEN_TAG,
    params(
        ("username" = String, Path, description = "Username"),
        ResourceParams,
    ),
    request_body = UserTokenCreateBody,
    responses(
        (status = 200, body = UserTokenInfo),
        (status = 400, description = "Name is empty or longer than 64 characters"),
        (status = 400, description = "Expiration time is not in the future"),
        (status = 403, description = "Privileges are too low"),
        (status = 404, description = "User does not exist"),
        (status = 409, description = "A token with such name already exists"),
    ),
)]
pub async fn create(
    Ctx(ctx, connection_pool): Ctx,
    Path(username): Path<SmallString>,
    Query(params): Query<ResourceParams<Field>>,
    Json(body): Json<UserTokenCreateBody>,
) -> ApiResult<Json<UserTokenInfo>> {
    ctx.verify_privilege(Action::UserTokenCreateSelf)?;

    let name = body.name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_LENGTH {
        return Err(ApiError::InvalidTokenName);
    }
    if body.expiration_time.is_some_and(|time| time <= DateTime::now()) {
        return Err(ApiError::InvalidExpirationTime);
    }
    let name = name.to_owned();

    connection_pool
        .transaction(move |conn| {
            let user_id = verify_target(conn, &ctx, &username, Action::UserTokenCreateAny)?;

            let token = session::create_api(conn, user_id, &name, body.expiration_time);
            let token = error::map_unique_violation(token, ResourceProperty::UserTokenName)?;
            let session = user_session::table
                .find(session::id(&token))
                .select(UserSession::as_select())
                .first(conn)?;
            Ok::<_, ApiError>(Json(UserTokenInfo::new(session, Some(token), params.fields)))
        })
        .await
}

/// Revokes an API token of the given user.
#[utoipa::path(
    delete,
    path = "/user-token/{username}/{id}",
    tag = USER_TOKEN_TAG,
    params(
        ("username" = String, Path, description = "Username"),
        ("id" = String, Path, description = "Token ID"),
    ),
    request_body = Object,
    responses(
        (status = 200, body = Object),
        (status = 403, description = "Privileges are too low"),
        (status = 404, description = "User does not exist"),
        (status = 404, description = "Token ID is malformed"),
    ),
)]
pub async fn delete(
    Ctx(ctx, connection_pool): Ctx,
    Path((username, id)): Path<(SmallString, String)>,
) -> ApiResult<Json<()>> {
    ctx.verify_privilege(Action::UserTokenDeleteSelf)?;

    let id: Checksum = id.parse().ok().ok_or(ApiError::NotFound(ResourceType::UserToken))?;
    connection_pool
        .transaction(move |conn| {
            let user_id = verify_target(conn, &ctx, &username, Action::UserTokenDeleteAny)?;

            diesel::delete(
                user_session::table
                    .find(id)
                    .filter(user_session::user_id.eq(user_id))
                    .filter(user_session::kind.eq(SessionKind::Api)),
            )
            .execute(conn)?;
            Ok::<_, ApiError>(Json(()))
        })
        .await
}

const MAX_NAME_LENGTH: usize = 64;

fn verify_target(conn: &mut PgConnection, ctx: &Context, username: &str, any_action: Action) -> ApiResult<i64> {
    let (user_id, target_rank) = user::table
        .select((user::id, user::rank))
        .filter(user::name.eq(username))
        .first(conn)
        .optional()?
        .ok_or(ApiError::NotFound(ResourceType::User))?;
    if ctx.client.id != Some(user_id) {
        ctx.verify_privilege(any_action)?;
        api::verify_rank(ctx.client, target_rank)?;
    }
    Ok(user_id)
}

#[cfg(test)]
mod test {
    use crate::api::error::ApiResult;
    use crate::auth::session;
    use crate::content::hash::Checksum;
    use crate::model::enums::{SessionKind, UserRank};
    use crate::schema::{user, user_session};
    use crate::test::*;
    use diesel::dsl::exists;
    use diesel::{ExpressionMethods, QueryDsl, RunQueryDsl};
    use serial_test::{parallel, serial};

    // Exclude fields that involve id, token, creation_time, or last_usage_time
    const FIELDS: &str = "&fields=name,expirationTime";

    #[tokio::test]
    #[parallel]
    async fn list() -> ApiResult<()> {
        verify_response(&format!("GET /user-tokens/administrator/?{FIELDS}"), "user_token/list/typical").await
    }

    #[tokio::test]
    #[serial]
    async fn create() -> ApiResult<()> {
        const USER: &str = "restricted_user";
        verify_response(&format!("POST /user-token/{USER}/?{FIELDS}"), "user_token/create/typical").await?;
        verify_response(&format!("POST /user-token/{USER}"), "user_token/create/name_clash").await?;

        let mut conn = get_connection()?;
        let id: Checksum = user_session::table
            .inner_join(user::table)
            .select(user_session::id)
            .filter(user::name.eq(USER))
            .filter(user_session::kind.eq(SessionKind::Api))
            .order(user_session::creation_time.desc())
            .first(&mut conn)?;

        verify_response(&format!("DELETE /user-token/{USER}/{id}"), "user_token/delete/typical").await?;

        let has_token: bool = diesel::select(exists(user_session::table.find(id))).first(&mut conn)?;
        assert!(!has_token);
        Ok(())
    }

    #[tokio::test]
    #[parallel]
    async fn error() -> ApiResult<()> {
        let missing_id = session::id("missing_token");
        verify_response("GET /user-tokens/fake_user", "user_token/list/nonexistent_user").await?;
        verify_response("POST /user-token/fake_user", "user_token/create/nonexistent_user").await?;
        verify_response("POST /user-token/regular_user", "user_token/create/invalid_name").await?;
        verify_response("POST /user-token/regular_user", "user_token/create/past_expiration").await?;
        verify_response(&format!("DELETE /user-token/fake_user/{missing_id}"), "user_token/delete/nonexistent_user")
            .await?;
        verify_response("DELETE /user-token/regular_user/not_a_token", "user_token/delete/invalid_id").await
    }

    #[tokio::test]
    #[parallel]
    async fn unauthorized() -> ApiResult<()> {
        const USER: UserRank = UserRank::Regular;
        const SELF: &str = "regular_user";
        const OTHER: &str = "restricted_user";
        let missing_id = session::id("missing_token");

        verify_response_with_user(USER, &format!("GET /user-tokens/{SELF}"), "user_token/list/self_unauthorized")
            .await?;
        verify_response_with_user(USER, &format!("GET /user-tokens/{OTHER}"), "user_token/list/any_unauthorized")
            .await?;
        verify_response_with_user(USER, "GET /user-tokens/moderator", "user_token/list/higher_rank").await?;
        verify_response_with_user(USER, &format!("POST /user-token/{SELF}"), "user_token/create/self_unauthorized")
            .await?;
        verify_response_with_user(USER, &format!("POST /user-token/{OTHER}"), "user_token/create/any_unauthorized")
            .await?;
        verify_response_with_user(
            USER,
            &format!("DELETE /user-token/{SELF}/{missing_id}"),
            "user_token/delete/self_unauthorized",
        )
        .await?;
        verify_response_with_user(
            USER,
            &format!("DELETE /user-token/{OTHER}/{missing_id}"),
            "user_token/delete/any_unauthorized",
        )
        .await
    }
}
