use crate::api::error::ApiError;
use crate::app::AppState;
use crate::auth::Client;
use crate::auth::session::{self, SESSION_COOKIE, Session};
use crate::config::Action;
use crate::extract::HxRequest;
use crate::model::enums::SessionKind;
use crate::web::context::Context;
use crate::web::{self, IntoHtmlExt, Tab, WebError, cookie, url};
use ::url::Url;
use askama::Template;
use axum::extract::{Request, State};
use axum::http::header::{CACHE_CONTROL, HOST, ORIGIN, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use std::fmt::{Display, Formatter};
use std::sync::Arc;
use std::time::Duration;
use tracing::error;

pub async fn session(State(state): State<AppState>, jar: CookieJar, mut req: Request, next: Next) -> Response {
    let token = jar.get(SESSION_COOKIE).map(|cookie| cookie.value().to_owned());
    let session = async {
        let Some(token) = token.as_deref() else {
            return Ok(Session::anon());
        };
        let mut conn = state.connection_pool.get().await?;
        session::authenticate(conn.as_mut(), &state.config, token).map_err(ApiError::from)
    }
    .await;

    let Session {
        client,
        client_user,
        settings,
        refresh_cookie,
    } = match session {
        Ok(session) => session,
        Err(err) => {
            let ctx = Context {
                state,
                client: Client::anon(),
                client_user: None,
                settings: cookie::settings::from_jar(&jar).unwrap_or_default(),
            };
            return error_page(ctx, err.into_response());
        }
    };
    let settings = settings.unwrap_or_else(|| cookie::settings::from_jar(&jar).unwrap_or_default());

    req.extensions_mut().insert(client);
    req.extensions_mut().insert(client_user);
    req.extensions_mut().insert(settings);
    let response = next.run(req).await;

    let Some(token) = token else {
        return response;
    };
    if sets_session_cookie(&response) {
        return response;
    }
    let jar = if client.is_anon() {
        jar.remove(session::removal_cookie(&state.config))
    } else if refresh_cookie {
        jar.add(session::cookie(&state.config, token, SessionKind::Persistent))
    } else {
        return response;
    };
    (jar, response).into_response()
}

pub async fn cross_origin_protection(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if is_same_origin_request(req.method(), req.headers(), state.config.domain.as_ref()) {
        next.run(req).await
    } else {
        WebError::CrossOrigin.into_response()
    }
}

pub async fn convert_error(ctx: Context, hx: HxRequest, jar: CookieJar, req: Request, next: Next) -> Response {
    let return_path = (req.method() == Method::GET)
        .then(|| req.uri().path_and_query())
        .flatten()
        .map(|path| path.as_str().to_owned());
    let response = next.run(req).await;

    let api_error = ErrorResponse::from_response(&response).and_then(|error| error.as_api_error());
    if ctx.client.is_anon() && matches!(api_error, Some(ApiError::InsufficientPrivileges | ApiError::NotLoggedIn)) {
        let login_url = web::url::login(return_path.as_deref());
        return web::redirect(&ctx.config, &login_url, hx, jar);
    }
    error_page(ctx, response)
}

pub async fn log_error(req: Request, next: Next) -> Response {
    let response = next.run(req).await;

    if let Some(err) = ErrorResponse::from_response(&response) {
        error!(
            status = response.status().as_u16(),
            error = %err,
            "request failed with"
        );
    }
    response
}

pub async fn cache_control(State(cache_policy): State<&'static str>, req: Request, next: Next) -> Response {
    let mut response = next.run(req).await;
    if response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED {
        response
            .headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static(cache_policy));
    }
    response
}

pub async fn slow(State(state): State<AppState>, req: Request, next: Next) -> Response {
    const DELAY: Duration = Duration::from_secs(2);
    if state.config.args.slow {
        tokio::time::sleep(DELAY).await;
    }
    next.run(req).await
}

enum ErrorResponse<'a> {
    Api(&'a ApiError),
    Web(&'a WebError),
}

impl<'a> ErrorResponse<'a> {
    fn from_response(response: &'a Response) -> Option<Self> {
        if let Some(err) = response.extensions().get::<Arc<WebError>>() {
            Some(Self::Web(err))
        } else {
            response.extensions().get::<Arc<ApiError>>().map(|err| Self::Api(err))
        }
    }

    fn as_api_error(&self) -> Option<&'a ApiError> {
        match *self {
            Self::Api(err) | Self::Web(WebError::Api(err)) => Some(err),
            Self::Web(_) => None,
        }
    }
}

impl Display for ErrorResponse<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Api(err) => err.fmt(f),
            Self::Web(err) => err.fmt(f),
        }
    }
}

#[derive(Template)]
#[template(path = "pages/error.html")]
struct ErrorTemplate<'a> {
    ctx: Context,
    active_tab: Tab,
    error: ErrorResponse<'a>,
}

fn error_page(ctx: Context, response: Response) -> Response {
    let Some(error) = ErrorResponse::from_response(&response) else {
        return response;
    };

    let html = ErrorTemplate {
        ctx,
        active_tab: Tab::None,
        error,
    }
    .into_html()
    .expect("Error template should never fail");

    // Override target in case error happens when client expects HTML fragment
    let headers = [("HX-Retarget", "body"), ("HX-Reswap", "innerHTML")];
    // Extensions are kept so that `log_error` can still see the error
    (response.status(), response.extensions().clone(), headers, html).into_response()
}

fn sets_session_cookie(response: &Response) -> bool {
    response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter_map(|value| value.split_once('='))
        .any(|(name, _)| name.trim() == SESSION_COOKIE)
}

fn is_same_origin_request(method: &Method, headers: &HeaderMap, configured_domain: Option<&Url>) -> bool {
    if matches!(*method, Method::GET | Method::HEAD) {
        return true;
    }

    if let Some(fetch_site) = headers.get("sec-fetch-site") {
        return matches!(fetch_site.as_bytes(), b"same-origin" | b"none");
    }

    let Some(origin) = headers
        .get(ORIGIN)
        .and_then(|origin| origin.to_str().ok())
        .and_then(|origin| Url::parse(origin).ok())
    else {
        return false;
    };

    let matches_host = headers
        .get(HOST)
        .and_then(|host| host.to_str().ok())
        .is_some_and(|host| host.eq_ignore_ascii_case(origin.authority()));
    let matches_domain = configured_domain.is_some_and(|domain| domain.origin() == origin.origin());
    matches_host || matches_domain
}

#[cfg(test)]
mod test {
    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|&(name, value)| (name.parse().unwrap(), HeaderValue::from_static(value)))
            .collect()
    }

    fn allowed(method: &Method, pairs: &[(&'static str, &'static str)]) -> bool {
        is_same_origin_request(method, &headers(pairs), None)
    }

    #[test]
    fn safe_methods_always_allowed() {
        let cross_site = [("sec-fetch-site", "cross-site"), ("origin", "https://evil.example")];
        assert!(allowed(&Method::GET, &cross_site));
        assert!(allowed(&Method::HEAD, &cross_site));
    }

    #[test]
    fn fetch_metadata() {
        assert!(allowed(&Method::POST, &[("sec-fetch-site", "none")]));
        assert!(allowed(&Method::POST, &[("sec-fetch-site", "same-origin")]));
        assert!(!allowed(&Method::POST, &[("sec-fetch-site", "same-site")]));
        assert!(!allowed(&Method::POST, &[("sec-fetch-site", "cross-site")]));

        // Sec-Fetch-Site takes precedence over a matching Origin
        let spoofed = [
            ("sec-fetch-site", "cross-site"),
            ("origin", "http://localhost:8080"),
            ("host", "localhost:8080"),
        ];
        assert!(!allowed(&Method::POST, &spoofed));
    }

    #[test]
    fn origin_fallback() {
        assert!(allowed(&Method::POST, &[("origin", "http://localhost:8080"), ("host", "localhost:8080")]));
        assert!(allowed(&Method::POST, &[("origin", "https://Example.com"), ("host", "example.com")]));
        assert!(allowed(&Method::POST, &[("origin", "http://[::1]:8080"), ("host", "[::1]:8080")]));

        assert!(!allowed(&Method::POST, &[]));
        assert!(!allowed(&Method::POST, &[("origin", "http://localhost:8081"), ("host", "localhost:8080")]));
        assert!(!allowed(&Method::POST, &[("origin", "https://evil.example"), ("host", "example.com")]));
        assert!(!allowed(&Method::POST, &[("origin", "https://sub.example.com"), ("host", "example.com")]));
        assert!(!allowed(&Method::POST, &[("origin", "null"), ("host", "example.com")]));
        assert!(!allowed(&Method::POST, &[("origin", "https://example.com")]));
    }

    #[test]
    fn configured_domain() {
        let proxied = headers(&[("origin", "https://booru.example.com"), ("host", "server:6666")]);
        let check = |domain: Option<&str>| {
            let domain = domain.map(|domain| Url::parse(domain).unwrap());
            is_same_origin_request(&Method::POST, &proxied, domain.as_ref())
        };

        assert!(check(Some("https://booru.example.com/")));
        assert!(!check(Some("http://booru.example.com")));
        assert!(!check(Some("https://other.example.com")));
        assert!(!check(None));
    }
}
