use crate::api;
use crate::api::error::{ApiError, ApiResult};
use crate::app::AppState;
use crate::config::Action;
use crate::extract::{Form, HxRequest, Json, Path, Query};
use crate::model::settings::BrowsingSettings;
use crate::resource::NotRequested;
use crate::resource::pool_category::{Field as PoolCategoryField, PoolCategoryInfo};
use crate::resource::tag_category::{Field as TagCategoryField, TagCategoryInfo};
use crate::web::context::Context;
use askama::Template;
use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRequest, FromRequestParts, Request};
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
    // TODO: Remove
    dotenvy::from_filename("../.env").unwrap();
    let data_dir = std::env::var("MOUNT_DATA").unwrap();
    let static_dir = format!("{PROJECT_ROOT}/static");

    let max_upload_size = usize::try_from(state.config.limits.max_upload_size).unwrap_or(usize::MAX);
    let upload_limit = DefaultBodyLimit::max(max_upload_size);

    handler::routes(upload_limit)
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::cross_origin_protection))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::convert_error))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::session))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::slow))
        .nest_service("/data", ServeDir::new(&data_dir))
        .nest_service("/static", ServeDir::new(&static_dir).precompressed_gzip())
        .with_state(state)
}

type WebResult<T> = Result<T, WebError>;

const CSP: &str = "img-src 'self' blob: data: https://gravatar.com";
const FLASH_COOKIE: &str = "flash";
const PROJECT_ROOT: &str = env!("CARGO_MANIFEST_DIR");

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

fn is_zero(value: impl Borrow<u64>) -> bool {
    *value.borrow() == 0
}

enum Message {
    None,
    Success(Cow<'static, str>),
    Attention,
    Error(ApiError),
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
        return Ok(jar.add(cookie::settings::to_cookie(&settings)));
    };
    let mut conn = ctx.connection_pool.get().await.map_err(ApiError::from)?;
    settings.save(conn.as_mut(), user_id).map_err(ApiError::from)?;
    Ok(jar)
}

fn redirect(relative_url: &str, hx: HxRequest, jar: CookieJar) -> Response {
    // Absolute because browsers resolve redirects against the request URL, not <base href>
    // TODO: Generate using base URL
    // TODO: Sanitize relative_url, since browsers treat a leading `/\` as the start of another host
    let url = format!("/{}", relative_url.trim_start_matches('/'));
    if hx.full_page() {
        (jar, Redirect::to(&url)).into_response()
    } else {
        (jar, [("HX-Redirect", url)], "").into_response()
    }
}

fn redirect_with_message(relative_url: &str, hx: HxRequest, jar: CookieJar, message: &str) -> Response {
    redirect(relative_url, hx, with_flash(jar, message))
}

fn with_flash(jar: CookieJar, message: &str) -> CookieJar {
    let value = percent_encoding::utf8_percent_encode(message, NON_ALPHANUMERIC).to_string();
    let flash = Cookie::build((FLASH_COOKIE, value))
        .path("/") // TODO: Adjust to base URL
        .http_only(true)
        .same_site(SameSite::Strict)
        .build();
    jar.add(flash)
}

fn redirect_message(jar: CookieJar) -> (CookieJar, Message) {
    let message = jar
        .get(FLASH_COOKIE)
        .and_then(|cookie| percent_encoding::percent_decode_str(cookie.value()).decode_utf8().ok())
        .filter(|message| !message.is_empty())
        .map_or(Message::None, |message| Message::Success(Cow::Owned(message.into_owned())));
    (jar.remove(Cookie::build(FLASH_COOKIE).path("/")), message) // TODO: Adjust to base URL
}
