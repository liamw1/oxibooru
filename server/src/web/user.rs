use crate::app::AppState;
use crate::config::Action;
use crate::extract::{Ctx, HxRequest, Json, Offset, Path, Query, ResourceParams};
use crate::resource::field::Mask;
use crate::resource::user::{Field, UserInfo};
use crate::string::SmallString;
use crate::web::pager::{Page, Pager};
use crate::web::{Html, Tab, WebError, WebResult};
use crate::{api, string, time, web};
use askama::Template;
use axum::{Router, routing};
use percent_encoding::NON_ALPHANUMERIC;
use serde::{Deserialize, Serialize};
use server_macros::Deref;
use std::borrow::Borrow;
use std::num::NonZeroU64;
use strum::Display;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/users", routing::get(list))
        .route("/user/{name}", routing::get(summary_tab))
        .route("/user/{name}/edit", routing::get(edit_tab))
        .route("/user/{name}/list-tokens", routing::get(tokens_tab))
        .route("/user/{name}/delete", routing::get(delete_tab))
}

const LIMIT: NonZeroU64 = NonZeroU64::new(30).unwrap();

const SUMMARY_FIELDS: [Field; 10] = [
    Field::Name,
    Field::Rank,
    Field::LastLoginTime,
    Field::CreationTime,
    Field::AvatarUrl,
    Field::CommentCount,
    Field::UploadedPostCount,
    Field::LikedPostCount,
    Field::DislikedPostCount,
    Field::FavoritePostCount,
];
const NAME_FIELDS: [Field; 1] = [Field::Name];

#[derive(PartialEq, Eq)]
enum UserTab {
    Summary,
    Edit,
    Tokens,
    Delete,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Params {
    search_text: Option<String>,
}

impl Params {
    fn search_text(&self) -> &str {
        self.search_text.as_deref().unwrap_or("")
    }

    fn simplify(mut self) -> Self {
        if self.search_text.as_ref().is_some_and(String::is_empty) {
            self.search_text = None;
        }
        self
    }
}

#[derive(Clone, Copy, Display)]
#[strum(serialize_all = "lowercase")]
enum PostFilter {
    Submit,
    Fav,
    Comment,
}

fn post_search_url(filter: impl Borrow<PostFilter>, name: &str) -> String {
    let search_text = format!("{}:{}", filter.borrow(), string::escape(name));
    let encoded_search_text = percent_encoding::utf8_percent_encode(&search_text, NON_ALPHANUMERIC);
    format!("posts?search-text={encoded_search_text}")
}

#[derive(Template)]
#[template(path = "pages/user/list.html")]
struct ListTemplate<'a> {
    ctx: Ctx,
    active_tab: Tab,
    users: Vec<UserInfo>,
    pager: Pager<'a, Params>,
    params: &'a Params,
}

async fn list(ctx: Ctx, Query(params): Query<Params>, Query(offset): Query<Offset>) -> WebResult<Html> {
    let fields = [Field::Name, Field::LastLoginTime, Field::CreationTime, Field::AvatarUrl].into();

    let query = params.search_text.clone();
    let resource_params = Query(ResourceParams { query, fields });
    let page_params = Query(offset.to_page_params(LIMIT));
    let Json(response) = api::user::list(ctx.clone(), resource_params, page_params).await?;

    let params = params.simplify();
    let pager = Pager::build("users", &params, page_params, response.total);
    ListTemplate {
        ctx,
        active_tab: Tab::User,
        users: response.results,
        pager,
        params: &params,
    }
    .render()
    .map(Html)
    .map_err(WebError::from)
}

struct UserPage {
    ctx: Ctx,
    active_tab: Tab,
    active_user_tab: UserTab,
    user: UserInfo,
}

impl UserPage {
    async fn new(ctx: Ctx, path: Path<SmallString>, active_user_tab: UserTab, fields: Mask<Field>) -> WebResult<Self> {
        let Json(user) = api::user::get(ctx.clone(), path, Query(fields.into())).await?;
        Ok(Self {
            ctx,
            active_tab: Tab::User,
            active_user_tab,
            user,
        })
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/user/summary.html")]
struct SummaryPageTemplate(UserPage);

#[derive(Deref, Template)]
#[template(path = "pages/user/summary.html", block = "user")]
struct SummaryFragmentTemplate(UserPage);

async fn summary_tab(ctx: Ctx, path: Path<SmallString>, hx: HxRequest) -> WebResult<Html> {
    let page_info = UserPage::new(ctx, path, UserTab::Summary, SUMMARY_FIELDS.into()).await?;
    if hx.full_page() {
        SummaryPageTemplate(page_info).render()
    } else {
        SummaryFragmentTemplate(page_info).render()
    }
    .map(Html)
    .map_err(WebError::from)
}

#[derive(Deref, Template)]
#[template(path = "pages/user/edit.html")]
struct EditPageTemplate(UserPage);

#[derive(Deref, Template)]
#[template(path = "pages/user/edit.html", block = "user")]
struct EditFragmentTemplate(UserPage);

async fn edit_tab(ctx: Ctx, path: Path<SmallString>, hx: HxRequest) -> WebResult<Html> {
    let page_info = UserPage::new(ctx, path, UserTab::Edit, NAME_FIELDS.into()).await?;
    if hx.full_page() {
        EditPageTemplate(page_info).render()
    } else {
        EditFragmentTemplate(page_info).render()
    }
    .map(Html)
    .map_err(WebError::from)
}

#[derive(Deref, Template)]
#[template(path = "pages/user/tokens.html")]
struct TokensPageTemplate(UserPage);

#[derive(Deref, Template)]
#[template(path = "pages/user/tokens.html", block = "user")]
struct TokensFragmentTemplate(UserPage);

async fn tokens_tab(ctx: Ctx, path: Path<SmallString>, hx: HxRequest) -> WebResult<Html> {
    let page_info = UserPage::new(ctx, path, UserTab::Tokens, NAME_FIELDS.into()).await?;
    if hx.full_page() {
        TokensPageTemplate(page_info).render()
    } else {
        TokensFragmentTemplate(page_info).render()
    }
    .map(Html)
    .map_err(WebError::from)
}

#[derive(Deref, Template)]
#[template(path = "pages/user/delete.html")]
struct DeletePageTemplate(UserPage);

#[derive(Deref, Template)]
#[template(path = "pages/user/delete.html", block = "user")]
struct DeleteFragmentTemplate(UserPage);

async fn delete_tab(ctx: Ctx, path: Path<SmallString>, hx: HxRequest) -> WebResult<Html> {
    let page_info = UserPage::new(ctx, path, UserTab::Delete, NAME_FIELDS.into()).await?;
    if hx.full_page() {
        DeletePageTemplate(page_info).render()
    } else {
        DeleteFragmentTemplate(page_info).render()
    }
    .map(Html)
    .map_err(WebError::from)
}
