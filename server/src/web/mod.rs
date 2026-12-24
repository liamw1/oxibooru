use crate::api::error::ApiError;
use crate::app::AppState;
use crate::extract::{Form, HxRequest, Path};
use crate::resource::NotRequested;
use crate::string;
use askama::Template;
use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRequest, FromRequestParts, Request};
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, VARY};
use axum::response::{Html as AxumHtml, IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use percent_encoding::NON_ALPHANUMERIC;
use serde::Serialize;
use serde_urlencoded::ser::Error as UrlSerializeError;
use std::borrow::{Borrow, Cow};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use thiserror::Error;
use tower_http::services::ServeDir;

mod autocomplete;
mod comment;
mod context;
mod cookie;
mod form;
mod gallery;
mod help;
mod home;
mod login;
mod markdown;
mod middleware;
mod pager;
mod password_reset;
mod pool;
mod pool_category;
mod post;
mod settings;
mod snapshot;
mod tag;
mod tag_category;
mod upload;
mod user;

#[derive(Debug, Error)]
#[error(transparent)]
pub enum WebError {
    Api(#[from] crate::api::error::ApiError),
    #[error("Cross-origin request blocked")]
    CrossOrigin,
    Template(#[from] askama::Error),
    Url(#[from] UrlSerializeError),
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

pub fn comment_create_url<T: Serialize>(post_id: impl Borrow<i64>, params: &T) -> Result<String, UrlSerializeError> {
    url(&format!("post/{}/comment", post_id.borrow()), params)
}

pub fn comment_edit_url<T: Serialize>(comment_id: impl Borrow<i64>, params: &T) -> Result<String, UrlSerializeError> {
    url(&format!("comment/{}/edit", comment_id.borrow()), params)
}

pub fn comment_delete_url<T: Serialize>(comment_id: impl Borrow<i64>, params: &T) -> Result<String, UrlSerializeError> {
    url(&format!("comment/{}/delete", comment_id.borrow()), params)
}

pub fn comment_score_url<T: Serialize>(comment_id: impl Borrow<i64>, params: &T) -> Result<String, UrlSerializeError> {
    url(&format!("comment/{}/score", comment_id.borrow()), params)
}

pub fn post_url<T: Serialize>(post_id: i64, params: &T) -> Result<String, UrlSerializeError> {
    let base = format!("post/{post_id}");
    url(&base, params)
}

pub fn post_edit_url<T: Serialize>(post_id: i64, params: &T) -> Result<String, UrlSerializeError> {
    let base = format!("post/{post_id}/edit");
    url(&base, params)
}

pub fn post_bulk_url<T: Serialize>(post_id: impl Borrow<i64>, params: &T) -> Result<String, UrlSerializeError> {
    url(&format!("post/{}/bulk", post_id.borrow()), params)
}

pub fn post_social_url<T: Serialize>(post_id: impl Borrow<i64>, params: &T) -> Result<String, UrlSerializeError> {
    url(&format!("post/{}/social", post_id.borrow()), params)
}

pub fn pool_url(name: &str) -> String {
    let encoded_name = percent_encoding::utf8_percent_encode(name, NON_ALPHANUMERIC);
    format!("pool/{encoded_name}")
}

pub fn pool_search_url(name: &str) -> String {
    let escaped_name = string::escape(name);
    let encoded_name = percent_encoding::utf8_percent_encode(&escaped_name, NON_ALPHANUMERIC);
    format!("posts?search-text=pool:{encoded_name}")
}

pub fn tag_url(name: &str) -> String {
    let encoded_name = percent_encoding::utf8_percent_encode(name, NON_ALPHANUMERIC);
    format!("tag/{encoded_name}")
}

pub fn user_url(name: &str) -> String {
    let encoded_name = percent_encoding::utf8_percent_encode(name, NON_ALPHANUMERIC);
    format!("user/{encoded_name}")
}

pub fn tag_search_url(name: &str) -> String {
    let escaped_name = string::escape(name);
    let encoded_name = percent_encoding::utf8_percent_encode(&escaped_name, NON_ALPHANUMERIC);
    format!("posts?search-text={encoded_name}")
}

pub fn routes(state: AppState) -> Router {
    // TODO: Remove
    dotenvy::from_filename("../.env").unwrap();
    let data_dir = std::env::var("MOUNT_DATA").unwrap();
    let static_dir = format!("{PROJECT_ROOT}/static");

    let max_upload_size = usize::try_from(state.config.limits.max_upload_size).unwrap_or(usize::MAX);
    let upload_limit = DefaultBodyLimit::max(max_upload_size);

    help::routes()
        .merge(comment::routes())
        .merge(gallery::routes())
        .merge(home::routes())
        .merge(login::routes())
        .merge(password_reset::routes())
        .merge(pool::routes())
        .merge(pool_category::routes())
        .merge(post::routes(upload_limit))
        .merge(settings::routes())
        .merge(snapshot::routes())
        .merge(tag::routes())
        .merge(tag_category::routes())
        .merge(upload::routes(upload_limit))
        .merge(user::routes(upload_limit))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::cross_origin_protection))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::convert_error))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::session))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::slow))
        .nest_service("/data", ServeDir::new(&data_dir))
        .nest_service("/static", ServeDir::new(&static_dir))
        .with_state(state)
}

type WebResult<T> = Result<T, WebError>;

const CSP: &str = "img-src 'self' data: https://gravatar.com";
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

fn url<T: Serialize>(base: &str, params: &T) -> Result<String, UrlSerializeError> {
    serde_urlencoded::to_string(params).map(|query_string| {
        if query_string.is_empty() {
            base.to_owned()
        } else {
            format!("{base}?{query_string}")
        }
    })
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
