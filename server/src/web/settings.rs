use crate::api::error::ApiError;
use crate::app::AppState;
use crate::config::Action;
use crate::extract::{Form, HxRequest};
use crate::model::settings::{BrowsingSettings, PostsPerPage, Theme};
use crate::web::context::Context;
use crate::web::form::settings::SettingsForm;
use crate::web::{self, IntoHtmlExt, Message, Tab, WebResult, cookie, url};
use askama::Template;
use axum::response::Response;
use axum::{Router, routing};
use axum_extra::extract::CookieJar;
use server_macros::Deref;
use strum::{EnumMessage, IntoEnumIterator};

pub fn routes() -> Router<AppState> {
    Router::new().route("/settings", routing::get(settings).post(settings_submit))
}

pub async fn save(ctx: &Context, jar: CookieJar, settings: BrowsingSettings) -> WebResult<CookieJar> {
    let Some(user_id) = ctx.client.id else {
        return Ok(jar.add(cookie::settings::to_cookie(&settings)));
    };
    let mut conn = ctx.connection_pool.get().await.map_err(ApiError::from)?;
    settings.save(conn.as_mut(), user_id).map_err(ApiError::from)?;
    Ok(jar)
}

struct SettingsPage {
    ctx: Context,
    active_tab: Tab,
    message: Message,
    oob_swap: bool,
}

#[derive(Deref, Template)]
#[template(path = "pages/account/settings.html")]
struct SettingsPageTemplate(SettingsPage);

#[derive(Deref, Template)]
#[template(path = "pages/account/settings.html", block = "form")]
struct SettingsFormTemplate(SettingsPage);

const SAVED_MESSAGE: &str = "Settings saved.";

async fn settings(ctx: Context, jar: CookieJar) -> WebResult<Response> {
    let (jar, message) = web::redirect_message(jar);
    SettingsPageTemplate(SettingsPage {
        ctx,
        active_tab: Tab::Settings,
        message,
        oob_swap: false,
    })
    .into_response_with_jar(jar)
}

async fn settings_submit(
    mut ctx: Context,
    hx: HxRequest,
    jar: CookieJar,
    Form(form): Form<SettingsForm>,
) -> WebResult<Response> {
    let settings = form.apply(ctx.settings);
    let jar = save(&ctx, jar, settings).await?;
    if !hx.htmx() {
        return Ok(web::redirect_with_message("/settings", hx, jar, SAVED_MESSAGE));
    }

    ctx.settings = settings;
    SettingsFormTemplate(SettingsPage {
        ctx,
        active_tab: Tab::Settings,
        message: Message::Success(SAVED_MESSAGE.into()),
        oob_swap: true,
    })
    .into_response_with_jar(jar)
}
