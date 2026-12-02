use crate::api::error::ApiError;
use crate::app::AppState;
use crate::config::Action;
use crate::extract::Ctx;
use crate::web::{Html, Tab, WebError};
use askama::Template;
use axum::extract::{Request, State};
use axum::http::header::{HOST, ORIGIN};
use axum::http::{HeaderMap, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::sync::Arc;
use std::time::Duration;
use url::Url;

pub async fn cross_origin_protection(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if is_same_origin_request(req.method(), req.headers(), state.config.domain.as_deref()) {
        next.run(req).await
    } else {
        WebError::CrossOrigin.into_response()
    }
}

pub async fn convert_error(ctx: Ctx, req: Request, next: Next) -> Response {
    let response = next.run(req).await;

    let error_string = response
        .extensions()
        .get::<Arc<ApiError>>()
        .map(ToString::to_string)
        .or_else(|| response.extensions().get::<Arc<WebError>>().map(ToString::to_string));
    if let Some(error) = error_string {
        let html = ErrorTemplate {
            ctx,
            active_tab: Tab::None,
            error,
        }
        .render()
        .map(Html)
        .expect("Error template should never fail");

        // Override target in case error happens when client expects HTML fragment
        let status = response.status();
        (status, [("HX-Retarget", "body"), ("HX-Reswap", "innerHTML")], html).into_response()
    } else {
        response
    }
}

pub async fn slow(State(state): State<AppState>, req: Request, next: Next) -> Response {
    const DELAY: Duration = Duration::from_secs(2);
    if state.config.args.slow {
        tokio::time::sleep(DELAY).await;
    }
    next.run(req).await
}

#[derive(Template)]
#[template(path = "pages/error.html")]
struct ErrorTemplate {
    ctx: Ctx,
    active_tab: Tab,
    error: String,
}

fn is_same_origin_request(method: &Method, headers: &HeaderMap, configured_domain: Option<&str>) -> bool {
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
    let matches_domain = configured_domain
        .and_then(|domain| Url::parse(domain).ok())
        .is_some_and(|domain| domain.origin() == origin.origin());
    matches_host || matches_domain
}

#[cfg(test)]
mod test {
    use super::*;
    use axum::http::HeaderValue;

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
        let check = |domain| is_same_origin_request(&Method::POST, &proxied, domain);

        assert!(check(Some("https://booru.example.com/")));
        assert!(!check(Some("http://booru.example.com")));
        assert!(!check(Some("https://other.example.com")));
        assert!(!check(None));
    }
}
