use crate::api;
use crate::api::info::InfoResponse;
use crate::app::AppState;
use crate::config::Action;
use crate::extract::{Ctx, Json, Query, ResourceParams};
use crate::model::enums::{PostFlag, PostType};
use crate::resource::post::Field;
use crate::time::BUILD_DATE;
use crate::web::{Html, Message, Tab, WebError, WebResult, markdown};
use crate::{time, unit, web};
use askama::Template;
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use axum_extra::extract::CookieJar;

pub fn routes() -> Router<AppState> {
    Router::new().route("/", routing::get(home))
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Template)]
#[template(path = "pages/home.html")]
struct HomeTemplate {
    ctx: Ctx,
    active_tab: Tab,
    info: InfoResponse,
    message: Message,
}

async fn home(ctx: Ctx, jar: CookieJar) -> WebResult<Response> {
    let fields = [
        Field::Id,
        Field::User,
        Field::CanvasWidth,
        Field::CanvasHeight,
        Field::Type,
        Field::MimeType,
        Field::Flags,
        Field::CreationTime,
        Field::ContentUrl,
        Field::ThumbnailUrl,
        Field::Notes,
    ]
    .into();
    let resource_params = Query(ResourceParams { query: None, fields });
    let Json(info) = api::info::get(ctx.clone(), resource_params).await?;

    let (jar, message) = web::redirect_message(jar);
    HomeTemplate {
        ctx,
        active_tab: Tab::Home,
        info,
        message,
    }
    .render()
    .map(|html| (jar, Html(html)).into_response())
    .map_err(WebError::from)
}
