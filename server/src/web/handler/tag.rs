use crate::api::error::{ApiError, ApiResult};
use crate::app::AppState;
use crate::config::{Action, RegexType};
use crate::extract::{HxRequest, Json, MergeBody, Offset, Path, Query, ResourceParams};
use crate::model::enums::ResourceType;
use crate::model::tag::TagName;
use crate::resource::field::Mask;
use crate::resource::tag::{Field, TagInfo};
use crate::resource::tag_category::TagCategoryInfo;
use crate::schema::{tag, tag_name};
use crate::string::SmallString;
use crate::time::DateTime;
use crate::update::tag::FetchMode;
use crate::web::autocomplete::{AUTOCOMPLETE_LIMIT, AutocompleteParams, AutocompleteTemplate};
use crate::web::context::Context;
use crate::web::form::FormField;
use crate::web::form::tag::{DeletePathForm, EditPathForm, Focus, MergePathForm, Operation};
use crate::web::pager::{Page, Pager, ScrollParams};
use crate::web::{Html, IntoHtmlExt, Message, Tab, WebResult, markdown, url};
use crate::{api, time, update, web};
use askama::Template;
use axum::response::Response;
use axum::{Router, routing};
use axum_extra::extract::cookie::CookieJar;
use diesel::{ExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl};
use serde::{Deserialize, Serialize};
use server_macros::Deref;
use std::collections::HashMap;
use std::num::NonZeroU64;
use std::slice;
use tokio::try_join;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/tags", routing::get(list))
        .route("/tags/autocomplete", routing::get(autocomplete))
        .route("/tag/{name}", routing::get(summary_tab))
        .route("/tag/{name}/edit", routing::get(edit_tab).post(edit_submit))
        .route("/tag/{name}/merge", routing::get(merge_tab).post(merge_submit))
        .route("/tag/{name}/delete", routing::get(delete_tab).post(delete_submit))
}

const LIMIT: NonZeroU64 = NonZeroU64::new(50).unwrap();

const SAVED_MESSAGE: &str = "Tag saved.";
const MERGED_MESSAGE: &str = "Tag merged.";
const DELETED_MESSAGE: &str = "Tag deleted.";

const SUMMARY_FIELDS: [Field; 7] = [
    Field::Version,
    Field::Description,
    Field::Category,
    Field::Names,
    Field::Implications,
    Field::Suggestions,
    Field::Usages,
];
const MERGE_FIELDS: [Field; 2] = [Field::Version, Field::Names];
const DELETE_FIELDS: [Field; 3] = [Field::Version, Field::Names, Field::Usages];

fn edit_response_fields(ctx: &Context) -> Mask<Field> {
    let mut fields = [Field::Version, Field::Names].into();
    if ctx.has_privilege(Action::TagEditCategory) {
        fields |= Field::Category;
    }
    if ctx.has_privilege(Action::TagEditImplication) {
        fields |= Field::Implications;
    }
    if ctx.has_privilege(Action::TagEditSuggestion) {
        fields |= Field::Suggestions;
    }
    if ctx.has_privilege(Action::TagEditDescription) {
        fields |= Field::Description;
    }
    fields
}

async fn get_tag(ctx: Context, path: Path<SmallString>, fields: Mask<Field>) -> ApiResult<TagInfo> {
    api::tag::get(ctx.to_api(), path, Query(fields.into()))
        .await
        .map(|Json(tag)| tag)
}

async fn get_tag_and_categories(
    ctx: Context,
    path: Path<SmallString>,
    fields: Mask<Field>,
) -> ApiResult<(TagInfo, Vec<TagCategoryInfo>)> {
    let tag_future = get_tag(ctx.clone(), path, fields);
    let categories_future = web::get_tag_categories(ctx.clone());
    try_join!(tag_future, categories_future)
}

async fn fetch_target_version(ctx: &Context, target_tag: SmallString) -> ApiResult<DateTime> {
    ctx.connection_pool
        .transaction(|conn| {
            tag::table
                .inner_join(tag_name::table)
                .select(tag::last_edit_time)
                .filter(tag_name::name.eq(target_tag))
                .first(conn)
                .optional()?
                .ok_or(ApiError::NotFound(ResourceType::Tag))
        })
        .await
}

/// Primary names of the tags each tag implies, followed recursively
async fn deep_implications(
    ctx: &Context,
    names: Vec<SmallString>,
) -> ApiResult<HashMap<SmallString, Vec<SmallString>>> {
    ctx.to_api()
        .transaction(move |conn, ctx| {
            names
                .into_iter()
                .map(|name| {
                    let (tag_ids, _) = update::tag::fetch_tags(conn, ctx, slice::from_ref(&name), FetchMode::Deep)?;
                    let implied = tag_name::table
                        .select(tag_name::name)
                        .filter(tag_name::tag_id.eq_any(tag_ids))
                        .filter(TagName::is_primary())
                        .filter(tag_name::name.ne(&name))
                        .order(tag_name::name)
                        .load(conn)?;
                    Ok((name, implied))
                })
                .collect::<ApiResult<_>>()
        })
        .await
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
    tags: Vec<TagInfo>,
    categories: Vec<TagCategoryInfo>,
    pager: Pager<'a, Params>,
    params: &'a Params,
    message: Message,
}

#[derive(Deref, Template)]
#[template(path = "pages/tag/list.html")]
struct ListTemplate<'a>(ListPage<'a>);

#[derive(Deref, Template)]
#[template(path = "pages/tag/list.html", block = "page")]
struct ListFragmentTemplate<'a>(ListPage<'a>);

async fn list(
    ctx: Context,
    jar: CookieJar,
    Query(params): Query<Params>,
    Query(offset): Query<Offset>,
    Query(ScrollParams { scroll }): Query<ScrollParams>,
) -> WebResult<Response> {
    let fields = [
        Field::CreationTime,
        Field::Category,
        Field::Names,
        Field::Implications,
        Field::Suggestions,
        Field::Usages,
    ]
    .into();

    let query = params.search_text.clone();
    let resource_params = Query(ResourceParams { query, fields });
    let page_params = Query(offset.to_page_params(LIMIT));
    let Json(response) = api::tag::list(ctx.to_api(), resource_params, page_params).await?;
    let categories = web::get_tag_categories(ctx.clone()).await?;

    let params = params.simplify();
    let pager = Pager::build("tags", &params, page_params, response.total, ctx.settings.endless_scroll, scroll);

    let (jar, message) = match scroll {
        Some(_) => (jar, Message::None),
        None => web::redirect_message(&ctx.config, jar),
    };
    let page = ListPage {
        ctx,
        active_tab: Tab::Tag,
        tags: response.results,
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

#[derive(Deserialize)]
struct AutocompleteOptions {
    #[serde(default)]
    implications: bool,
}

async fn autocomplete(
    ctx: Context,
    Query(params): Query<AutocompleteParams>,
    Query(options): Query<AutocompleteOptions>,
) -> WebResult<Html> {
    const FIELDS: [Field; 3] = [Field::Category, Field::Names, Field::Usages];

    let Some(completion) = params.completion() else {
        let suggestions = Vec::new();
        return AutocompleteTemplate {
            category_prefix: "tag",
            suggestions,
        }
        .into_html();
    };

    let fields = FIELDS.into();
    let query = Some(format!("{} sort:usages", completion.search_pattern()));
    let resource_params = Query(ResourceParams { query, fields });
    let page_params = Query(Offset::new(None).to_page_params(AUTOCOMPLETE_LIMIT));
    let Json(response) = api::tag::list(ctx.to_api(), resource_params, page_params).await?;

    let implications = if options.implications {
        let names = response
            .results
            .iter()
            .map(|tag| tag.primary_name().map(SmallString::from))
            .collect::<Result<_, _>>()?;
        deep_implications(&ctx, names).await?
    } else {
        HashMap::new()
    };
    let suggestions = response
        .results
        .iter()
        .map(|tag| {
            let implied = implications.get(tag.primary_name()?).map_or(&[][..], Vec::as_slice);
            Ok(completion.suggestion(tag.names()?, implied, tag.category()?, tag.usages()?))
        })
        .collect::<WebResult<_>>()?;
    AutocompleteTemplate {
        category_prefix: "tag",
        suggestions,
    }
    .into_html()
}

#[derive(PartialEq, Eq)]
enum TagTab {
    Summary,
    Edit,
    Merge,
    Delete,
}

struct TagPage<T> {
    ctx: Context,
    active_tab: Tab,
    active_tag_tab: TagTab,
    tag: T,
    categories: Vec<TagCategoryInfo>,
    focus: Focus,
    message: Message,
}

impl TagPage<TagInfo> {
    async fn new(ctx: Context, path: Path<SmallString>, active_tag_tab: TagTab) -> ApiResult<Self> {
        get_tag_and_categories(ctx.clone(), path, SUMMARY_FIELDS.into())
            .await
            .map(|(tag, categories)| Self {
                ctx,
                active_tab: Tab::Tag,
                active_tag_tab,
                tag,
                categories,
                focus: Focus::None,
                message: Message::None,
            })
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/tag/summary.html")]
struct SummaryPageTemplate(TagPage<TagInfo>);

#[derive(Template)]
#[template(path = "pages/tag/summary.html", block = "tag")]
struct SummaryFragmentTemplate {
    ctx: Context,
    active_tag_tab: TagTab,
    tag: TagInfo,
}

async fn summary_tab(ctx: Context, path: Path<SmallString>, hx: HxRequest) -> WebResult<Html> {
    if hx.full_page() {
        let page_info = TagPage::new(ctx, path, TagTab::Summary).await?;
        SummaryPageTemplate(page_info).into_html()
    } else {
        let tag = get_tag(ctx.clone(), path, SUMMARY_FIELDS.into()).await?;
        SummaryFragmentTemplate {
            ctx,
            active_tag_tab: TagTab::Summary,
            tag,
        }
        .into_html()
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/tag/edit.html")]
struct EditPageTemplate(TagPage<EditPathForm>);

#[derive(Deref, Template)]
#[template(path = "pages/tag/edit.html", block = "tag")]
struct EditFragmentTemplate(TagPage<EditPathForm>);

async fn edit_tab(ctx: Context, path: Path<SmallString>, hx: HxRequest, jar: CookieJar) -> WebResult<Response> {
    let fields = edit_response_fields(&ctx);
    let (tag, categories) = get_tag_and_categories(ctx.clone(), path, fields).await?;

    let (jar, message) = web::redirect_message(&ctx.config, jar);
    let page_info = TagPage {
        ctx,
        active_tab: Tab::Tag,
        active_tag_tab: TagTab::Edit,
        tag: EditPathForm::initialize(tag)?,
        categories,
        focus: Focus::None,
        message,
    };

    if hx.full_page() {
        EditPageTemplate(page_info).into_response_with_jar(jar)
    } else {
        EditFragmentTemplate(page_info).into_response_with_jar(jar)
    }
}

async fn edit_submit(ctx: Context, hx: HxRequest, jar: CookieJar, form: EditPathForm) -> WebResult<Response> {
    let (updated_form, focus, message) = match form.operation {
        Operation::Auto => form.auto_modify(ctx.clone()).await?,
        Operation::AddImplication => form.with_new_implications(ctx.clone()).await?,
        Operation::AddSuggestion => form.with_new_suggestions(ctx.clone()).await?,
        Operation::RemoveImplication(index) => form.with_implication_removed(index),
        Operation::RemoveSuggestion(index) => form.with_suggestion_removed(index),
        Operation::Save => {
            let Ok(primary_name) = form.primary_name();
            let focus = Focus::None;
            let fields = edit_response_fields(&ctx);
            match api::tag::update(ctx.to_api(), form.path(), Query(fields.into()), Json(form.to_body())).await {
                Ok(Json(tag)) => {
                    let new_primary_name = tag.primary_name()?;
                    if !hx.htmx() || new_primary_name != primary_name {
                        let new_url = url::tag_edit(new_primary_name);
                        return Ok(web::redirect_with_message(&ctx.config, &new_url, hx, jar, SAVED_MESSAGE));
                    }
                    (EditPathForm::initialize(tag)?, focus, Message::Success(SAVED_MESSAGE.into()))
                }
                Err(err) => (form, focus, Message::error(err)),
            }
        }
    };

    let categories = web::get_tag_categories(ctx.clone()).await?;
    let page_info = TagPage {
        ctx,
        active_tab: Tab::Tag,
        active_tag_tab: TagTab::Edit,
        tag: updated_form,
        categories,
        focus,
        message,
    };
    if hx.full_page() {
        EditPageTemplate(page_info).into_response()
    } else {
        EditFragmentTemplate(page_info).into_response()
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/tag/merge.html")]
struct MergePageTemplate(TagPage<MergePathForm>);

#[derive(Template)]
#[template(path = "pages/tag/merge.html", block = "tag")]
struct MergeFragmentTemplate {
    ctx: Context,
    active_tag_tab: TagTab,
    tag: MergePathForm,
    message: Message,
}

async fn merge_tab(ctx: Context, path: Path<SmallString>, hx: HxRequest, jar: CookieJar) -> WebResult<Response> {
    let (jar, message) = web::redirect_message(&ctx.config, jar);
    if hx.full_page() {
        let (tag, categories) = get_tag_and_categories(ctx.clone(), path, MERGE_FIELDS.into()).await?;
        let page_info = TagPage {
            ctx,
            active_tab: Tab::Tag,
            active_tag_tab: TagTab::Merge,
            tag: MergePathForm::initialize(&tag)?,
            categories,
            focus: Focus::None,
            message,
        };
        MergePageTemplate(page_info).into_response_with_jar(jar)
    } else {
        let tag = get_tag(ctx.clone(), path, MERGE_FIELDS.into()).await?;
        MergeFragmentTemplate {
            ctx,
            active_tag_tab: TagTab::Merge,
            tag: MergePathForm::initialize(&tag)?,
            message,
        }
        .into_response_with_jar(jar)
    }
}

async fn merge_submit(ctx: Context, hx: HxRequest, jar: CookieJar, form: MergePathForm) -> WebResult<Response> {
    let merge_result = async {
        let merge_to_version = fetch_target_version(&ctx, form.target_tag.clone()).await?;
        let body = MergeBody {
            remove: form.path.clone(),
            merge_to: form.target_tag.clone(),
            remove_version: form.version,
            merge_to_version,
        };
        api::tag::merge(ctx.to_api(), Query(MERGE_FIELDS.into()), Json(body)).await
    }
    .await;

    let (form, message) = match merge_result {
        Ok(Json(tag)) => {
            if !hx.htmx() {
                let Ok(primary_name) = form.primary_name();
                let url = url::tag_merge(primary_name);
                return Ok(web::redirect_with_message(&ctx.config, &url, hx, jar, MERGED_MESSAGE));
            }
            (MergePathForm::initialize(&tag)?, Message::Success(MERGED_MESSAGE.into()))
        }
        Err(err) => (form, Message::error(err)),
    };
    if hx.full_page() {
        let categories = web::get_tag_categories(ctx.clone()).await?;
        let page_info = TagPage {
            ctx,
            active_tab: Tab::Tag,
            active_tag_tab: TagTab::Merge,
            tag: form,
            categories,
            focus: Focus::None,
            message,
        };
        MergePageTemplate(page_info).into_response()
    } else {
        MergeFragmentTemplate {
            ctx,
            active_tag_tab: TagTab::Merge,
            tag: form,
            message,
        }
        .into_response()
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/tag/delete.html")]
struct DeletePageTemplate(TagPage<DeletePathForm>);

#[derive(Template)]
#[template(path = "pages/tag/delete.html", block = "tag")]
struct DeleteFragmentTemplate {
    ctx: Context,
    active_tag_tab: TagTab,
    tag: DeletePathForm,
    message: Message,
}

async fn delete_tab(ctx: Context, path: Path<SmallString>, hx: HxRequest) -> WebResult<Html> {
    if hx.full_page() {
        let (tag, categories) = get_tag_and_categories(ctx.clone(), path, DELETE_FIELDS.into()).await?;
        let page_info = TagPage {
            ctx,
            active_tab: Tab::Tag,
            active_tag_tab: TagTab::Delete,
            tag: DeletePathForm::initialize(&tag)?,
            categories,
            focus: Focus::None,
            message: Message::None,
        };
        DeletePageTemplate(page_info).into_html()
    } else {
        let tag = get_tag(ctx.clone(), path, DELETE_FIELDS.into()).await?;
        DeleteFragmentTemplate {
            ctx,
            active_tag_tab: TagTab::Delete,
            tag: DeletePathForm::initialize(&tag)?,
            message: Message::None,
        }
        .into_html()
    }
}

async fn delete_submit(ctx: Context, hx: HxRequest, jar: CookieJar, form: DeletePathForm) -> WebResult<Response> {
    match api::tag::delete(ctx.to_api(), form.path(), Json(form.to_body())).await {
        Ok(Json(())) => Ok(web::redirect_with_message(&ctx.config, "/tags", hx, jar, DELETED_MESSAGE)),
        Err(err) => {
            let message = Message::error(err);
            if hx.full_page() {
                let categories = web::get_tag_categories(ctx.clone()).await?;
                let page_info = TagPage {
                    ctx,
                    active_tab: Tab::Tag,
                    active_tag_tab: TagTab::Delete,
                    tag: form,
                    categories,
                    focus: Focus::None,
                    message,
                };
                DeletePageTemplate(page_info).into_response()
            } else {
                DeleteFragmentTemplate {
                    ctx,
                    active_tag_tab: TagTab::Delete,
                    tag: form,
                    message,
                }
                .into_response()
            }
        }
    }
}
