use crate::app::AppState;
use crate::config::Action;
use crate::extract::{Json, Offset, Query, ResourceParams};
use crate::resource::snapshot::{Field, SnapshotInfo};
use crate::web::context::Context;
use crate::web::pager::{Page, Pager, ScrollParams};
use crate::web::{Html, IntoHtmlExt, Tab, WebResult, url};
use crate::{api, time};
use askama::Template;
use axum::{Router, routing};
use server_macros::Deref;
use std::num::NonZeroU64;

pub fn routes() -> Router<AppState> {
    Router::new().route("/history", routing::get(history))
}

const LIMIT: NonZeroU64 = NonZeroU64::new(25).unwrap();

struct ListPage<'a> {
    ctx: Context,
    active_tab: Tab,
    snapshots: Vec<SnapshotInfo>,
    pager: Pager<'a, ()>,
}

#[derive(Deref, Template)]
#[template(path = "pages/snapshot/list.html")]
struct ListTemplate<'a>(ListPage<'a>);

#[derive(Deref, Template)]
#[template(path = "pages/snapshot/list.html", block = "page")]
struct ListFragmentTemplate<'a>(ListPage<'a>);

async fn history(
    ctx: Context,
    Query(offset): Query<Offset>,
    Query(ScrollParams { scroll }): Query<ScrollParams>,
) -> WebResult<Html> {
    let fields = [Field::User, Field::Operation, Field::Time].into();

    let resource_params = Query(ResourceParams { query: None, fields });
    let page_params = Query(offset.to_page_params(LIMIT));
    let Json(response) = api::snapshot::list(ctx.to_api(), resource_params, page_params).await?;

    let pager = Pager::build("history", &(), page_params, response.total, ctx.settings.endless_scroll, scroll);
    let page = ListPage {
        ctx,
        active_tab: Tab::None,
        snapshots: response.results,
        pager,
    };
    match scroll {
        Some(_) => ListFragmentTemplate(page).into_html(),
        None => ListTemplate(page).into_html(),
    }
}
