use crate::app::AppState;
use crate::config::Action;
use crate::extract::{Form, HxRequest};
use crate::model::settings::{PostsPerPage, Theme};
use crate::web::context::Context;
use crate::web::form::settings::SettingsForm;
use crate::web::{self, IntoHtmlExt, Message, Tab, WebResult, url};
use askama::Template;
use axum::response::Response;
use axum::{Router, routing};
use axum_extra::extract::CookieJar;
use server_macros::Deref;
use strum::{EnumMessage, IntoEnumIterator};

pub fn routes() -> Router<AppState> {
    Router::new().route("/settings", routing::get(settings).post(settings_submit))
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
    let (jar, message) = web::redirect_message(&ctx.config, jar);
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
    let jar = web::save_settings(&ctx, jar, settings).await?;
    if !hx.htmx() {
        return Ok(web::redirect_with_message(&ctx.config, "/settings", hx, jar, SAVED_MESSAGE));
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
