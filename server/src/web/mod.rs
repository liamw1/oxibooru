use crate::api;
use crate::api::error::{ApiError, ApiResult};
use crate::app::{self, AppState};
use crate::config::{Action, Config, Env};
use crate::extract::{Form, HxRequest, Json, Path, Query};
use crate::filesystem::Directory;
use crate::model::settings::BrowsingSettings;
use crate::resource::NotRequested;
use crate::resource::pool_category::{Field as PoolCategoryField, PoolCategoryInfo};
use crate::resource::tag_category::{Field as TagCategoryField, TagCategoryInfo};
use crate::web::context::Context;
use askama::Template;
use axum::Router;
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, VARY};
use axum::response::{Html as AxumHtml, IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use percent_encoding::NON_ALPHANUMERIC;
use std::borrow::{Borrow, Cow};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use thiserror::Error;
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;
use tracing::error;

mod autocomplete;
mod context;
mod cookie;
mod form;
mod handler;
mod markdown;
mod middleware;
mod pager;
mod url;

#[derive(Debug, Error)]
#[error(transparent)]
pub enum WebError {
    Api(#[from] crate::api::error::ApiError),
    #[error("Cross-origin request blocked")]
    CrossOrigin,
    Template(#[from] askama::Error),
    Url(#[from] serde_urlencoded::ser::Error),
}

impl WebError {
    fn status_code(&self) -> StatusCode {
        match self {
            Self::Api(err) => err.status_code(),
            Self::CrossOrigin => StatusCode::FORBIDDEN,
            Self::Template(_) | Self::Url(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl From<NotRequested> for WebError {
    fn from(value: NotRequested) -> Self {
        WebError::Template(value.into())
    }
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        let mut response = self.status_code().into_response();
        response.extensions_mut().insert(Arc::new(self));
        response
    }
}

pub fn routes(state: AppState) -> Router {
    let static_dir = format!("{PROJECT_ROOT}/static");

    handler::routes(&state)
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), api::middleware::post_to_webhooks))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::cross_origin_protection))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::convert_error))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::session))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::slow))
        .route_layer(axum::middleware::from_fn(middleware::log_error))
        .route_layer(TraceLayer::new_for_http())
        .route_layer(app::compression_layer())
        .nest("/data", data_routes(&state.env))
        .merge(file_routes("/static", ServeDir::new(&static_dir).precompressed_gzip(), REVALIDATE))
        .with_state(state)
}

type WebResult<T> = Result<T, WebError>;

const CSP: &str = "img-src 'self' data: https://gravatar.com";
const FLASH_COOKIE: &str = "flash";
const PROJECT_ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// Cache policy for files that can be replaced without their URL changing.
const REVALIDATE: &str = "no-cache";

trait IntoHtmlExt {
    fn into_html(self) -> WebResult<Html>;
    fn into_response(self) -> WebResult<Response>;
    fn into_response_with_jar(self, jar: CookieJar) -> WebResult<Response>;
}

impl<T: Template> IntoHtmlExt for T {
    fn into_html(self) -> WebResult<Html> {
        self.render().map(Html).map_err(WebError::from)
    }

    fn into_response(self) -> WebResult<Response> {
        self.into_html().map(IntoResponse::into_response)
    }

    fn into_response_with_jar(self, jar: CookieJar) -> WebResult<Response> {
        self.into_html().map(|html| (jar, html).into_response())
    }
}

#[derive(PartialEq, Eq)]
enum Tab {
    Home,
    Post,
    Upload,
    Comment,
    Tag,
    Pool,
    User,
    Account,
    Login,
    Help,
    Settings,
    None,
}

struct Html(String);

impl IntoResponse for Html {
    fn into_response(self) -> Response {
        // Images from other sites (e.g. in user Markdown) would reveal viewers' IPs to whoever hosts them
        let headers = [
            (CACHE_CONTROL, "no-store"),
            (VARY, "HX-Request-Type"),
            (CONTENT_SECURITY_POLICY, CSP),
        ];
        (headers, AxumHtml(self.0)).into_response()
    }
}

enum Message {
    None,
    Success(Cow<'static, str>),
    Attention,
    Error(ApiError),
}

impl Message {
    fn error(err: ApiError) -> Self {
        log_handled_error(&err);
        Self::Error(err)
    }
}

struct PathForm<P, F> {
    path: P,
    form: F,
}

impl<P: Clone, F> PathForm<P, F> {
    pub fn path(&self) -> Path<P> {
        Path(self.path.clone())
    }
}

impl<P, F> Deref for PathForm<P, F> {
    type Target = F;
    fn deref(&self) -> &Self::Target {
        &self.form
    }
}

impl<P, F> DerefMut for PathForm<P, F> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.form
    }
}

impl<S, P, F> FromRequest<S> for PathForm<P, F>
where
    S: Send + Sync,
    P: Send,
    Path<P>: FromRequestParts<S, Rejection = ApiError>,
    Form<F>: FromRequest<S, Rejection = ApiError>,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let (mut parts, body) = req.into_parts();
        let Path(path) = Path::from_request_parts(&mut parts, state).await?;

        let req = Request::from_parts(parts, body);
        let Form(form) = Form::from_request(req, state).await?;
        Ok(Self { path, form })
    }
}

async fn get_pool_categories(ctx: Context) -> ApiResult<Vec<PoolCategoryInfo>> {
    const FIELDS: [PoolCategoryField; 2] = [PoolCategoryField::Name, PoolCategoryField::Color];

    // Return empty list here so that unprivilege users get unstyled pool instead of errors
    if !ctx.has_privilege(Action::PoolCategoryView) || !ctx.has_privilege(Action::PoolCategoryList) {
        return Ok(Vec::new());
    }
    api::pool_category::list(ctx.to_api(), Query(FIELDS.into()))
        .await
        .map(|Json(response)| response.results)
}

async fn get_tag_categories(ctx: Context) -> ApiResult<Vec<TagCategoryInfo>> {
    const FIELDS: [TagCategoryField; 2] = [TagCategoryField::Name, TagCategoryField::Color];

    // Return empty list here so that unprivilege users get unstyled tags instead of errors
    if !ctx.has_privilege(Action::TagCategoryView) || !ctx.has_privilege(Action::TagCategoryList) {
        return Ok(Vec::new());
    }
    api::tag_category::list(ctx.to_api(), Query(FIELDS.into()))
        .await
        .map(|Json(response)| response.results)
}

async fn save_settings(ctx: &Context, jar: CookieJar, settings: BrowsingSettings) -> WebResult<CookieJar> {
    let Some(user_id) = ctx.client.id else {
        return Ok(jar.add(cookie::settings::to_cookie(&ctx.config, &settings)));
    };
    let mut conn = ctx.connection_pool.get().await.map_err(ApiError::from)?;
    settings.save(conn.as_mut(), user_id).map_err(ApiError::from)?;
    Ok(jar)
}

fn log_handled_error(err: &ApiError) {
    error!(
        status = err.status_code().as_u16(),
        error = %err,
        "request failed with"
    );
}

fn is_zero(value: impl Borrow<u64>) -> bool {
    *value.borrow() == 0
}

fn redirect(config: &Config, relative_url: &str, hx: HxRequest, jar: CookieJar) -> Response {
    // Absolute because browsers resolve redirects against the request URL, not <base href>
    let url = url::absolute(config.base_path(), relative_url);
    if hx.full_page() {
        (jar, Redirect::to(&url)).into_response()
    } else {
        (jar, [("HX-Redirect", url)], "").into_response()
    }
}

fn redirect_with_message(
    config: &Config,
    relative_url: &str,
    hx: HxRequest,
    jar: CookieJar,
    message: &str,
) -> Response {
    redirect(config, relative_url, hx, with_flash(config, jar, message))
}

fn with_flash(config: &Config, jar: CookieJar, message: &str) -> CookieJar {
    let value = percent_encoding::utf8_percent_encode(message, NON_ALPHANUMERIC).to_string();
    let flash = Cookie::build((FLASH_COOKIE, value))
        .path(config.cookie_path())
        .http_only(true)
        .same_site(SameSite::Strict)
        .build();
    jar.add(flash)
}

fn redirect_message(config: &Config, jar: CookieJar) -> (CookieJar, Message) {
    let message = jar
        .get(FLASH_COOKIE)
        .and_then(|cookie| percent_encoding::percent_decode_str(cookie.value()).decode_utf8().ok())
        .filter(|message| !message.is_empty())
        .map_or(Message::None, |message| Message::Success(Cow::Owned(message.into_owned())));
    (jar.remove(Cookie::build(FLASH_COOKIE).path(config.cookie_path())), message)
}

fn data_routes(env: &Env) -> Router<AppState> {
    // These are private so that shared caches don't keep serving posts after they've been deleted
    const ONE_DAY: &str = "private, max-age=86400";
    const IMMUTABLE: &str = "private, max-age=31536000, immutable";

    // Routes are matched before percent-decoding, so serving the whole data directory and blocking `deleted-posts`
    // could be bypassed with a URL like `/data/%64eleted-posts`
    const PUBLIC_DIRECTORIES: [(Directory, &str); 5] = [
        (Directory::Avatars, REVALIDATE),
        (Directory::CustomThumbnails, REVALIDATE),
        (Directory::GeneratedThumbnails, ONE_DAY), // Admins can regenerate these in place
        (Directory::Posts, IMMUTABLE),
        (Directory::TemporaryUploads, ONE_DAY),
    ];

    PUBLIC_DIRECTORIES
        .into_iter()
        .fold(Router::new(), |router, (directory, cache_policy)| {
            router.merge(file_routes(&format!("/{directory}"), ServeDir::new(env.path(directory)), cache_policy))
        })
}

fn file_routes(path: &str, files: ServeDir, cache_policy: &'static str) -> Router<AppState> {
    Router::new()
        .nest_service(path, files)
        .route_layer(axum::middleware::from_fn_with_state(cache_policy, middleware::cache_control))
}
