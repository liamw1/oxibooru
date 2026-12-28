use crate::api;
use crate::api::info::InfoResponse;
use crate::app::AppState;
use crate::config::Action;
use crate::extract::{Json, Query, ResourceParams};
use crate::model::enums::{PostFlag, PostType};
use crate::resource::post::Field;
use crate::resource::tag_category::TagCategoryInfo;
use crate::time::BUILD_DATE;
use crate::web::context::Context;
use crate::web::{IntoHtmlExt, Message, Tab, WebResult, markdown, url};
use crate::{time, unit, web};
use askama::Template;
use axum::response::Response;
use axum::{Router, routing};
use axum_extra::extract::CookieJar;
use tokio::try_join;

pub fn routes() -> Router<AppState> {
    Router::new().route("/", routing::get(home))
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Template)]
#[template(path = "pages/home.html")]
struct HomeTemplate {
    ctx: Context,
    active_tab: Tab,
    info: InfoResponse,
    categories: Vec<TagCategoryInfo>,
    message: Message,
}

async fn home(ctx: Context, jar: CookieJar) -> WebResult<Response> {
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
    let info_future = api::info::get(ctx.to_api(), resource_params);
    let categories_future = async {
        if ctx.has_privilege(Action::TagList) {
            web::get_tag_categories(ctx.clone()).await
        } else {
            Ok(Vec::new())
        }
    };
    let (Json(info), categories) = try_join!(info_future, categories_future)?;

    let (jar, message) = web::redirect_message(&ctx.config, jar);
    HomeTemplate {
        ctx,
        active_tab: Tab::Home,
        info,
        categories,
        message,
    }
    .into_response_with_jar(jar)
}
