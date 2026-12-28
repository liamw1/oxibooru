use crate::api::error::ApiError;
use crate::api::user::UserCreateBody;
use crate::app::AppState;
use crate::auth::header::AuthenticationError;
use crate::auth::session::SESSION_COOKIE;
use crate::auth::{password, session};
use crate::config::{Action, RegexType};
use crate::extract::{Form, HxRequest, JsonOrMultipart, Query};
use crate::model::enums::SessionKind;
use crate::resource::user::Field;
use crate::schema::user;
use crate::string::{SecretString, SmallString};
use crate::web::context::Context;
use crate::web::form::login::{self, LoginForm, LoginParams, RegistrationForm};
use crate::web::{IntoHtmlExt, Message, Tab, WebResult, cookie, url};
use crate::{api, web};
use askama::Template;
use axum::response::Response;
use axum::{Router, routing};
use axum_extra::extract::CookieJar;
use diesel::{ExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl};
use std::sync::Arc;

const LOGGED_OUT_MESSAGE: &str = "Logged out";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/login", routing::get(login).post(login_submit))
        .route("/logout", routing::post(logout))
        .route("/register", routing::get(register).post(register_submit))
}

#[derive(Template)]
#[template(path = "pages/account/registration.html")]
struct RegistrationTemplate {
    ctx: Context,
    active_tab: Tab,
    name: SmallString,
    email: String,
    message: Message,
}

async fn register(ctx: Context, hx: HxRequest, jar: CookieJar) -> WebResult<Response> {
    if !ctx.client.is_anon() {
        return Ok(web::redirect(&ctx.config, "/", hx, jar));
    }

    RegistrationTemplate {
        ctx,
        active_tab: Tab::Account,
        name: SmallString::default(),
        email: String::new(),
        message: Message::None,
    }
    .into_response()
}

async fn register_submit(
    ctx: Context,
    hx: HxRequest,
    jar: CookieJar,
    Form(form): Form<RegistrationForm>,
) -> WebResult<Response> {
    const FIELDS: [Field; 1] = [Field::Name];

    // Prevents a logged-in user from being silently switched to the new account
    if !ctx.client.is_anon() {
        return Ok(web::redirect(&ctx.config, "/", hx, jar));
    }

    let RegistrationForm { name, password, email } = form;
    let body = UserCreateBody {
        name: name.clone(),
        password,
        email: (!email.is_empty()).then(|| SecretString::from(email.as_str())),
        rank: None,
        avatar_style: None,
        avatar_token: None,
        avatar_url: None,
    };
    if let Err(err) = api::user::create(ctx.to_api(), Query(FIELDS.into()), JsonOrMultipart::Json(body)).await {
        return RegistrationTemplate {
            ctx,
            active_tab: Tab::Account,
            name,
            email,
            message: Message::Error(err),
        }
        .into_response();
    }
    let anonymous_settings = cookie::settings::from_jar(&jar);
    let token = ctx
        .connection_pool
        .transaction(move |conn| {
            let user_id = user::table.select(user::id).filter(user::name.eq(&name)).first(conn)?;
            if let Some(settings) = anonymous_settings {
                settings.insert_if_absent(conn, user_id)?;
            }
            session::create(conn, user_id, SessionKind::Transient)
        })
        .await?;
    let jar = jar.add(session::cookie(&ctx.config, token, SessionKind::Transient));
    Ok(web::redirect(&ctx.config, "/", hx, jar))
}

#[derive(Template)]
#[template(path = "pages/account/login.html")]
struct LoginTemplate {
    ctx: Context,
    active_tab: Tab,
    name: SmallString,
    remember_user: bool,
    next: Option<String>,
    message: Message,
}

async fn login(ctx: Context, hx: HxRequest, jar: CookieJar, Query(params): Query<LoginParams>) -> WebResult<Response> {
    if !ctx.client.is_anon() {
        let target = login::redirect_target(params.next.as_deref());
        return Ok(web::redirect(&ctx.config, target, hx, jar));
    }

    LoginTemplate {
        ctx,
        active_tab: Tab::Login,
        name: SmallString::default(),
        remember_user: false,
        next: params.next,
        message: Message::None,
    }
    .into_response()
}

async fn login_submit(ctx: Context, hx: HxRequest, jar: CookieJar, Form(form): Form<LoginForm>) -> WebResult<Response> {
    let LoginForm {
        name,
        password,
        remember_user,
        next,
    } = form;

    let user: Option<(i64, String)> = {
        let mut conn = ctx.connection_pool.get().await.map_err(ApiError::from)?;
        user::table
            .select((user::id, user::password_hash))
            .filter(user::name.eq(&name))
            .first(conn.as_mut())
            .optional()
            .map_err(ApiError::from)?
    };

    let is_valid = tokio::task::spawn_blocking({
        let config = Arc::clone(&ctx.config);
        let password_hash = user.as_ref().map(|(_, password_hash)| password_hash.clone());
        move || password::verify_login(&config, password_hash.as_deref(), password.read())
    })
    .await
    .map_err(ApiError::from)?;

    if let Some((user_id, _)) = user
        && is_valid
    {
        let kind = if remember_user {
            SessionKind::Persistent
        } else {
            SessionKind::Transient
        };
        let anonymous_settings = cookie::settings::from_jar(&jar);
        let token = ctx
            .connection_pool
            .transaction(move |conn| {
                if let Some(settings) = anonymous_settings {
                    settings.insert_if_absent(conn, user_id)?;
                }
                session::create(conn, user_id, kind)
            })
            .await?;
        let jar = jar.add(session::cookie(&ctx.config, token, kind));
        Ok(web::redirect(&ctx.config, login::redirect_target(next.as_deref()), hx, jar))
    } else {
        LoginTemplate {
            ctx,
            active_tab: Tab::Login,
            name,
            remember_user,
            next,
            message: Message::Error(AuthenticationError::UsernamePasswordMismatch.into()),
        }
        .into_response()
    }
}

async fn logout(ctx: Context, hx: HxRequest, jar: CookieJar) -> WebResult<Response> {
    if let Some(cookie) = jar.get(SESSION_COOKIE) {
        let mut conn = ctx.connection_pool.get().await.map_err(ApiError::from)?;
        session::revoke(conn.as_mut(), cookie.value()).map_err(ApiError::from)?;
    }
    let jar = jar.remove(session::removal_cookie(&ctx.config));
    Ok(web::redirect_with_message(&ctx.config, "/", hx, jar, LOGGED_OUT_MESSAGE))
}
