use crate::api;
use crate::app::AppState;
use axum::Router;
use axum::extract::DefaultBodyLimit;
use std::time::Duration;
use tower_http::timeout::RequestBodyTimeoutLayer;

pub mod comment;
pub mod flash_player;
pub mod gallery;
pub mod help;
pub mod home;
pub mod login;
pub mod password_reset;
pub mod pool;
pub mod pool_category;
pub mod post;
pub mod settings;
pub mod snapshot;
pub mod tag;
pub mod tag_category;
pub mod upload;
pub mod user;

pub fn routes(state: &AppState) -> Router<AppState> {
    let max_upload_size = usize::try_from(state.config.limits.max_upload_size).unwrap_or(usize::MAX);
    let request_timeout = Duration::from_secs(state.config.limits.request_timeout_seconds);

    // Uploads can take a while to receive and process, so these only time out if the client stops sending data
    let upload_routes = Router::new()
        .merge(post::upload_routes())
        .merge(upload::upload_routes())
        .merge(user::upload_routes())
        .route_layer((DefaultBodyLimit::max(max_upload_size), RequestBodyTimeoutLayer::new(request_timeout)));

    help::routes()
        .merge(comment::routes())
        .merge(flash_player::routes())
        .merge(gallery::routes())
        .merge(home::routes())
        .merge(login::routes())
        .merge(password_reset::routes())
        .merge(pool::routes())
        .merge(pool_category::routes())
        .merge(post::routes())
        .merge(settings::routes())
        .merge(snapshot::routes())
        .merge(tag::routes())
        .merge(tag_category::routes())
        .merge(upload::routes())
        .merge(user::routes())
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), api::middleware::timeout))
        .merge(upload_routes)
}
