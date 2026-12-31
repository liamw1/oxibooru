use crate::api::error::ApiError;
use crate::api::post::{PostCreateBody, ReverseSearchBody};
use crate::app::AppState;
use crate::config::{Action, Config};
use crate::extract::{HxRequest, Json, JsonOrMultipart, Path, Query, ResourceParams};
use crate::model::enums::PostSafety;
use crate::resource::NotRequested;
use crate::resource::post::Field;
use crate::web::context::Context;
use crate::web::form::upload::{Operation, SimilarPost, UploadForm, Uploadable};
use crate::web::form::{self, MultipartForm, UploadedFile};
use crate::web::{Html, IntoHtmlExt, Message, Tab, WebError, WebResult, url};
use crate::{api, web};
use askama::Template;
use axum::extract::{DefaultBodyLimit, Multipart};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use axum_extra::extract::CookieJar;
use strum::IntoEnumIterator;

pub const COPY_TAGS_DEFAULT: bool = false;
pub const ADD_RELATION_DEFAULT: bool = true;
pub const PAUSE_ON_ERROR_DEFAULT: bool = true;

pub fn routes() -> Router<AppState> {
    Router::new().route("/upload", routing::get(view))
}

pub fn upload_routes() -> Router<AppState> {
    // Many files can be uploaded at once, so the size limit is applied to each file instead of the whole request
    Router::new()
        .route("/upload", routing::post(submit))
        .route_layer(DefaultBodyLimit::disable())
}

#[derive(PartialEq, Eq)]
enum QueueState {
    Idle,
    Uploading,
    Stopped,
}

#[derive(Template)]
#[template(path = "pages/upload.html")]
struct UploadTemplate {
    ctx: Context,
    active_tab: Tab,
    form: UploadForm,
    state: QueueState,
    failures: Vec<Failure>,
    messages: Vec<Message>,
}

async fn view(ctx: Context) -> WebResult<Html> {
    UploadTemplate {
        ctx,
        active_tab: Tab::Upload,
        form: UploadForm::initialize(),
        state: QueueState::Idle,
        failures: Vec::new(),
        messages: Vec::new(),
    }
    .into_html()
}

struct Failure {
    name: String,
    error: ApiError,
}

fn add_files(ctx: &Context, form: &mut UploadForm, files: Vec<UploadedFile>) -> Vec<Failure> {
    let mut failures = Vec::new();
    for UploadedFile { file_name, token, .. } in files {
        match token.inspect_err(web::log_handled_error) {
            Ok(token) => form.push_upload(Uploadable::new(file_name, token, ctx.client.is_anon())),
            Err(error) => failures.push(Failure { name: file_name, error }),
        }
    }
    failures
}

async fn add_urls(ctx: &Context, form: &mut UploadForm) -> Vec<Failure> {
    let mut failures = Vec::new();
    for url in std::mem::take(&mut form.urls).split_whitespace() {
        match form::download(ctx, url).await.inspect_err(web::log_handled_error) {
            Ok(token) => {
                let mut uploadable = Uploadable::new(url.to_owned(), token, ctx.client.is_anon());
                uploadable.source = Some(url.to_owned());
                form.push_upload(uploadable);
            }
            Err(error) => failures.push(Failure {
                name: url.to_owned(),
                error,
            }),
        }
    }

    // Failed URLs are left in the form so that they can be corrected or retried
    let failed_urls: Vec<_> = failures.iter().map(|failure| failure.name.as_str()).collect();
    form.urls = failed_urls.join(" ");
    failures
}

enum Verdict {
    Proceed,
    Discard,
    Reject(String),
}

async fn check_for_similar(
    ctx: &Context,
    uploadable: &mut Uploadable,
    form: &UploadForm,
) -> Result<Verdict, NotRequested> {
    const FIELDS: [Field; 2] = [Field::Id, Field::ThumbnailUrl];

    if uploadable.has_similar {
        return Ok(Verdict::Proceed);
    }

    let body = ReverseSearchBody {
        content_token: Some(uploadable.token.clone()),
        content_url: None,
    };
    let search_result =
        api::post::reverse_search(ctx.to_api(), Query(FIELDS.into()), JsonOrMultipart::Json(body)).await;
    let search_result = match search_result.inspect_err(web::log_handled_error) {
        Ok(Json(search_result)) => search_result,
        Err(err) => return Ok(Verdict::Reject(err.to_string())),
    };

    if let Some(exact_post) = search_result.exact_post {
        return Ok(if form.skip_duplicates {
            Verdict::Discard
        } else {
            Verdict::Reject(format!("Post already uploaded (@{})", exact_post.id()?))
        });
    }
    if search_result.similar_posts.is_empty() || form.upload_similar {
        return Ok(Verdict::Proceed);
    }
    uploadable.has_similar = true;

    let similar_count = search_result.similar_posts.len();
    uploadable.similar_posts = search_result
        .similar_posts
        .into_iter()
        .map(|similar| {
            Ok(SimilarPost {
                post_id: similar.post.id()?,
                thumbnail_url: similar.post.thumbnail_url()?.clone(),
                distance: similar.distance,
                copy_tags: COPY_TAGS_DEFAULT,
                add_relation: ADD_RELATION_DEFAULT,
            })
        })
        .collect::<Result<_, NotRequested>>()?;
    Ok(Verdict::Reject(format!(
        "Found {similar_count} similar posts. You can resume or discard this upload."
    )))
}

async fn create_post(ctx: &Context, uploadable: &Uploadable) -> WebResult<()> {
    let mut tags = Vec::new();
    let mut relations = Vec::new();
    for similar_post in &uploadable.similar_posts {
        if similar_post.copy_tags {
            let params = ResourceParams::from([Field::Tags]);
            let Json(post) = api::post::get(ctx.to_api(), Path(similar_post.post_id), Query(params)).await?;
            for name in post.tags()?.iter().filter_map(|tag| tag.names.first()) {
                if !tags.contains(name) {
                    tags.push(name.clone());
                }
            }
        }
        if similar_post.add_relation {
            relations.push(similar_post.post_id);
        }
    }

    let body = PostCreateBody {
        safety: uploadable.safety,
        content_token: Some(uploadable.token.clone()),
        content_url: None,
        thumbnail_token: None,
        thumbnail_url: None,
        source: uploadable.source.clone(),
        description: None,
        relations: (!relations.is_empty()).then_some(relations),
        anonymous: Some(uploadable.anonymous || ctx.client.is_anon()),
        tags: (!tags.is_empty()).then_some(tags),
        notes: None,
        flags: None,
    };
    api::post::create(ctx.to_api(), Query([Field::Id].into()), JsonOrMultipart::Json(body))
        .await
        .map(|_| ())
        .map_err(WebError::from)
}

async fn upload_one(ctx: &Context, form: &mut UploadForm, index: usize) -> WebResult<bool> {
    const MISSING_CONTENT_MESSAGE: &str =
        "This file is no longer available. It may have already been posted. If not, remove it and add it again.";

    let Some(mut uploadable) = form.uploads.remove(&index) else {
        return Ok(true);
    };
    let is_missing = matches!(tokio::fs::try_exists(uploadable.token.path(&ctx.env)).await, Ok(false));
    let verdict = if is_missing {
        Verdict::Reject(MISSING_CONTENT_MESSAGE.to_owned())
    } else {
        check_for_similar(ctx, &mut uploadable, form).await?
    };
    let result = match verdict {
        Verdict::Proceed => match create_post(ctx, &uploadable).await {
            Ok(()) => Ok(()),
            Err(WebError::Api(err)) => {
                web::log_handled_error(&err);
                Err(err.to_string())
            }
            Err(err) => return Err(err),
        },
        Verdict::Discard => Ok(()),
        Verdict::Reject(message) => Err(message),
    };
    let succeeded = result.is_ok();
    if let Err(message) = result {
        uploadable.message = Some(message);
        form.uploads.insert(index, uploadable);
    }
    Ok(succeeded)
}

async fn upload_queue(ctx: &Context, hx: &HxRequest, form: &mut UploadForm) -> WebResult<bool> {
    while let Some(index) = form.next_pending_upload() {
        let succeeded = upload_one(ctx, form, index).await?;
        if !succeeded && form.pause_on_error {
            return Ok(true);
        }
        if hx.htmx() {
            break;
        }
    }
    Ok(false)
}

fn posts_redirect(config: &Config, hx: HxRequest, jar: CookieJar) -> Response {
    const POSTS_URL: &str = "posts";
    const UPLOADED_MESSAGE: &str = "Post uploaded.";

    // Uploads after the first are requested by an element that doesn't update the address bar,
    // so have HTMX navigate instead of following the redirect itself.
    if hx.htmx() {
        (web::with_flash(config, jar, UPLOADED_MESSAGE), [("HX-Location", POSTS_URL)], "").into_response()
    } else {
        web::redirect_with_message(config, POSTS_URL, hx, jar, UPLOADED_MESSAGE)
    }
}

async fn submit(ctx: Context, hx: HxRequest, jar: CookieJar, multipart: Multipart) -> WebResult<Response> {
    let is_file_field = |field_name: &str| field_name == "content";
    let verify_upload = |_: &str| ctx.verify_privilege(Action::UploadCreate);
    let MultipartForm::<UploadForm> { mut form, files } =
        form::parse_multipart(&ctx, multipart, is_file_field, verify_upload).await?;

    // The upload options are only rendered alongside a queue, so they keep their defaults until then
    if form.uploads.is_empty() {
        form.pause_on_error = PAUSE_ON_ERROR_DEFAULT;
    }

    let mut failures = add_files(&ctx, &mut form, files);
    if matches!(form.operation, Operation::Add | Operation::Upload) {
        failures.extend(add_urls(&ctx, &mut form).await);
    }

    let mut messages = Vec::new();
    let mut state = QueueState::Idle;
    let upload_count = form.uploads.len();
    match form.operation {
        Operation::Remove(index) => form.remove_upload(index),
        Operation::MoveUp(index) => form.move_upload_up(index),
        Operation::MoveDown(index) => form.move_upload_down(index),
        Operation::Add | Operation::Cancel => {}
        // Starting to upload would replace the page before the failures could be read
        Operation::Upload if !failures.is_empty() => {}
        Operation::Upload | Operation::Continue => {
            if let Operation::Upload = form.operation {
                form.clear_upload_messages();
            }

            let starting_with_htmx = hx.htmx() && form.operation == Operation::Upload;
            let paused = !starting_with_htmx && upload_queue(&ctx, &hx, &mut form).await?;
            let has_pending = form.next_pending_upload().is_some();
            if form.uploads.is_empty() {
                if upload_count > 0 && messages.is_empty() {
                    return Ok(posts_redirect(&ctx.config, hx, jar));
                }
            } else if has_pending && !paused {
                state = QueueState::Uploading;
            } else {
                state = QueueState::Stopped;
                messages.push(Message::Attention);
            }
        }
    }

    UploadTemplate {
        ctx,
        active_tab: Tab::Upload,
        form,
        state,
        failures,
        messages,
    }
    .into_response()
}
