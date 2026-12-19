use crate::api::comment::{CommentCreateBody, CommentUpdateBody};
use crate::api::error::ApiError;
use crate::app::AppState;
use crate::config::Action;
use crate::extract::{DeleteBody, Form, HxRequest, Json, Offset, Path, Query, RatingBody, ResourceParams};
use crate::model::enums::Rating;
use crate::resource::comment::{CommentInfo, Field as CommentField};
use crate::resource::post::{Field, Mode, PostInfo};
use crate::time::DateTime;
use crate::web::context::Context;
use crate::web::form::comment::{CreateForm, EditForm, Operation, ScoreForm};
use crate::web::pager::{Page, Pager, Scroll, ScrollParams};
use crate::web::post::MainParams;
use crate::web::{Html, IntoHtmlExt, Message, Tab, WebError, WebResult, markdown};
use crate::{api, time, web};
use askama::Template;
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize, Serializer};
use server_macros::Deref;
use std::borrow::Borrow;
use std::num::NonZeroU64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EditTab {
    Write,
    Preview,
}

pub struct NewDraft {
    pub post_id: i64,
    pub text: String,
    pub tab: EditTab,
    pub message: Message,
}

impl NewDraft {
    pub fn is_write(&self) -> bool {
        self.tab == EditTab::Write
    }

    pub fn is_preview(&self) -> bool {
        self.tab == EditTab::Preview
    }

    pub fn has_text(&self) -> bool {
        !self.text.is_empty()
    }
}

pub struct Draft {
    pub comment_id: i64,
    pub post_id: i64,
    pub text: String,
    pub version: DateTime,
    pub tab: EditTab,
    pub message: Message,
}

impl Draft {
    fn new(comment: &CommentInfo) -> WebResult<Self> {
        Ok(Self {
            comment_id: comment.id()?,
            post_id: comment.post_id()?,
            text: comment.text()?.to_string(),
            version: comment.version()?,
            tab: EditTab::Write,
            message: Message::None,
        })
    }

    pub fn differs_from(&self, original_text: &str) -> bool {
        self.text != original_text
    }
}

pub struct DeleteFailure {
    pub comment_id: i64,
    pub post_id: i64,
    pub error: ApiError,
}

pub enum CommentState {
    Create(NewDraft),
    Edit(Draft),
    DeleteFailed(DeleteFailure),
}

impl CommentState {
    fn post_id(&self) -> i64 {
        match self {
            Self::Create(draft) => draft.post_id,
            Self::Edit(draft) => draft.post_id,
            Self::DeleteFailed(failure) => failure.post_id,
        }
    }
}

pub fn new_draft(state: Option<&CommentState>) -> Option<&NewDraft> {
    match state {
        Some(CommentState::Create(draft)) => Some(draft),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(from = "LocationParams")]
pub enum Location {
    Post { mode: Mode, params: MainParams },
    Comments { offset: u64 },
}

impl Location {
    pub fn post(mode: impl Borrow<Mode>, params: &MainParams) -> Self {
        Self::Post {
            mode: *mode.borrow(),
            params: params.clone(),
        }
    }

    pub fn url(&self, comment: &CommentInfo) -> WebResult<String> {
        match self {
            Self::Post { mode, params } => {
                let post_id = comment.post_id()?;
                match mode {
                    Mode::View => web::post_url(post_id, params),
                    Mode::Edit => web::post_edit_url(post_id, params),
                }
                .map_err(WebError::from)
            }
            &Self::Comments { offset } => Ok(match offset {
                0 => String::from("comments"),
                offset => format!("comments?offset={offset}"),
            }),
        }
    }

    fn redirect_url(&self, comment: &CommentInfo) -> WebResult<String> {
        let comment_id = comment.id()?;
        // Absolute because browsers resolve redirects against the request URL, not <base href>
        // TODO: Generalize
        self.url(comment).map(|url| format!("/{url}#comment-{comment_id}"))
    }

    async fn render(self, ctx: Context, post_id: i64, state: CommentState) -> WebResult<Html> {
        match self {
            Self::Post { mode, params } => {
                web::post::render_with_comment_state(ctx, post_id, mode, params, state).await
            }
            Self::Comments { offset } => render_list(ctx, Offset::new(Some(offset)), None, Some(state)).await,
        }
    }
}

impl From<LocationParams> for Location {
    fn from(value: LocationParams) -> Self {
        match value.on {
            LocationKind::Post => Self::Post {
                mode: Mode::View,
                params: value.params,
            },
            LocationKind::PostEdit => Self::Post {
                mode: Mode::Edit,
                params: value.params,
            },
            LocationKind::Comments => Self::Comments { offset: value.offset },
        }
    }
}

impl Serialize for Location {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (on, offset, params) = match self {
            Self::Post {
                mode: Mode::View,
                params,
            } => (LocationKind::Post, 0, Some(params)),
            Self::Post {
                mode: Mode::Edit,
                params,
            } => (LocationKind::PostEdit, 0, Some(params)),
            &Self::Comments { offset } => (LocationKind::Comments, offset, None),
        };

        let params = params.cloned().unwrap_or_default();
        LocationParams { on, offset, params }.serialize(serializer)
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/comments", routing::get(list))
        .route("/comment/{comment_id}/edit", routing::get(edit).post(edit_submit))
        .route("/comment/{comment_id}/delete", routing::post(delete_submit))
        .route("/comment/{comment_id}/score", routing::post(score_submit))
        .route("/post/{post_id}/comment", routing::post(create_submit))
}

const LIMIT: NonZeroU64 = NonZeroU64::new(10).unwrap();

const COMMENT_FIELDS: [CommentField; 8] = [
    CommentField::Version,
    CommentField::Id,
    CommentField::PostId,
    CommentField::Text,
    CommentField::CreationTime,
    CommentField::User,
    CommentField::Score,
    CommentField::OwnScore,
];

const SCORE_FIELDS: [CommentField; 4] = [
    CommentField::Id,
    CommentField::PostId,
    CommentField::Score,
    CommentField::OwnScore,
];

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum LocationKind {
    #[default]
    Post,
    PostEdit,
    Comments,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct LocationParams {
    #[serde(default)]
    on: LocationKind,
    #[serde(default, skip_serializing_if = "web::is_zero")]
    offset: u64,
    #[serde(flatten)]
    params: MainParams,
}

struct ListPage<'a> {
    ctx: Context,
    active_tab: Tab,
    posts: Vec<PostInfo>,
    pager: Pager<'a, ()>,
    location: Location,
    comment_state: Option<CommentState>,
}

#[derive(Deref, Template)]
#[template(path = "pages/comment/list.html")]
struct ListTemplate<'a>(ListPage<'a>);

#[derive(Deref, Template)]
#[template(path = "pages/comment/list.html", block = "page")]
struct ListFragmentTemplate<'a>(ListPage<'a>);

async fn render_list(
    ctx: Context,
    offset: Offset,
    scroll: Option<Scroll>,
    comment_state: Option<CommentState>,
) -> WebResult<Html> {
    const BASE_QUERY: &str = "sort:comment-date comment-count:1..";
    const FIELDS: [Field; 3] = [Field::Id, Field::ThumbnailUrl, Field::Comments];

    let list_query = match ctx.settings.safety_filter.query_filter() {
        Some(filter) => format!("{BASE_QUERY} {filter}"),
        None => BASE_QUERY.to_owned(),
    };
    let resource_params = Query(ResourceParams {
        query: Some(list_query),
        fields: FIELDS.into(),
    });
    let page_params = Query(offset.to_page_params(LIMIT));
    let Json(response) = api::post::list(ctx.to_api(), resource_params, page_params).await?;
    let mut posts = response.results;

    // The post may have moved off this page, or not be on the list at all
    if let Some(state) = &comment_state
        && !posts.iter().any(|post| post.id().is_ok_and(|id| id == state.post_id()))
    {
        let Json(post) = api::post::get(ctx.to_api(), Path(state.post_id()), Query(FIELDS.into())).await?;
        posts.push(post);
    }

    let pager = Pager::build("comments", &(), page_params, response.total, ctx.settings.endless_scroll, scroll);
    let page = ListPage {
        ctx,
        active_tab: Tab::Comment,
        posts,
        pager,
        location: Location::Comments {
            offset: page_params.offset.unwrap_or(0),
        },
        comment_state,
    };
    match scroll {
        Some(_) => ListFragmentTemplate(page).into_html(),
        None => ListTemplate(page).into_html(),
    }
}

async fn list(
    ctx: Context,
    Query(offset): Query<Offset>,
    Query(ScrollParams { scroll }): Query<ScrollParams>,
) -> WebResult<Html> {
    render_list(ctx, offset, scroll, None).await
}

#[derive(Template)]
#[template(path = "partials/comment.html")]
struct CommentTemplate {
    ctx: Context,
    comment: CommentInfo,
    comment_state: Option<CommentState>,
    location: Location,
}

async fn render(
    hx: &HxRequest,
    ctx: Context,
    location: Location,
    comment: CommentInfo,
    comment_state: Option<CommentState>,
) -> WebResult<Response> {
    if hx.full_page()
        && let Some(state) = comment_state
    {
        return location
            .render(ctx, comment.post_id()?, state)
            .await
            .map(IntoResponse::into_response);
    }

    CommentTemplate {
        ctx,
        comment,
        comment_state,
        location,
    }
    .into_response()
}

async fn get_comment(ctx: Context, comment_id: i64) -> WebResult<CommentInfo> {
    let Json(comment) = api::comment::get(ctx.to_api(), Path(comment_id), Query(COMMENT_FIELDS.into())).await?;
    Ok(comment)
}

async fn edit(
    ctx: Context,
    Path(comment_id): Path<i64>,
    Query(location): Query<Location>,
    hx: HxRequest,
) -> WebResult<Response> {
    let comment = get_comment(ctx.clone(), comment_id).await?;
    let draft = Draft::new(&comment)?;
    render(&hx, ctx, location, comment, Some(CommentState::Edit(draft))).await
}

async fn edit_submit(
    ctx: Context,
    Path(comment_id): Path<i64>,
    Query(location): Query<Location>,
    hx: HxRequest,
    jar: CookieJar,
    Form(form): Form<EditForm>,
) -> WebResult<Response> {
    let (tab, message) = match form.operation {
        Operation::Write => (EditTab::Write, Message::None),
        Operation::Preview => (EditTab::Preview, Message::None),
        Operation::Cancel => {
            let comment = get_comment(ctx.clone(), comment_id).await?;
            return if hx.full_page() {
                let redirect_url = location.redirect_url(&comment)?;
                Ok(web::redirect(&redirect_url, hx, jar))
            } else {
                render(&hx, ctx, location, comment, None).await
            };
        }
        Operation::Save => {
            let params = Query(COMMENT_FIELDS.into());
            let body = Json(CommentUpdateBody {
                version: form.version,
                text: form.text.clone(),
            });
            match api::comment::update(ctx.to_api(), Path(comment_id), params, body).await {
                Ok(Json(comment)) => {
                    return if hx.full_page() {
                        let redirect_url = location.redirect_url(&comment)?;
                        Ok(web::redirect(&redirect_url, hx, jar))
                    } else {
                        render(&hx, ctx, location, comment, None).await
                    };
                }
                Err(err) => (EditTab::Write, Message::Error(err)),
            }
        }
    };

    let comment = get_comment(ctx.clone(), comment_id).await?;

    // Keep the original version so conflicting edits are still detected on save
    let draft = Draft {
        comment_id,
        post_id: comment.post_id()?,
        text: form.text,
        version: form.version,
        tab,
        message,
    };
    render(&hx, ctx, location, comment, Some(CommentState::Edit(draft))).await
}

async fn delete_submit(
    ctx: Context,
    Path(comment_id): Path<i64>,
    Query(location): Query<Location>,
    hx: HxRequest,
    jar: CookieJar,
    Form(body): Form<DeleteBody>,
) -> WebResult<Response> {
    let comment = get_comment(ctx.clone(), comment_id).await?;
    match api::comment::delete(ctx.to_api(), Path(comment_id), Json(body)).await {
        Ok(Json(())) => Ok(if hx.full_page() {
            let redirect_url = format!("/{}", location.url(&comment)?);
            web::redirect(&redirect_url, hx, jar)
        } else {
            Html(String::new()).into_response()
        }),
        Err(err) => {
            let failure = DeleteFailure {
                comment_id,
                post_id: comment.post_id()?,
                error: err,
            };
            render(&hx, ctx, location, comment, Some(CommentState::DeleteFailed(failure))).await
        }
    }
}

#[derive(Template)]
#[template(path = "partials/comment_score.html")]
struct ScoreTemplate {
    comment: CommentInfo,
    location: Location,
}

async fn score_submit(
    ctx: Context,
    Path(comment_id): Path<i64>,
    Query(location): Query<Location>,
    hx: HxRequest,
    jar: CookieJar,
    Form(form): Form<ScoreForm>,
) -> WebResult<Response> {
    let score = Rating::from(form.operation);
    let body = Json(RatingBody { score });
    let Json(comment) = api::comment::rate(ctx.to_api(), Path(comment_id), Query(SCORE_FIELDS.into()), body).await?;

    if hx.full_page() {
        let redirect_url = location.redirect_url(&comment)?;
        Ok(web::redirect(&redirect_url, hx, jar))
    } else {
        ScoreTemplate { comment, location }.into_response()
    }
}

#[derive(Template)]
#[template(path = "partials/post/comment_form.html")]
struct CommentFormTemplate {
    ctx: Context,
    post_id: i64,
    location: Location,
    comment_state: Option<CommentState>,
}

#[derive(Template)]
#[template(path = "partials/post/comments.html")]
struct CommentsTemplate {
    ctx: Context,
    post_id: i64,
    location: Location,
    comments: Vec<CommentInfo>,
    comment_state: Option<CommentState>,
}

async fn create_submit(
    ctx: Context,
    Path(post_id): Path<i64>,
    Query(location): Query<Location>,
    hx: HxRequest,
    jar: CookieJar,
    Form(form): Form<CreateForm>,
) -> WebResult<Response> {
    let (text, tab, message) = match form.operation {
        Operation::Write | Operation::Cancel => (form.text, EditTab::Write, Message::None),
        Operation::Preview => (form.text, EditTab::Preview, Message::None),
        Operation::Save => {
            let body = Json(CommentCreateBody {
                post_id,
                text: form.text.clone(),
            });
            match api::comment::create(ctx.to_api(), Query(COMMENT_FIELDS.into()), body).await {
                Ok(Json(comment)) => {
                    if hx.full_page() {
                        let redirect_url = location.redirect_url(&comment)?;
                        return Ok(web::redirect(&redirect_url, hx, jar));
                    }
                    let Json(post) =
                        api::post::get(ctx.to_api(), Path(post_id), Query([Field::Comments].into())).await?;
                    return CommentsTemplate {
                        ctx,
                        post_id,
                        location,
                        comments: post.comments().cloned()?,
                        comment_state: None,
                    }
                    .render()
                    .map(|html| {
                        ([("HX-Retarget", "#post-comments"), ("HX-Reswap", "outerHTML")], Html(html)).into_response()
                    })
                    .map_err(WebError::from);
                }
                Err(err) => (form.text, EditTab::Write, Message::Error(err)),
            }
        }
    };

    let state = CommentState::Create(NewDraft {
        post_id,
        text,
        tab,
        message,
    });
    if hx.full_page() {
        return location
            .render(ctx, post_id, state)
            .await
            .map(IntoResponse::into_response);
    }

    CommentFormTemplate {
        ctx,
        post_id,
        location,
        comment_state: Some(state),
    }
    .into_response()
}
