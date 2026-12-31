use crate::api::error::{ApiError, ApiResult};
use crate::app::AppState;
use crate::config::{Action, RegexType};
use crate::extract::{HxRequest, Json, MergeBody, Offset, Path, Query, ResourceParams};
use crate::model::enums::ResourceType;
use crate::model::settings::SafetyFilter;
use crate::resource::NotRequested;
use crate::resource::field::Mask;
use crate::resource::pool::{Field, PoolInfo};
use crate::resource::pool_category::PoolCategoryInfo;
use crate::resource::post::MicroPost;
use crate::schema::{pool, pool_name};
use crate::string::SmallString;
use crate::time::DateTime;
use crate::web::autocomplete::{AUTOCOMPLETE_LIMIT, AutocompleteParams, AutocompleteTemplate};
use crate::web::context::Context;
use crate::web::form::pool::{DeletePathForm, EditPathForm, MergePathForm};
use crate::web::pager::{Page, Pager, ScrollParams};
use crate::web::{Html, IntoHtmlExt, Message, Tab, WebError, WebResult, markdown, url};
use crate::{api, web};
use askama::Template;
use axum::response::Response;
use axum::{Router, routing};
use axum_extra::extract::CookieJar;
use diesel::{ExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl};
use serde::{Deserialize, Serialize};
use server_macros::Deref;
use std::borrow::Borrow;
use std::num::NonZeroU64;
use tokio::try_join;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/pools", routing::get(list))
        .route("/pools/autocomplete", routing::get(autocomplete))
        .route("/pool/{name}", routing::get(summary_tab))
        .route("/pool/{name}/edit", routing::get(edit_tab).post(edit_submit))
        .route("/pool/{name}/merge", routing::get(merge_tab).post(merge_submit))
        .route("/pool/{name}/delete", routing::get(delete_tab).post(delete_submit))
}

const LIMIT: NonZeroU64 = NonZeroU64::new(50).unwrap();

const SAVED_MESSAGE: &str = "Pool saved.";
const MERGED_MESSAGE: &str = "Pool merged.";
const DELETED_MESSAGE: &str = "Pool deleted.";

const SUMMARY_FIELDS: [Field; 4] = [Field::Description, Field::Category, Field::Names, Field::PostCount];
const MERGE_FIELDS: [Field; 2] = [Field::Version, Field::Names];
const DELETE_FIELDS: [Field; 3] = [Field::Version, Field::Names, Field::PostCount];

fn edit_response_fields(ctx: &Context) -> Mask<Field> {
    let mut fields = [Field::Version, Field::Names].into();
    if ctx.has_privilege(Action::PoolEditCategory) {
        fields |= Field::Category;
    }
    if ctx.has_privilege(Action::PoolEditDescription) {
        fields |= Field::Description;
    }
    if ctx.has_privilege(Action::PoolEditPost) {
        fields |= Field::Posts;
    }
    fields
}

async fn get_pool(ctx: Context, path: Path<SmallString>, fields: Mask<Field>) -> ApiResult<PoolInfo> {
    api::pool::get(ctx.to_api(), path, Query(fields.into()))
        .await
        .map(|Json(pool)| pool)
}

async fn get_pool_and_categories(
    ctx: Context,
    path: Path<SmallString>,
    fields: Mask<Field>,
) -> ApiResult<(PoolInfo, Vec<PoolCategoryInfo>)> {
    let pool_future = get_pool(ctx.clone(), path, fields);
    let categories_future = web::get_pool_categories(ctx.clone());
    try_join!(pool_future, categories_future)
}

async fn fetch_target_version(ctx: &Context, target_pool: SmallString) -> ApiResult<DateTime> {
    ctx.connection_pool
        .transaction(|conn| {
            pool::table
                .inner_join(pool_name::table)
                .select(pool::last_edit_time)
                .filter(pool_name::name.eq(target_pool))
                .first(conn)
                .optional()?
                .ok_or(ApiError::NotFound(ResourceType::Pool))
        })
        .await
}

fn previews(
    pool: &PoolInfo,
    safety_filter: impl Borrow<SafetyFilter>,
) -> Result<impl Iterator<Item = &MicroPost>, NotRequested> {
    const PREVIEW_COUNT: usize = 3;
    let safety_filter = *safety_filter.borrow();

    // NOTE: This loads every post in each pool just to show the first few. If that ever gets too slow, the pool list
    // API could take a `preview` parameter with a safety filter and return at most `PREVIEW_COUNT` posts per pool.
    pool.posts().map(|posts| {
        posts
            .iter()
            .filter(move |post| safety_filter[post.safety])
            .take(PREVIEW_COUNT)
    })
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

struct ListPage<'a> {
    ctx: Context,
    active_tab: Tab,
    pools: Vec<PoolInfo>,
    categories: Vec<PoolCategoryInfo>,
    pager: Pager<'a, Params>,
    params: &'a Params,
    message: Message,
}

#[derive(Deref, Template)]
#[template(path = "pages/pool/list.html")]
struct ListTemplate<'a>(ListPage<'a>);

#[derive(Deref, Template)]
#[template(path = "pages/pool/list.html", block = "page")]
struct ListFragmentTemplate<'a>(ListPage<'a>);

async fn list(
    ctx: Context,
    jar: CookieJar,
    Query(params): Query<Params>,
    Query(offset): Query<Offset>,
    Query(ScrollParams { scroll }): Query<ScrollParams>,
) -> WebResult<Response> {
    let fields = [Field::Category, Field::Names, Field::Posts, Field::PostCount].into();

    let query = params.search_text.clone();
    let resource_params = Query(ResourceParams { query, fields });
    let page_params = Query(offset.to_page_params(LIMIT));
    let Json(response) = api::pool::list(ctx.to_api(), resource_params, page_params).await?;
    let categories = web::get_pool_categories(ctx.clone()).await?;

    let params = params.simplify();
    let pager = Pager::build("pools", &params, page_params, response.total, ctx.settings.endless_scroll, scroll);

    let (jar, message) = match scroll {
        Some(_) => (jar, Message::None),
        None => web::redirect_message(&ctx.config, jar),
    };
    let page = ListPage {
        ctx,
        active_tab: Tab::Pool,
        pools: response.results,
        categories,
        pager,
        params: &params,
        message,
    };
    match scroll {
        Some(_) => ListFragmentTemplate(page).into_response(),
        None => ListTemplate(page).into_response_with_jar(jar),
    }
}

async fn autocomplete(ctx: Context, Query(params): Query<AutocompleteParams>) -> WebResult<Html> {
    const FIELDS: [Field; 3] = [Field::Category, Field::Names, Field::PostCount];

    let Some(completion) = params.completion() else {
        let suggestions = Vec::new();
        return AutocompleteTemplate {
            category_prefix: "pool",
            suggestions,
        }
        .into_html();
    };

    let fields = FIELDS.into();
    let query = Some(format!("{} sort:post-count", completion.search_pattern()));
    let resource_params = Query(ResourceParams { query, fields });
    let page_params = Query(Offset::new(None).to_page_params(AUTOCOMPLETE_LIMIT));
    let Json(response) = api::pool::list(ctx.to_api(), resource_params, page_params).await?;

    let suggestions = response
        .results
        .iter()
        .map(|pool| Ok(completion.suggestion(pool.names()?, &[], pool.category()?, pool.post_count()?)))
        .collect::<WebResult<_>>()?;
    AutocompleteTemplate {
        category_prefix: "pool",
        suggestions,
    }
    .into_html()
}

#[derive(PartialEq, Eq)]
enum PoolTab {
    Summary,
    Edit,
    Merge,
    Delete,
}

struct PoolPage<T> {
    ctx: Context,
    active_tab: Tab,
    active_pool_tab: PoolTab,
    pool: T,
    categories: Vec<PoolCategoryInfo>,
    message: Message,
}

impl PoolPage<PoolInfo> {
    async fn new(ctx: Context, path: Path<SmallString>, active_pool_tab: PoolTab) -> WebResult<Self> {
        get_pool_and_categories(ctx.clone(), path, SUMMARY_FIELDS.into())
            .await
            .map(|(pool, categories)| Self {
                ctx,
                active_tab: Tab::Pool,
                active_pool_tab,
                pool,
                categories,
                message: Message::None,
            })
            .map_err(WebError::from)
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/pool/summary.html")]
struct SummaryPageTemplate(PoolPage<PoolInfo>);

#[derive(Template)]
#[template(path = "pages/pool/summary.html", block = "pool")]
struct SummaryFragmentTemplate {
    ctx: Context,
    active_pool_tab: PoolTab,
    pool: PoolInfo,
}

async fn summary_tab(ctx: Context, path: Path<SmallString>, hx: HxRequest) -> WebResult<Html> {
    if hx.full_page() {
        let page_info = PoolPage::new(ctx, path, PoolTab::Summary).await?;
        SummaryPageTemplate(page_info).into_html()
    } else {
        let pool = get_pool(ctx.clone(), path, SUMMARY_FIELDS.into()).await?;
        SummaryFragmentTemplate {
            ctx,
            active_pool_tab: PoolTab::Summary,
            pool,
        }
        .into_html()
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/pool/edit.html")]
struct EditPageTemplate(PoolPage<EditPathForm>);

#[derive(Deref, Template)]
#[template(path = "pages/pool/edit.html", block = "pool")]
struct EditFragmentTemplate(PoolPage<EditPathForm>);

async fn edit_tab(ctx: Context, path: Path<SmallString>, hx: HxRequest, jar: CookieJar) -> WebResult<Response> {
    let fields = edit_response_fields(&ctx);
    let (pool, categories) = get_pool_and_categories(ctx.clone(), path, fields).await?;

    let (jar, message) = web::redirect_message(&ctx.config, jar);
    let page_info = PoolPage {
        ctx,
        active_tab: Tab::Pool,
        active_pool_tab: PoolTab::Edit,
        pool: EditPathForm::initialize(pool)?,
        categories,
        message,
    };

    if hx.full_page() {
        EditPageTemplate(page_info).into_response_with_jar(jar)
    } else {
        EditFragmentTemplate(page_info).into_response_with_jar(jar)
    }
}

async fn edit_submit(ctx: Context, hx: HxRequest, jar: CookieJar, form: EditPathForm) -> WebResult<Response> {
    let Ok(primary_name) = form.primary_name();
    let fields = edit_response_fields(&ctx);
    let update_pool = {
        let ctx = ctx.clone();
        let path = form.path();
        let body = form.to_body().map(Json);
        async move || {
            let body = body?;
            api::pool::update(ctx.to_api(), path, Query(fields.into()), body).await
        }
    };

    let (updated_form, message) = match update_pool().await {
        Ok(Json(pool)) => {
            let new_primary_name = pool.primary_name()?;
            if !hx.htmx() || new_primary_name != primary_name {
                let new_url = url::pool_edit(new_primary_name);
                return Ok(web::redirect_with_message(&ctx.config, &new_url, hx, jar, SAVED_MESSAGE));
            }
            (EditPathForm::initialize(pool)?, Message::Success(SAVED_MESSAGE.into()))
        }
        Err(err) => (form, Message::error(err)),
    };

    let categories = web::get_pool_categories(ctx.clone()).await?;
    let page_info = PoolPage {
        ctx,
        active_tab: Tab::Pool,
        active_pool_tab: PoolTab::Edit,
        pool: updated_form,
        categories,
        message,
    };
    if hx.full_page() {
        EditPageTemplate(page_info).into_response()
    } else {
        EditFragmentTemplate(page_info).into_response()
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/pool/merge.html")]
struct MergePageTemplate(PoolPage<MergePathForm>);

#[derive(Template)]
#[template(path = "pages/pool/merge.html", block = "pool")]
struct MergeFragmentTemplate {
    ctx: Context,
    active_pool_tab: PoolTab,
    pool: MergePathForm,
    message: Message,
}

async fn merge_tab(ctx: Context, path: Path<SmallString>, hx: HxRequest, jar: CookieJar) -> WebResult<Response> {
    let (jar, message) = web::redirect_message(&ctx.config, jar);
    if hx.full_page() {
        let (pool, categories) = get_pool_and_categories(ctx.clone(), path, MERGE_FIELDS.into()).await?;
        let page_info = PoolPage {
            ctx,
            active_tab: Tab::Pool,
            active_pool_tab: PoolTab::Merge,
            pool: MergePathForm::initialize(&pool)?,
            categories,
            message,
        };
        MergePageTemplate(page_info).into_response_with_jar(jar)
    } else {
        let pool = get_pool(ctx.clone(), path, MERGE_FIELDS.into()).await?;
        MergeFragmentTemplate {
            ctx,
            active_pool_tab: PoolTab::Merge,
            pool: MergePathForm::initialize(&pool)?,
            message,
        }
        .into_response_with_jar(jar)
    }
}

async fn merge_submit(ctx: Context, hx: HxRequest, jar: CookieJar, form: MergePathForm) -> WebResult<Response> {
    let merge_result = async {
        let merge_to_version = fetch_target_version(&ctx, form.target_pool.clone()).await?;
        let body = MergeBody {
            remove: form.path.clone(),
            merge_to: form.target_pool.clone(),
            remove_version: form.version,
            merge_to_version,
        };
        api::pool::merge(ctx.to_api(), Query(MERGE_FIELDS.into()), Json(body)).await
    }
    .await;

    let (form, message) = match merge_result {
        Ok(Json(pool)) => {
            if !hx.htmx() {
                let Ok(primary_name) = form.primary_name();
                let url = url::pool_merge(primary_name);
                return Ok(web::redirect_with_message(&ctx.config, &url, hx, jar, MERGED_MESSAGE));
            }
            (MergePathForm::initialize(&pool)?, Message::Success(MERGED_MESSAGE.into()))
        }
        Err(err) => (form, Message::error(err)),
    };
    if hx.full_page() {
        let categories = web::get_pool_categories(ctx.clone()).await?;
        let page_info = PoolPage {
            ctx,
            active_tab: Tab::Pool,
            active_pool_tab: PoolTab::Merge,
            pool: form,
            categories,
            message,
        };
        MergePageTemplate(page_info).into_response()
    } else {
        MergeFragmentTemplate {
            ctx,
            active_pool_tab: PoolTab::Merge,
            pool: form,
            message,
        }
        .into_response()
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/pool/delete.html")]
struct DeletePageTemplate(PoolPage<DeletePathForm>);

#[derive(Template)]
#[template(path = "pages/pool/delete.html", block = "pool")]
struct DeleteFragmentTemplate {
    ctx: Context,
    active_pool_tab: PoolTab,
    pool: DeletePathForm,
    message: Message,
}

async fn delete_tab(ctx: Context, path: Path<SmallString>, hx: HxRequest) -> WebResult<Html> {
    if hx.full_page() {
        let (pool, categories) = get_pool_and_categories(ctx.clone(), path, DELETE_FIELDS.into()).await?;
        let page_info = PoolPage {
            ctx,
            active_tab: Tab::Pool,
            active_pool_tab: PoolTab::Delete,
            pool: DeletePathForm::initialize(&pool)?,
            categories,
            message: Message::None,
        };
        DeletePageTemplate(page_info).into_html()
    } else {
        let pool = get_pool(ctx.clone(), path, DELETE_FIELDS.into()).await?;
        DeleteFragmentTemplate {
            ctx,
            active_pool_tab: PoolTab::Delete,
            pool: DeletePathForm::initialize(&pool)?,
            message: Message::None,
        }
        .into_html()
    }
}

async fn delete_submit(ctx: Context, hx: HxRequest, jar: CookieJar, form: DeletePathForm) -> WebResult<Response> {
    match api::pool::delete(ctx.to_api(), form.path(), Json(form.to_body())).await {
        Ok(Json(())) => Ok(web::redirect_with_message(&ctx.config, "/pools", hx, jar, DELETED_MESSAGE)),
        Err(err) => {
            let message = Message::error(err);
            if hx.full_page() {
                let categories = web::get_pool_categories(ctx.clone()).await?;
                let page_info = PoolPage {
                    ctx,
                    active_tab: Tab::Pool,
                    active_pool_tab: PoolTab::Delete,
                    pool: form,
                    categories,
                    message,
                };
                DeletePageTemplate(page_info).into_response()
            } else {
                DeleteFragmentTemplate {
                    ctx,
                    active_pool_tab: PoolTab::Delete,
                    pool: form,
                    message,
                }
                .into_response()
            }
        }
    }
}
