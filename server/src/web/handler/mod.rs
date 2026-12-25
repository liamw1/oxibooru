use crate::app::AppState;
use axum::Router;
use axum::extract::DefaultBodyLimit;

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

pub fn routes(upload_limit: DefaultBodyLimit) -> Router<AppState> {
    help::routes()
        .merge(comment::routes())
        .merge(flash_player::routes())
        .merge(gallery::routes())
        .merge(home::routes())
        .merge(login::routes())
        .merge(password_reset::routes())
        .merge(pool::routes())
        .merge(pool_category::routes())
        .merge(post::routes(upload_limit))
        .merge(settings::routes())
        .merge(snapshot::routes())
        .merge(tag::routes())
        .merge(tag_category::routes())
        .merge(upload::routes(upload_limit))
        .merge(user::routes(upload_limit))
}
