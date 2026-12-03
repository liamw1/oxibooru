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
        return Ok(web::plain_redirect(target, hx, jar));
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

    match user {
        Some((user_id, _)) if is_valid => {
            let token = connection_pool
                .transaction(move |conn| {
                    session::delete_expired(conn)?;
                    update::user::last_login_time(conn, user_id)?;
                    session::create(conn, user_id, remember_user)
                })
                .await?;
            let jar = jar.add(session::cookie(&context.config, token, remember_user));
            Ok(web::plain_redirect(login::redirect_target(next.as_deref()), hx, jar))
        }
        _ => LoginTemplate {
            ctx,
            active_tab: Tab::Login,
            name,
            remember_user,
            next,
            message: Message::Error(AuthenticationError::UsernamePasswordMismatch.into()),
        }
        .into_response(),
    }
}

async fn logout(Ctx(_, connection_pool): Ctx, hx: HxRequest, jar: CookieJar) -> WebResult<Response> {
    if let Some(cookie) = jar.get(SESSION_COOKIE) {
        let mut conn = connection_pool.get().await.map_err(ApiError::from)?;
        session::revoke(conn.as_mut(), cookie.value()).map_err(ApiError::from)?;
    }
    let jar = jar.remove(session::removal_cookie());
    Ok(web::plain_redirect("/", hx, jar))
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

#[cfg(test)]
mod test {
    use super::*;
    use crate::api::error::ApiResult;
    use crate::schema::user_session;
    use crate::test::*;
    use crate::web::middleware;
    use axum::http::StatusCode;
    use axum::http::header::{COOKIE, LOCATION, SET_COOKIE};
    use axum_test::{TestResponse, TestServer};
    use serial_test::serial;

    async fn private() -> WebResult<Html> {
        Err(ApiError::InsufficientPrivileges.into())
    }

    fn server() -> TestServer {
        let state = get_state();
        let app = routes()
            .route("/private", routing::get(private))
            .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::convert_error))
            .route_layer(axum::middleware::from_fn_with_state(state.clone(), middleware::session))
            .with_state(state);
        TestServer::new(app).expect("Test server must be constructible")
    }

    async fn submit_login(server: &TestServer, name: &str, password: &str, extra: &[(&str, &str)]) -> TestResponse {
        let mut form = vec![("name", name), ("password", password)];
        form.extend_from_slice(extra);
        server.post("/login").form(&form).await
    }

    fn set_cookie(response: &TestResponse) -> Option<String> {
        let mut cookies = response.headers().get_all(SET_COOKIE).iter();
        let cookie = cookies.next().map(|value| value.to_str().unwrap().to_owned());
        assert!(cookies.next().is_none(), "Expected at most one Set-Cookie");
        cookie
    }

    fn location(response: &TestResponse) -> &str {
        response.headers().get(LOCATION).unwrap().to_str().unwrap()
    }

    fn session_token(cookie: &str) -> &str {
        let (name_value, _) = cookie.split_once(';').unwrap();
        name_value.strip_prefix(&format!("{SESSION_COOKIE}=")).unwrap()
    }

    #[tokio::test]
    #[serial]
    async fn failed_login() {
        let server = server();
        for (name, password) in [("regular_user", "wrong_password"), ("nonexistent_user", TEST_PASSWORD)] {
            let response = submit_login(&server, name, password, &[]).await;
            assert_eq!(response.status_code(), StatusCode::OK);
            assert!(response.text().contains("Invalid username and password combination"));
            assert_eq!(set_cookie(&response), None);
        }
    }

    #[tokio::test]
    #[serial]
    async fn login_and_logout() -> ApiResult<()> {
        let server = server();
        let extra = [("remember-user", "true"), ("next", "/posts?query=tagme")];
        let response = submit_login(&server, "regular_user", TEST_PASSWORD, &extra).await;
        assert_eq!(response.status_code(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/posts?query=tagme");
        let cookie = set_cookie(&response).expect("Login should set session cookie");
        assert!(cookie.contains("Max-Age=2592000"));
        let token = session_token(&cookie).to_owned();
        let session_cookie = format!("{SESSION_COOKIE}={token}");

        let response = server.get("/login").add_header(COOKIE, &session_cookie).await;
        assert_eq!(response.status_code(), StatusCode::SEE_OTHER, "Logged in users skip login page");

        let response = server.post("/logout").add_header(COOKIE, &session_cookie).await;
        assert_eq!(response.status_code(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/");
        let removal = set_cookie(&response).expect("Logout should remove session cookie");
        assert!(removal.contains("Max-Age=0"));

        let response = server.get("/login").add_header(COOKIE, &session_cookie).await;
        assert_eq!(response.status_code(), StatusCode::OK, "Revoked session should be anonymous");

        let mut conn = get_connection()?;
        diesel::delete(user_session::table).execute(&mut conn)?;
        Ok(())
    }

    #[tokio::test]
    #[serial]
    async fn login_redirects() -> ApiResult<()> {
        let server = server();
        let response = submit_login(&server, "regular_user", TEST_PASSWORD, &[("next", "//evil.example")]).await;
        assert_eq!(location(&response), "/");
        let cookie = set_cookie(&response).expect("Login should set session cookie");
        assert!(!cookie.contains("Max-Age"), "Session should end with browser unless remembered");

        let response = server.get("/private?a=1").await;
        assert_eq!(response.status_code(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/login?next=%2Fprivate%3Fa%3D1");

        let mut conn = get_connection()?;
        diesel::delete(user_session::table).execute(&mut conn)?;
        Ok(())
    }
}
