use crate::api::error::{ApiError, ApiResult};
use crate::app::AppState;
use crate::auth::password_reset::LIFETIME;
use crate::auth::{password, password_reset, session};
use crate::config::{Action, RegexType};
use crate::extract::{Ctx, Form, HxRequest, Path};
use crate::schema::user;
use crate::string::SmallString;
use crate::web::form::password_reset::{RequestForm, ResetForm};
use crate::web::{Html, Message, Tab, WebError, WebResult};
use crate::{api, web};
use askama::Template;
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use axum_extra::extract::CookieJar;
use diesel::{ExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl};
use lettre::message::Mailbox;
use lettre::message::header::ContentType;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Address, Message as Email, SmtpTransport, Transport};
use std::borrow::Cow;
use std::sync::Arc;
use tracing::error;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/password-reset", routing::get(request).post(request_submit))
        .route("/password-reset/{token}", routing::get(reset).post(reset_submit))
}

const EMAIL_SENT_MESSAGE: &str =
    "If an account matches, an e-mail with a password reset link has been sent to its e-mail address.";
const PASSWORD_CHANGED_MESSAGE: &str = "Password changed";

#[derive(Template)]
#[template(path = "pages/password_reset.html")]
struct RequestTemplate {
    ctx: Ctx,
    active_tab: Tab,
    message: Message,
}

impl RequestTemplate {
    fn into_response(self) -> WebResult<Response> {
        self.render()
            .map(|html| Html(html).into_response())
            .map_err(WebError::from)
    }
}

async fn request(ctx: Ctx) -> WebResult<Response> {
    RequestTemplate {
        ctx,
        active_tab: Tab::Login,
        message: Message::None,
    }
    .into_response()
}

async fn request_submit(ctx: Ctx, Form(form): Form<RequestForm>) -> WebResult<Response> {
    if ctx.config.smtp().is_none() {
        return Err(ApiError::MissingSmtpInfo.into());
    }

    // Send in the background so the response doesn't reveal whether the account exists
    tokio::spawn({
        let ctx = ctx.clone();
        async move {
            if let Err(err) = send_reset_email(ctx, form.identifier).await {
                error!("Failed to send password reset e-mail: {err}");
            }
        }
    });

    RequestTemplate {
        ctx,
        active_tab: Tab::Login,
        message: Message::Success(Cow::Borrowed(EMAIL_SENT_MESSAGE)),
    }
    .into_response()
}

#[derive(Template)]
#[template(path = "pages/password_reset_confirm.html")]
struct ResetTemplate {
    ctx: Ctx,
    active_tab: Tab,
    token: String,
    is_valid: bool,
    message: Message,
}

impl ResetTemplate {
    fn into_response(self) -> WebResult<Response> {
        self.render()
            .map(|html| Html(html).into_response())
            .map_err(WebError::from)
    }
}

async fn reset(ctx: Ctx, Path(token): Path<String>) -> WebResult<Response> {
    let is_valid = {
        let Ctx(_, connection_pool) = &ctx;
        let mut conn = connection_pool.get().await.map_err(ApiError::from)?;
        password_reset::is_valid(conn.as_mut(), &token).map_err(ApiError::from)?
    };

    ResetTemplate {
        ctx,
        active_tab: Tab::Login,
        token,
        is_valid,
        message: Message::None,
    }
    .into_response()
}

async fn reset_submit(
    ctx: Ctx,
    hx: HxRequest,
    jar: CookieJar,
    Path(token): Path<String>,
    Form(form): Form<ResetForm>,
) -> WebResult<Response> {
    let ResetForm { password } = form;
    if let Err(err) = api::verify_matches_regex(&ctx.config, password.read(), RegexType::Password) {
        return ResetTemplate {
            ctx,
            active_tab: Tab::Login,
            token,
            is_valid: true,
            message: Message::Error(err),
        }
        .into_response();
    }

    let Ctx(context, connection_pool) = &ctx;
    let session_token = connection_pool
        .transaction({
            let token = token.clone();
            let config = Arc::clone(&context.config);
            move |conn| {
                let Some(user_id) = password_reset::consume(conn, &token)? else {
                    return Ok(None);
                };

                let (hash, salt) = password::hash_password(&config, &password)?;
                diesel::update(user::table.find(user_id))
                    .set((user::password_salt.eq(salt.as_str()), user::password_hash.eq(hash)))
                    .execute(conn)?;

                session::revoke_all(conn, user_id)?;
                session::create(conn, user_id, false).map(Some).map_err(ApiError::from)
            }
        })
        .await?;

    match session_token {
        Some(session_token) => {
            let jar = jar.add(session::cookie(&context.config, session_token, false));
            Ok(web::redirect_with_message("/", hx, jar, PASSWORD_CHANGED_MESSAGE))
        }
        None => ResetTemplate {
            ctx,
            active_tab: Tab::Login,
            token,
            is_valid: false,
            message: Message::None,
        }
        .into_response(),
    }
}

async fn send_reset_email(Ctx(context, connection_pool): Ctx, identifier: SmallString) -> ApiResult<()> {
    let smtp_info = context.config.smtp().ok_or(ApiError::MissingSmtpInfo)?;

    let reset = connection_pool
        .transaction(move |conn| {
            let by_email: Option<(i64, Option<SmallString>)> = user::table
                .select((user::id, user::email))
                .filter(user::email.eq(&identifier))
                .first(conn)
                .optional()?;
            let user_info = match by_email {
                Some(user) => Some(user),
                None => user::table
                    .select((user::id, user::email))
                    .filter(user::name.eq(&identifier))
                    .first(conn)
                    .optional()?,
            };
            let Some((user_id, Some(email))) = user_info else {
                return Ok(None);
            };
            password_reset::create(conn, user_id).map(|token| Some((email, token)))
        })
        .await?;
    let Some((user_email, token)) = reset else {
        return Ok(());
    };

    let site_name = context.site_name();
    let url = context.full_url(&format!("password-reset/{token}"));
    let lifetime_minutes = LIFETIME.whole_minutes();
    let email = Email::builder()
        .from(smtp_info.from.clone())
        .to(Mailbox::new(None, user_email.parse::<Address>()?))
        .subject(format!("Password reset for {site_name}"))
        .header(ContentType::TEXT_PLAIN)
        .body(format!(
            "Hello,\n\n\
            You (or someone else) requested to reset your password on {site_name}.\n\
            To choose a new password, open this link within {lifetime_minutes} minutes:\n\n\
            {url}\n\n\
            If you didn't request this, you can ignore this e-mail."
        ))?;

    let mut smtp_builder = SmtpTransport::relay(smtp_info.host.read())?;
    if let (Some(smtp_username), Some(smtp_password)) = (smtp_info.username.as_ref(), smtp_info.password.as_ref()) {
        let credentials = Credentials::new(smtp_username.read().to_owned(), smtp_password.read().to_owned());
        smtp_builder = smtp_builder.credentials(credentials);
    }
    if let Some(port) = smtp_info.port {
        smtp_builder = smtp_builder.port(port);
    }
    let mailer = smtp_builder.build();

    tokio::task::spawn_blocking(move || mailer.send(&email)).await??;
    Ok(())
}
