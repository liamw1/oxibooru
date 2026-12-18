use crate::api::error::ApiResult;
use crate::api::post::PostNeighbors;
use crate::app::AppState;
use crate::config::Action;
use crate::extract::{Form, HxRequest, Json, JsonOrMultipart, Offset, Path, Query, RatingBody, ResourceParams};
use crate::model::enums::{PostFlag, PostSafety, PostType, Rating};
use crate::model::settings::{Fit, SafetyFilter};
use crate::resource::comment::CommentInfo;
use crate::resource::field::Mask;
use crate::resource::pool_category::PoolCategoryInfo;
use crate::resource::post::{Field, Mode, PostInfo};
use crate::resource::tag_category::TagCategoryInfo;
use crate::string::LargeString;
use crate::web::comment::{CommentState, EditTab, Location, NewDraft};
use crate::web::context::Context;
use crate::web::form::post::{
    EditMode, EditPathForm, FitPathForm, Focus, MergePathForm, MergeSearchPathForm, Operation, SafetyToggleForm, Side,
    SocialForm, SocialOperation,
};
use crate::web::form::{self, FormField, MultipartForm};
use crate::web::pager::{Page, Pager, ScrollParams};
use crate::web::{Html, IntoHtmlExt, Message, Tab, WebResult, markdown};
use crate::{api, time, unit, web};
use askama::Template;
use axum::extract::{DefaultBodyLimit, Multipart};
use axum::response::Response;
use axum::{Router, routing};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};
use server_macros::Deref;
use std::borrow::Borrow;
use strum::{EnumMessage, IntoEnumIterator};
use tokio::{join, try_join};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MainParams {
    query: Option<String>,
}

pub fn routes(upload_limit: DefaultBodyLimit) -> Router<AppState> {
    let upload_capable_routes = Router::new()
        .route("/post/{post_id}/edit", routing::post(edit_submit))
        .route_layer(upload_limit);
    Router::new()
        .route("/posts", routing::get(gallery))
        .route("/posts/safety", routing::post(toggle_safety))
        .route("/post/{post_id}", routing::get(view))
        .route("/post/{post_id}/edit", routing::get(edit))
        .route("/post/{post_id}/fit", routing::post(set_fit))
        .route("/post/{post_id}/social", routing::post(social))
        .route("/post/{post_id}/merge", routing::get(merge).post(merge_submit))
        .route("/post/{post_id}/merge/search", routing::post(merge_search))
        .merge(upload_capable_routes)
}

pub async fn render_with_comment_state(
    ctx: Context,
    post_id: i64,
    mode: Mode,
    params: MainParams,
    comment_state: CommentState,
) -> WebResult<Html> {
    let path = Path(post_id);
    match mode {
        Mode::View => {
            let mut page_info = PostPage::new(ctx, path, params, Mode::View).await?;
            page_info.comment_state = Some(comment_state);
            ViewTemplate(page_info).into_html()
        }
        Mode::Edit => {
            let page_info = edit_page(ctx, path, params, Message::None, Some(comment_state)).await?;
            EditTemplate(page_info).into_html()
        }
    }
}

const SAVED_MESSAGE: &str = "Post saved.";
const FEATURED_MESSAGE: &str = "Post featured.";
const DELETED_MESSAGE: &str = "Post deleted.";
const MERGED_MESSAGE: &str = "Post merged.";

const VIEW_FIELDS: [Field; 25] = [
    Field::Id,
    Field::User,
    Field::FileSize,
    Field::CanvasWidth,
    Field::CanvasHeight,
    Field::Safety,
    Field::Type,
    Field::MimeType,
    Field::ChecksumMd5,
    Field::Flags,
    Field::Source,
    Field::Description,
    Field::CreationTime,
    Field::ContentUrl,
    Field::ThumbnailUrl,
    Field::HasCustomThumbnail,
    Field::Tags,
    Field::Comments,
    Field::Relations,
    Field::Pools,
    Field::Notes,
    Field::Score,
    Field::OwnScore,
    Field::OwnFavorite,
    Field::FavoriteCount,
];

const SOCIAL_FIELDS: [Field; 5] = [
    Field::Id,
    Field::Score,
    Field::OwnScore,
    Field::OwnFavorite,
    Field::FavoriteCount,
];

const MERGE_FIELDS: [Field; 10] = [
    Field::Id,
    Field::Version,
    Field::User,
    Field::FileSize,
    Field::CanvasWidth,
    Field::CanvasHeight,
    Field::MimeType,
    Field::CreationTime,
    Field::ContentUrl,
    Field::ThumbnailUrl,
];

async fn get_post(ctx: Context, path: Path<i64>, params: &MainParams, fields: Mask<Field>) -> ApiResult<PostInfo> {
    let query = params.query.clone();
    let resource_params = Query(ResourceParams { query, fields });
    api::post::get(ctx.to_api(), path, resource_params)
        .await
        .map(|Json(post)| post)
}

async fn get_neighbors_and_categories(
    ctx: Context,
    path: Path<i64>,
    params: &MainParams,
    fields: Mask<Field>,
) -> ApiResult<(PostNeighbors, Vec<TagCategoryInfo>, Vec<PoolCategoryInfo>)> {
    let query = params.query.clone();
    let resource_params = Query(ResourceParams { query, fields });

    let neighbors_future = api::post::get_neighbors(ctx.to_api(), path, resource_params);
    let tag_categories_future = web::tag_category::get_categories(ctx.clone());
    let pool_categories_future = web::pool_category::get_categories(ctx.clone());
    try_join!(neighbors_future, tag_categories_future, pool_categories_future)
        .map(|(Json(neighbors), tag_categories, pool_categories)| (neighbors, tag_categories, pool_categories))
}

async fn get_posts_and_categories(
    ctx: Context,
    path: Path<i64>,
    params: &MainParams,
    fields: Mask<Field>,
) -> ApiResult<(PostInfo, PostNeighbors, Vec<TagCategoryInfo>, Vec<PoolCategoryInfo>)> {
    let post_future = get_post(ctx.clone(), path, params, fields);
    let neighbors_and_categories_future = get_neighbors_and_categories(ctx, path, params, fields);
    try_join!(post_future, neighbors_and_categories_future)
        .map(|(post, (neighbors, tag_categories, pool_categories))| (post, neighbors, tag_categories, pool_categories))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct ListParams {
    edit: Option<EditMode>,
    search_text: Option<String>,
}

impl ListParams {
    fn search_text(&self) -> &str {
        self.search_text.as_deref().unwrap_or("")
    }

    fn query(&self, safety: SafetyFilter) -> Option<String> {
        match (self.search_text.clone(), safety.query_filter()) {
            (Some(text), Some(filter)) => Some(format!("{text} {filter}")),
            (None, filter) => filter.map(str::to_owned),
            (text, None) => text,
        }
    }

    fn simplify(mut self) -> Self {
        if self.search_text.as_ref().is_some_and(String::is_empty) {
            self.search_text = None;
        }
        self
    }

    fn to_main_params(&self, safety: impl Borrow<SafetyFilter>) -> MainParams {
        MainParams {
            query: self.query(*safety.borrow()),
        }
    }
}

impl From<SafetyToggleForm> for ListParams {
    fn from(value: SafetyToggleForm) -> Self {
        Self {
            edit: value.edit,
            search_text: value.search_text,
        }
        .simplify()
    }
}

struct Gallery<'a> {
    ctx: Context,
    active_tab: Tab,
    posts: Vec<PostInfo>,
    pager: Pager<'a, ListParams>,
    params: &'a ListParams,
    safety: SafetyFilter,
    message: Message,
}

#[derive(Deref, Template)]
#[template(path = "pages/post/gallery.html")]
struct GalleryTemplate<'a>(Gallery<'a>);

#[derive(Deref, Template)]
#[template(path = "pages/post/gallery.html", block = "page")]
struct GalleryFragmentTemplate<'a>(Gallery<'a>);

async fn gallery(
    ctx: Context,
    Query(params): Query<ListParams>,
    Query(offset): Query<Offset>,
    Query(ScrollParams { scroll }): Query<ScrollParams>,
    jar: CookieJar,
) -> WebResult<Response> {
    let fields = [
        Field::Id,
        Field::Tags,
        Field::ThumbnailUrl,
        Field::Type,
        Field::Safety,
        Field::Score,
        Field::FavoriteCount,
        Field::CommentCount,
    ]
    .into();

    let safety = ctx.settings.safety_filter;
    let query = params.query(safety);
    let resource_params = Query(ResourceParams { query, fields });
    let page_params = Query(offset.to_page_params(ctx.settings.posts_per_page.into()));
    let Json(response) = api::post::list(ctx.to_api(), resource_params, page_params).await?;

    let params = params.simplify();
    let pager = Pager::build("posts", &params, page_params, response.total, ctx.settings.endless_scroll, scroll);
    let (jar, message) = match scroll {
        Some(_) => (jar, Message::None),
        None => web::redirect_message(jar),
    };
    let gallery = Gallery {
        ctx,
        active_tab: Tab::Post,
        posts: response.results,
        pager,
        params: &params,
        safety,
        message,
    };
    match scroll {
        Some(_) => GalleryFragmentTemplate(gallery).into_response(),
        None => GalleryTemplate(gallery).into_response_with_jar(jar),
    }
}

async fn toggle_safety(
    ctx: Context,
    hx: HxRequest,
    jar: CookieJar,
    Form(form): Form<SafetyToggleForm>,
) -> WebResult<Response> {
    let mut settings = ctx.settings;
    settings.safety_filter.toggle(form.toggle);
    let jar = web::settings::save(&ctx, jar, settings).await?;

    let url = web::url("/posts", &ListParams::from(form))?;
    Ok(web::redirect(&url, hx, jar))
}

async fn set_fit(ctx: Context, hx: HxRequest, jar: CookieJar, form: FitPathForm) -> WebResult<Response> {
    let web::PathForm { path: post_id, form } = form;
    let mut settings = ctx.settings;
    settings.fit_mode = form.fit;
    let jar = web::settings::save(&ctx, jar, settings).await?;

    let url = web::post_url(post_id, &MainParams { query: form.query })?;
    Ok(web::redirect(&format!("/{url}"), hx, jar))
}

struct PostPage<T> {
    ctx: Context,
    active_tab: Tab,
    mode: Mode,
    post: T,
    prev_post: Option<PostInfo>,
    next_post: Option<PostInfo>,
    tag_categories: Vec<TagCategoryInfo>,
    pool_categories: Vec<PoolCategoryInfo>,
    params: MainParams,
    description: LargeString,
    comments: Vec<CommentInfo>,
    comment_state: Option<CommentState>,
    focus: Focus,
    message: Message,
}

impl PostPage<PostInfo> {
    async fn new(ctx: Context, path: Path<i64>, params: MainParams, mode: Mode) -> WebResult<Self> {
        let (post, neighbors, tag_categories, pool_categories) =
            get_posts_and_categories(ctx.clone(), path, &params, VIEW_FIELDS.into()).await?;
        Ok(Self {
            ctx,
            active_tab: Tab::Post,
            mode,
            description: post.description().cloned()?,
            comments: post.comments().cloned()?,
            post,
            prev_post: neighbors.prev,
            next_post: neighbors.next,
            tag_categories,
            pool_categories,
            params,
            comment_state: None,
            focus: Focus::None,
            message: Message::None,
        })
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/post/view.html")]
struct ViewTemplate(PostPage<PostInfo>);

#[derive(Template)]
#[template(path = "pages/post/view.html", block = "sidebar_content")]
struct ViewFragmentTemplate {
    ctx: Context,
    post: PostInfo,
    params: MainParams,
}

async fn view(ctx: Context, path: Path<i64>, Query(params): Query<MainParams>, hx: HxRequest) -> WebResult<Html> {
    if hx.full_page() {
        let page_info = PostPage::new(ctx, path, params, Mode::View).await?;
        ViewTemplate(page_info).into_html()
    } else {
        let post = get_post(ctx.clone(), path, &params, VIEW_FIELDS.into()).await?;
        ViewFragmentTemplate { ctx, post, params }.into_html()
    }
}

#[derive(Template)]
#[template(path = "pages/post/view.html", block = "social")]
struct SocialFragmentTemplate {
    ctx: Context,
    post: PostInfo,
    params: MainParams,
}

async fn social(
    ctx: Context,
    path: Path<i64>,
    Query(params): Query<MainParams>,
    hx: HxRequest,
    jar: CookieJar,
    Form(form): Form<SocialForm>,
) -> WebResult<Response> {
    let fields = Query(SOCIAL_FIELDS.into());
    let rating = |score| Json(RatingBody { score });
    let Json(post) = match form.operation {
        SocialOperation::Like => api::post::rate(ctx.to_api(), path, fields, rating(Rating::Like)).await?,
        SocialOperation::Dislike => api::post::rate(ctx.to_api(), path, fields, rating(Rating::Dislike)).await?,
        SocialOperation::Unrate => api::post::rate(ctx.to_api(), path, fields, rating(Rating::None)).await?,
        SocialOperation::Favorite => api::post::favorite(ctx.to_api(), path, fields).await?,
        SocialOperation::Unfavorite => api::post::unfavorite(ctx.to_api(), path, fields).await?,
    };

    if hx.htmx() {
        SocialFragmentTemplate { ctx, post, params }.into_response()
    } else {
        let url = format!("/{}", post.url(Mode::View, &params)?);
        Ok(web::redirect(&url, hx, jar))
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/post/edit.html")]
struct EditTemplate(PostPage<EditPathForm>);

#[derive(Template)]
#[template(path = "pages/post/edit.html", block = "sidebar_content")]
struct EditFragmentTemplate {
    ctx: Context,
    post: EditPathForm,
    params: MainParams,
    focus: Focus,
    message: Message,
}

async fn edit(
    ctx: Context,
    path: Path<i64>,
    Query(params): Query<MainParams>,
    hx: HxRequest,
    jar: CookieJar,
) -> WebResult<Response> {
    let fields = Mask::from(VIEW_FIELDS) | Field::Version;
    let (jar, message) = web::redirect_message(jar);
    if hx.full_page() {
        let page_info = edit_page(ctx, path, params, message, None).await?;
        EditTemplate(page_info).into_response_with_jar(jar)
    } else {
        let post = get_post(ctx.clone(), path, &params, fields).await?;
        EditFragmentTemplate {
            ctx,
            post: EditPathForm::initialize(post)?,
            params,
            focus: Focus::None,
            message,
        }
        .into_response_with_jar(jar)
    }
}

async fn edit_page(
    ctx: Context,
    path: Path<i64>,
    params: MainParams,
    message: Message,
    comment_state: Option<CommentState>,
) -> WebResult<PostPage<EditPathForm>> {
    let fields = Mask::from(VIEW_FIELDS) | Field::Version;
    let (post, neighbors, tag_categories, pool_categories) =
        get_posts_and_categories(ctx.clone(), path, &params, fields).await?;
    Ok(PostPage {
        ctx,
        active_tab: Tab::Post,
        mode: Mode::Edit,
        description: post.description().cloned()?,
        comments: post.comments().cloned()?,
        post: EditPathForm::initialize(post)?,
        prev_post: neighbors.prev,
        next_post: neighbors.next,
        tag_categories,
        pool_categories,
        params,
        comment_state,
        focus: Focus::None,
        message,
    })
}

async fn edit_submit(
    ctx: Context,
    Path(post_id): Path<i64>,
    Query(params): Query<MainParams>,
    hx: HxRequest,
    jar: CookieJar,
    multipart: Multipart,
) -> WebResult<Response> {
    const CONTENT_FIELD: &str = "content";
    const THUMBNAIL_FIELD: &str = "thumbnail";

    let is_file_field = |field_name: &str| field_name == CONTENT_FIELD || field_name == THUMBNAIL_FIELD;
    let verify_upload = |field_name: &str| {
        let action = if field_name == CONTENT_FIELD {
            Action::PostEditContent
        } else {
            Action::PostEditThumbnail
        };
        ctx.verify_privilege(action)
    };
    let MultipartForm { form, files } =
        form::parse_multipart(&ctx.config, multipart, is_file_field, verify_upload).await?;
    let mut form = EditPathForm { path: post_id, form };

    let mut upload_error = None;
    for file in files {
        match file.token {
            Ok(token) => {
                if file.field_name == CONTENT_FIELD {
                    form.content_token = Some(token);
                } else {
                    form.thumbnail_token = Some(token);
                }
            }
            Err(err) => upload_error = Some(err),
        }
    }

    let fields = Mask::from(VIEW_FIELDS) | Field::Version;
    let (updated_form, focus, message) = match form.operation {
        _ if let Some(err) = upload_error => (form, Focus::None, Message::Error(err)),
        Operation::Auto => form.auto_modify(ctx.clone()).await?,
        Operation::AddTag => form.with_new_tags(ctx.clone()).await?,
        Operation::AddPool => form.with_new_pools(ctx.clone()).await?,
        Operation::RemoveTag(index) => form.with_tag_removed(index),
        Operation::RemovePool(index) => form.with_pool_removed(index),
        Operation::Save => {
            let focus = Focus::None;
            let result = match form.to_body() {
                Ok(body) => {
                    api::post::update(ctx.to_api(), form.path(), Query(fields.into()), JsonOrMultipart::Json(body))
                        .await
                }
                Err(err) => Err(err),
            };
            match result {
                Ok(Json(post)) => {
                    // The sidebar is all htmx swaps, so new content or thumbnails need a full reload to show up
                    if !hx.htmx() || form.replaces_media() {
                        let new_url = post.url(Mode::Edit, &params)?;
                        return Ok(web::redirect_with_message(&new_url, hx, jar, SAVED_MESSAGE));
                    }
                    (EditPathForm::initialize(post)?, focus, Message::Success(SAVED_MESSAGE.into()))
                }
                Err(err) => (form, focus, Message::Error(err)),
            }
        }
        Operation::Feature => {
            let feature_params = Query([Field::Id].into());
            match api::post::feature(ctx.to_api(), feature_params, Json(form.to_feature_body())).await {
                Ok(Json(_)) => {
                    if !hx.htmx() {
                        let url = form.url(Mode::Edit, &params)?;
                        return Ok(web::redirect_with_message(&url, hx, jar, FEATURED_MESSAGE));
                    }
                    (form, Focus::None, Message::Success(FEATURED_MESSAGE.into()))
                }
                Err(err) => (form, Focus::None, Message::Error(err)),
            }
        }
        Operation::Delete => match api::post::delete(ctx.to_api(), form.path(), Json(form.to_delete_body())).await {
            Ok(Json(())) => return Ok(web::redirect_with_message("/posts", hx, jar, DELETED_MESSAGE)),
            Err(err) => (form, Focus::None, Message::Error(err)),
        },
    };

    if hx.full_page() {
        let saved_fields = [Field::Description, Field::Comments].into();
        let saved_post_future = get_post(ctx.clone(), updated_form.path(), &params, saved_fields);
        let neighbors_and_categories_future =
            get_neighbors_and_categories(ctx.clone(), updated_form.path(), &params, fields);
        let (saved_post, (neighbors, tag_categories, pool_categories)) =
            try_join!(saved_post_future, neighbors_and_categories_future)?;
        let page_info = PostPage {
            ctx,
            active_tab: Tab::Post,
            mode: Mode::Edit,
            description: saved_post.description().cloned()?,
            comments: saved_post.comments().cloned()?,
            post: updated_form,
            prev_post: neighbors.prev,
            next_post: neighbors.next,
            tag_categories,
            pool_categories,
            params,
            comment_state: None,
            focus,
            message,
        };
        EditTemplate(page_info).into_response()
    } else {
        EditFragmentTemplate {
            ctx,
            post: updated_form,
            params,
            focus,
            message,
        }
        .into_response()
    }
}

struct MergePage {
    ctx: Context,
    active_tab: Tab,
    post: PostInfo,
    target: Option<PostInfo>,
    merge_to: Option<Side>,
    content: Option<Side>,
    message: Message,
}

impl MergePage {
    fn sides(&self) -> [(Side, Option<&PostInfo>); 2] {
        [(Side::Left, Some(&self.post)), (Side::Right, self.target.as_ref())]
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/post/merge.html")]
struct MergeTemplate(MergePage);

#[derive(Deref, Template)]
#[template(path = "pages/post/merge.html", block = "merge")]
struct MergeFragmentTemplate(MergePage);

async fn merge(ctx: Context, path: Path<i64>, hx: HxRequest, jar: CookieJar) -> WebResult<Response> {
    let Json(post) = api::post::get(ctx.to_api(), path, Query(MERGE_FIELDS.into())).await?;
    let (jar, message) = web::redirect_message(jar);
    let page = MergePage {
        ctx,
        active_tab: Tab::Post,
        post,
        target: None,
        merge_to: None,
        content: None,
        message,
    };

    if hx.full_page() {
        MergeTemplate(page).into_response_with_jar(jar)
    } else {
        MergeFragmentTemplate(page).into_response_with_jar(jar)
    }
}

async fn merge_search(ctx: Context, hx: HxRequest, form: MergeSearchPathForm) -> WebResult<Html> {
    let post_future = api::post::get(ctx.to_api(), form.path(), Query(MERGE_FIELDS.into()));
    let target_future = api::post::get(ctx.to_api(), Path(form.target_id), Query(MERGE_FIELDS.into()));
    let (post, target) = join!(post_future, target_future);
    let (target, message) = match target {
        Ok(target) => (Some(target), Message::None),
        Err(err) => (None, Message::Error(err)),
    };

    let page = MergePage {
        ctx,
        active_tab: Tab::Post,
        post: post.map(|Json(post)| post)?,
        target: target.map(|Json(target)| target),
        merge_to: None,
        content: None,
        message,
    };
    if hx.full_page() {
        MergeTemplate(page).into_html()
    } else {
        MergeFragmentTemplate(page).into_html()
    }
}

async fn merge_submit(ctx: Context, hx: HxRequest, jar: CookieJar, form: MergePathForm) -> WebResult<Response> {
    let body = form.to_body();
    let merge_result = api::post::merge(ctx.to_api(), Query(MERGE_FIELDS.into()), Json(body)).await;
    let merge_error = match merge_result {
        Ok(Json(merged_post)) => {
            let post_id = merged_post.id()?;
            let url = format!("/post/{post_id}");
            return Ok(web::redirect_with_message(&url, hx, jar, MERGED_MESSAGE));
        }
        Err(err) => err,
    };

    let post_future = api::post::get(ctx.to_api(), form.path(), Query(MERGE_FIELDS.into()));
    let target_future = api::post::get(ctx.to_api(), Path(form.target_id), Query(MERGE_FIELDS.into()));
    let (post, target) = join!(post_future, target_future);
    let (target, message) = match target {
        Ok(target) => (Some(target), Message::Error(merge_error)),
        Err(err) => (None, Message::Error(err)),
    };

    let page = MergePage {
        ctx,
        active_tab: Tab::Post,
        post: post.map(|Json(post)| post)?,
        target: target.map(|Json(post)| post),
        merge_to: Some(form.merge_to),
        content: Some(form.content),
        message,
    };

    if hx.full_page() {
        MergeTemplate(page).into_response()
    } else {
        MergeFragmentTemplate(page).into_response()
    }
}
