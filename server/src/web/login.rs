use crate::api::error::ApiError;
use crate::app::AppState;
use crate::auth::header::AuthenticationError;
use crate::auth::password;
use crate::auth::session::{self, SESSION_COOKIE};
use crate::config::{Action, RegexType};
use crate::extract::{Ctx, Form, HxRequest, Query};
use crate::schema::user;
use crate::string::SmallString;
use crate::update;
use crate::web::form::login::{self, LoginForm, LoginParams};
use crate::web::{self, Html, Message, Tab, WebError, WebResult};
use askama::Template;
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use axum_extra::extract::CookieJar;
use diesel::{ExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl};
use std::sync::Arc;

const LOGGED_OUT_MESSAGE: &str = "Logged out";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/login", routing::get(login).post(login_submit))
        .route("/logout", routing::post(logout))
        .route("/register", routing::get(register))
        .route("/password-reset", routing::get(password_reset))
}

#[derive(Template)]
#[template(path = "pages/registration.html")]
struct RegistrationTemplate {
    ctx: Ctx,
    active_tab: Tab,
}

async fn register(ctx: Ctx) -> WebResult<Html> {
    RegistrationTemplate {
        ctx,
        active_tab: Tab::Account,
    }
    .render()
    .map(Html)
    .map_err(WebError::from)
}

#[derive(Template)]
#[template(path = "pages/login.html")]
struct LoginTemplate {
    ctx: Ctx,
    active_tab: Tab,
    name: SmallString,
    remember_user: bool,
    next: Option<String>,
    message: Message,
}

impl LoginTemplate {
    fn into_response(self) -> WebResult<Response> {
        self.render()
            .map(|html| Html(html).into_response())
            .map_err(WebError::from)
    }
}

async fn login(ctx: Ctx, hx: HxRequest, jar: CookieJar, Query(params): Query<LoginParams>) -> WebResult<Response> {
    if !ctx.client.is_anon() {
        let target = login::redirect_target(params.next.as_deref());
        return Ok(web::redirect(target, hx, jar));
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

async fn login_submit(ctx: Ctx, hx: HxRequest, jar: CookieJar, Form(form): Form<LoginForm>) -> WebResult<Response> {
    let LoginForm {
        name,
        password,
        remember_user,
        next,
    } = form;
    let Ctx(context, connection_pool) = &ctx;

    let user: Option<(i64, String)> = {
        let mut conn = connection_pool.get().await.map_err(ApiError::from)?;
        user::table
            .select((user::id, user::password_hash))
            .filter(user::name.eq(&name))
            .first(conn.as_mut())
            .optional()
            .map_err(ApiError::from)?
    };

    let is_valid = tokio::task::spawn_blocking({
        let config = Arc::clone(&context.config);
        let password_hash = user.as_ref().map(|(_, password_hash)| password_hash.clone());
        move || password::verify_login(&config, password_hash.as_deref(), password.read())
    })
    .await
    .map_err(ApiError::from)?;

    if let Some((user_id, _)) = user
        && is_valid
    {
        let token = connection_pool
            .transaction(move |conn| {
                session::delete_expired(conn)?;
                update::user::last_login_time(conn, user_id)?;
                session::create(conn, user_id, remember_user)
            })
            .await?;
        let jar = jar.add(session::cookie(&context.config, token, remember_user));
        Ok(web::redirect(login::redirect_target(next.as_deref()), hx, jar))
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

async fn logout(Ctx(_, connection_pool): Ctx, hx: HxRequest, jar: CookieJar) -> WebResult<Response> {
    if let Some(cookie) = jar.get(SESSION_COOKIE) {
        let mut conn = connection_pool.get().await.map_err(ApiError::from)?;
        session::revoke(conn.as_mut(), cookie.value()).map_err(ApiError::from)?;
    }
    let jar = jar.remove(session::removal_cookie());
    Ok(web::redirect_with_message("/", hx, jar, LOGGED_OUT_MESSAGE))
}

#[derive(Template)]
#[template(path = "pages/password_reset.html")]
struct PasswordResetTemplate {
    ctx: Ctx,
    active_tab: Tab,
}

async fn password_reset(ctx: Ctx) -> WebResult<Html> {
    PasswordResetTemplate {
        ctx,
        active_tab: Tab::Login,
    }
    .render()
    .map(Html)
    .map_err(WebError::from)
}
