use crate::config::Config;
use crate::model::settings::BrowsingSettings;
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};

pub fn from_jar(jar: &CookieJar) -> Option<BrowsingSettings> {
    jar.get(SETTINGS_COOKIE)
        .and_then(|cookie| serde_urlencoded::from_str(cookie.value()).ok())
}

pub fn to_cookie(config: &Config, settings: &BrowsingSettings) -> Cookie<'static> {
    let value = serde_urlencoded::to_string(settings).expect("BrowsingSettings is urlencodable");
    Cookie::build((SETTINGS_COOKIE, value))
        .path(config.cookie_path())
        .http_only(true)
        .same_site(SameSite::Strict)
        .permanent()
        .build()
}

const SETTINGS_COOKIE: &str = "settings";
