use crate::api::doc::ApiDoc;
use crate::api::error::{ApiError, ApiResult};
use crate::app::{self, AppState};
use crate::auth::Client;
use crate::config::{Config, RegexType};
use crate::model::enums::UserRank;
use crate::string::SmallString;
use crate::time::DateTime;
use axum::extract::DefaultBodyLimit;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, StatusCode};
use serde::{Deserialize, Deserializer};
use std::time::Duration;
use tower_http::cors::{Any, CorsLayer};
use tower_http::timeout::RequestBodyTimeoutLayer;
use tower_http::trace::TraceLayer;
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;

pub mod comment;
pub mod context;
mod doc;
pub mod error;
pub mod info;
pub mod middleware;
pub mod password_reset;
pub mod pool;
pub mod pool_category;
pub mod post;
pub mod snapshot;
pub mod tag;
pub mod tag_category;
mod upload;
pub mod user;
pub mod user_token;

pub fn routes(state: AppState) -> OpenApiRouter {
    let max_upload_size = usize::try_from(state.config.limits.max_upload_size).unwrap_or(usize::MAX);
    let request_timeout = Duration::from_secs(state.config.limits.request_timeout_seconds);

    // Large uploads can take a while to receive, so these only time out if the client stops sending data
    let upload_routes = OpenApiRouter::new()
        .merge(post::upload_routes())
        .merge(upload::upload_routes())
        .merge(user::upload_routes())
        .route_layer((DefaultBodyLimit::max(max_upload_size), RequestBodyTimeoutLayer::new(request_timeout)));

    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .merge(comment::routes())
        .merge(info::routes())
        .merge(password_reset::routes())
        .merge(pool::routes())
        .merge(pool_category::routes())
        .merge(post::routes())
        .merge(snapshot::routes())
        .merge(tag::routes())
        .merge(tag_category::routes())
        .merge(user::routes())
        .merge(user_token::routes())
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::timeout))
        .merge(upload_routes)
        .layer(TraceLayer::new_for_http())
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::auth))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::post_to_webhooks))
        .route_layer(axum::middleware::from_fn(middleware::log_error))
        .route_layer(app::compression_layer())
        .with_state(state)
        .fallback(|| async { (StatusCode::NOT_FOUND, "Route not found") })
        .layer(cors_layer())
}

/// Checks if `haystack` matches regex `regex_type`.
/// Returns error if it does not match on the regex.
pub fn verify_matches_regex(config: &Config, haystack: &str, regex_type: RegexType) -> ApiResult<()> {
    if config.regex(regex_type).is_match(haystack) {
        Ok(())
    } else {
        let info = if regex_type == RegexType::Password {
            "[password]"
        } else {
            haystack
        };
        Err(ApiError::ExpressionFailsRegex(SmallString::from(info), regex_type))
    }
}

/// Checks if `email` is a valid email.
/// Returns error if `email` is invalid.
pub fn verify_valid_email(email: Option<&str>) -> Result<(), lettre::address::AddressError> {
    match email {
        Some(address) => address.parse::<lettre::Address>().map(|_| ()),
        None => Ok(()),
    }
}

/// Checks if `current_version` matches `client_version`.
/// Returns error if they do not match.
fn verify_version(current_version: DateTime, client_version: DateTime) -> ApiResult<()> {
    // Check disabled in test builds
    if cfg!(test) {
        return Ok(());
    }

    (current_version == client_version)
        .then_some(())
        .ok_or(ApiError::ResourceModified)
}

/// Checks if the `client` is at least `required_rank`.
/// Returns error if client is lower rank than `required_rank`.
fn verify_rank(client: Client, required_rank: UserRank) -> ApiResult<()> {
    (client.rank >= required_rank)
        .then_some(())
        .ok_or(ApiError::InsufficientPrivileges)
}

fn cors_layer() -> CorsLayer {
    CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([Method::GET, Method::POST, Method::PUT, Method::DELETE])
        .allow_headers([AUTHORIZATION, CONTENT_TYPE])
}

// Any value that is present is considered Some value, including null.
fn deserialize_some<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}
