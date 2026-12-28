use crate::app::AppState;
use crate::config::Config;
use crate::extract::Query;
use crate::filesystem::Directory;
use crate::web::context::Context;
use crate::web::{IntoHtmlExt, WebResult, url};
use ::url::Position;
use askama::Template;
use axum::http::HeaderMap;
use axum::http::header::{CONTENT_SECURITY_POLICY, HOST};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use serde::Deserialize;

pub fn routes() -> Router<AppState> {
    Router::new().route("/flash-player", routing::get(view))
}

#[derive(Deserialize)]
struct PlayerParams {
    url: String,
}

#[derive(Template)]
#[template(path = "pages/flash_player.html")]
struct PlayerTemplate {
    ctx: Context,
    url: String,
}

async fn view(
    ctx: Context,
    headers: HeaderMap,
    Query(PlayerParams { url }): Query<PlayerParams>,
) -> WebResult<Response> {
    let host = headers.get(HOST).and_then(|host| host.to_str().ok());
    let csp = content_security_policy(host, &ctx.config);
    PlayerTemplate { ctx, url }
        .into_html()
        .map(|html| ([(CONTENT_SECURITY_POLICY, csp)], html).into_response())
}

fn content_security_policy(host: Option<&str>, config: &Config) -> String {
    // Anyone who can upload can run code in the player, and it shares an origin with the rest of the site so that games
    // can be saved. Requests are limited to static files, as any others would be made on behalf of the viewer.
    // 'self' can't be limited to a path, so this needs the hosts that the site might be accessed from.
    let domain_host = config
        .domain
        .as_ref()
        .map(|domain| &domain[Position::BeforeHost..Position::AfterPort]);
    let sources = |path: &str| {
        let hosts = host.into_iter().chain(domain_host);
        hosts.map(|host| format!("{host}{path}/")).collect::<Vec<_>>().join(" ")
    };

    let base_path = config.base_path();
    let scripts = sources(&url::absolute(base_path, "static"));
    let ruffle = sources(&url::absolute(base_path, "static/ruffle"));
    let posts = sources(&url::absolute(base_path, &format!("data/{}", Directory::Posts)));
    format!(
        "sandbox allow-scripts allow-same-origin allow-modals; \
         default-src 'none'; \
         script-src 'wasm-unsafe-eval' {scripts}; \
         connect-src {ruffle} {posts}; \
         img-src blob: data:; \
         media-src blob: data:; \
         style-src 'unsafe-inline'; \
         worker-src blob:; \
         base-uri 'none'; \
         form-action 'none'; \
         frame-ancestors 'self'"
    )
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::config;
    use ::url::Url;

    fn directive(csp: &str, name: &str) -> Vec<String> {
        csp.split("; ")
            .map(|directive| directive.split_whitespace().map(str::to_owned))
            .find_map(|mut words| (words.next().as_deref() == Some(name)).then(|| words.collect()))
            .unwrap_or_default()
    }

    #[test]
    fn requests_are_limited_to_static_files() {
        let config = config::test_config(None);
        let csp = content_security_policy(Some("localhost:8080"), &config);
        assert_eq!(directive(&csp, "connect-src"), ["localhost:8080/static/ruffle/", "localhost:8080/data/posts/"]);
        assert_eq!(directive(&csp, "script-src"), ["'wasm-unsafe-eval'", "localhost:8080/static/"]);
        assert_eq!(directive(&csp, "default-src"), ["'none'"]);
        assert_eq!(directive(&csp, "form-action"), ["'none'"]);

        let csp = content_security_policy(None, &config);
        assert_eq!(directive(&csp, "connect-src"), Vec::<String>::new());
    }

    #[test]
    fn configured_domain_is_allowed() {
        let mut config = config::test_config(None);
        config.domain = Some(Url::parse("https://booru.example.com:8443").unwrap());
        let csp = content_security_policy(Some("backend"), &config);
        assert_eq!(
            directive(&csp, "connect-src"),
            [
                "backend/static/ruffle/",
                "booru.example.com:8443/static/ruffle/",
                "backend/data/posts/",
                "booru.example.com:8443/data/posts/",
            ]
        );
    }

    #[test]
    fn sources_include_base_path() {
        let mut config = config::test_config(None);
        config.domain = Some(Url::parse("https://example.com/booru").unwrap());

        let csp = content_security_policy(Some("example.com"), &config);
        assert!(directive(&csp, "script-src").contains(&String::from("example.com/booru/static/")));
        assert!(directive(&csp, "connect-src").contains(&String::from("example.com/booru/static/ruffle/")));
        assert!(directive(&csp, "connect-src").contains(&String::from("example.com/booru/data/posts/")));
    }
}
