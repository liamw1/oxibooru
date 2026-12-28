use crate::api::error::ApiResult;
use crate::app::AppState;
use crate::auth::session::{self, SESSION_COOKIE};
use crate::config::{Action, RegexType};
use crate::extract::{HxRequest, Json, JsonOrMultipart, Offset, Path, Query, ResourceParams};
use crate::model::enums::{AvatarStyle, SessionKind, UserRank};
use crate::resource::field::Mask;
use crate::resource::user::{Field, UserInfo};
use crate::resource::user_token::Field as TokenField;
use crate::string::SmallString;
use crate::time::DateTime;
use crate::web::context::Context;
use crate::web::form::user::{
    DeletePathForm, EditOperation, EditPathForm, TokenCreateForm, TokenCreatePathForm, TokenList, TokenRevokePathForm,
};
use crate::web::form::{self, MultipartForm};
use crate::web::pager::{Page, Pager, ScrollParams};
use crate::web::{Html, IntoHtmlExt, Message, PathForm, Tab, WebResult, url};
use crate::{api, time, web};
use askama::Template;
use axum::extract::{DefaultBodyLimit, Multipart};
use axum::http::header::CACHE_CONTROL;
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};
use server_macros::Deref;
use std::num::NonZeroU64;
use strum::Display;

pub fn routes(upload_limit: DefaultBodyLimit) -> Router<AppState> {
    let upload_capable_routes = Router::new()
        .route("/user/{name}/edit", routing::post(edit_submit))
        .route_layer(upload_limit);
    Router::new()
        .route("/users", routing::get(list))
        .route("/user/{name}", routing::get(summary_tab))
        .route("/user/{name}/edit", routing::get(edit_tab))
        .route("/user/{name}/tokens", routing::get(tokens_tab))
        .route("/user/{name}/tokens/create", routing::post(tokens_create))
        .route("/user/{name}/tokens/revoke", routing::post(tokens_revoke))
        .route("/user/{name}/delete", routing::get(delete_tab).post(delete_submit))
        .merge(upload_capable_routes)
}

const LIMIT: NonZeroU64 = NonZeroU64::new(30).unwrap();

const SUMMARY_FIELDS: [Field; 10] = [
    Field::Name,
    Field::Rank,
    Field::LastLoginTime,
    Field::CreationTime,
    Field::AvatarUrl,
    Field::CommentCount,
    Field::UploadedPostCount,
    Field::LikedPostCount,
    Field::DislikedPostCount,
    Field::FavoritePostCount,
];
const EDIT_FIELDS: [Field; 5] = [
    Field::Version,
    Field::Name,
    Field::Email,
    Field::Rank,
    Field::AvatarStyle,
];
const RANK_FIELDS: [Field; 2] = [Field::Name, Field::Rank];
const DELETE_FIELDS: [Field; 3] = [Field::Version, Field::Name, Field::Rank];

const SAVED_MESSAGE: &str = "Settings updated.";
const DELETED_MESSAGE: &str = "Account deleted.";
const TOKEN_REVOKED_MESSAGE: &str = "API token revoked.";

#[derive(PartialEq, Eq)]
enum UserTab {
    Summary,
    Edit,
    Tokens,
    Delete,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Params {
    search_text: Option<String>,
}

impl Params {
    fn search_text(&self) -> &str {
        self.search_text.as_deref().unwrap_or("")
    }

    fn simplify(mut self) -> Self {
        if self.search_text.as_ref().is_some_and(String::is_empty) {
            self.search_text = None;
        }
        self
    }
}

#[derive(Clone, Copy, Display)]
#[strum(serialize_all = "lowercase")]
pub enum PostFilter {
    Submit,
    Fav,
    Comment,
}

struct ListPage<'a> {
    ctx: Context,
    active_tab: Tab,
    users: Vec<UserInfo>,
    pager: Pager<'a, Params>,
    params: &'a Params,
    message: Message,
}

#[derive(Deref, Template)]
#[template(path = "pages/user/list.html")]
struct ListTemplate<'a>(ListPage<'a>);

#[derive(Deref, Template)]
#[template(path = "pages/user/list.html", block = "page")]
struct ListFragmentTemplate<'a>(ListPage<'a>);

async fn list(
    ctx: Context,
    Query(params): Query<Params>,
    Query(offset): Query<Offset>,
    Query(ScrollParams { scroll }): Query<ScrollParams>,
    jar: CookieJar,
) -> WebResult<Response> {
    let fields = [Field::Name, Field::LastLoginTime, Field::CreationTime, Field::AvatarUrl].into();

    let query = params.search_text.clone();
    let resource_params = Query(ResourceParams { query, fields });
    let page_params = Query(offset.to_page_params(LIMIT));
    let Json(response) = api::user::list(ctx.to_api(), resource_params, page_params).await?;

    let params = params.simplify();
    let pager = Pager::build("users", &params, page_params, response.total, ctx.settings.endless_scroll, scroll);
    let (jar, message) = match scroll {
        Some(_) => (jar, Message::None),
        None => web::redirect_message(&ctx.config, jar),
    };
    let page = ListPage {
        ctx,
        active_tab: Tab::User,
        users: response.results,
        pager,
        params: &params,
        message,
    };
    match scroll {
        Some(_) => ListFragmentTemplate(page).into_response(),
        None => ListTemplate(page).into_response_with_jar(jar),
    }
}

struct UserPage<T> {
    ctx: Context,
    active_tab: Tab,
    active_user_tab: UserTab,
    user: T,
    rank: UserRank,
    message: Message,
}

impl<T> UserPage<T> {
    fn with(ctx: Context, active_user_tab: UserTab, user: T, rank: UserRank, message: Message) -> Self {
        Self {
            ctx,
            active_tab: Tab::User,
            active_user_tab,
            user,
            rank,
            message,
        }
    }
}

impl UserPage<UserInfo> {
    async fn new(
        ctx: Context,
        path: Path<SmallString>,
        active_user_tab: UserTab,
        fields: Mask<Field>,
    ) -> WebResult<Self> {
        let Json(user) = api::user::get(ctx.to_api(), path, Query(fields.into())).await?;

        let rank = user.rank()?;
        Ok(Self::with(ctx, active_user_tab, user, rank, Message::None))
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/user/summary.html")]
struct SummaryPageTemplate(UserPage<UserInfo>);

#[derive(Deref, Template)]
#[template(path = "pages/user/summary.html", block = "user")]
struct SummaryFragmentTemplate(UserPage<UserInfo>);

async fn summary_tab(ctx: Context, path: Path<SmallString>, hx: HxRequest) -> WebResult<Html> {
    let page_info = UserPage::new(ctx, path, UserTab::Summary, SUMMARY_FIELDS.into()).await?;
    if hx.full_page() {
        SummaryPageTemplate(page_info).into_html()
    } else {
        SummaryFragmentTemplate(page_info).into_html()
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/user/edit.html")]
struct EditPageTemplate(UserPage<EditPathForm>);

#[derive(Deref, Template)]
#[template(path = "pages/user/edit.html", block = "user")]
struct EditFragmentTemplate(UserPage<EditPathForm>);

fn render_edit(page_info: UserPage<EditPathForm>, hx: HxRequest, jar: CookieJar) -> WebResult<Response> {
    if hx.full_page() {
        EditPageTemplate(page_info).into_response_with_jar(jar)
    } else {
        EditFragmentTemplate(page_info).into_response_with_jar(jar)
    }
}

async fn edit_tab(ctx: Context, path: Path<SmallString>, hx: HxRequest, jar: CookieJar) -> WebResult<Response> {
    let Json(user) = api::user::get(ctx.to_api(), path, Query(EDIT_FIELDS.into())).await?;
    let rank = user.rank()?;

    let (jar, message) = web::redirect_message(&ctx.config, jar);
    let page_info = UserPage::with(ctx, UserTab::Edit, EditPathForm::initialize(&user)?, rank, message);
    render_edit(page_info, hx, jar)
}

async fn session_kind(ctx: &Context, jar: &CookieJar) -> ApiResult<SessionKind> {
    let Some(token) = jar.get(SESSION_COOKIE).map(|cookie| cookie.value().to_owned()) else {
        return Ok(SessionKind::Transient);
    };
    ctx.connection_pool
        .transaction(move |conn| session::kind(conn, &token))
        .await
        .map(|kind| kind.unwrap_or(SessionKind::Transient))
}

async fn edit_submit(
    ctx: Context,
    hx: HxRequest,
    mut jar: CookieJar,
    Path(name): Path<SmallString>,
    multipart: Multipart,
) -> WebResult<Response> {
    const AVATAR_FIELD: &str = "avatar";

    let editing_self = ctx.is_client(Some(&name));
    let verify_upload = |_: &str| {
        ctx.verify_privilege(Action::UserEditSelfAvatar)?;
        if !editing_self {
            ctx.verify_privilege(Action::UserEditAnyAvatar)?;
        }
        Ok(())
    };
    let is_file_field = |field_name: &str| field_name == AVATAR_FIELD;
    let MultipartForm { form, files } = form::parse_multipart(&ctx, multipart, is_file_field, verify_upload).await?;
    let mut form = EditPathForm { path: name, form };

    let mut upload_error = None;
    if let Some(file) = files.into_iter().next() {
        match file.token {
            Ok(token) => form.set_avatar(token),
            Err(err) => upload_error = Some(err),
        }
    }

    let adds_url = match form.operation {
        EditOperation::AddAvatarUrl => true,
        EditOperation::Auto => !form.new_avatar_url.trim().is_empty(),
        EditOperation::Save | EditOperation::Upload => false,
    };
    if adds_url && let Err(err) = form.download_avatar(&ctx).await {
        upload_error = Some(err);
    }

    if adds_url || form.operation == EditOperation::Upload {
        let rank = form.target_rank;
        let message = upload_error.map_or(Message::None, Message::Error);
        let page_info = UserPage::with(ctx, UserTab::Edit, form, rank, message);
        return render_edit(page_info, hx, jar);
    }

    // When editing self, a redirect may be needed due to top navigation changes
    let body = form.to_body();
    let changes_navigation = editing_self
        && (body.name.is_some() || body.rank.is_some() || body.avatar_style.is_some() || body.avatar_token.is_some());

    // Changing the password revoked every session, so we have to create a new one
    let needs_new_session = editing_self && body.password.is_some();
    let kind = if needs_new_session {
        session_kind(&ctx, &jar).await?
    } else {
        SessionKind::Transient
    };

    let result = if let Some(err) = upload_error {
        Err(err)
    } else {
        api::user::update(ctx.to_api(), form.path(), Query(EDIT_FIELDS.into()), JsonOrMultipart::Json(body)).await
    };
    match result {
        Ok(Json(user)) => {
            if needs_new_session && let Some(user_id) = ctx.client.id {
                let token = ctx
                    .connection_pool
                    .transaction(move |conn| session::create(conn, user_id, kind))
                    .await?;
                jar = jar.add(session::cookie(&ctx.config, token, kind));
            }

            let new_name = user.name()?;
            if !hx.htmx() || new_name != &form.path || changes_navigation {
                let edit_url = url::user_edit(new_name);
                return Ok(web::redirect_with_message(&ctx.config, &edit_url, hx, jar, SAVED_MESSAGE));
            }

            let rank = user.rank()?;
            let message = Message::Success(SAVED_MESSAGE.into());
            let page_info = UserPage::with(ctx, UserTab::Edit, EditPathForm::initialize(&user)?, rank, message);
            render_edit(page_info, hx, jar)
        }
        Err(err) => {
            let rank = form.target_rank;
            let page_info = UserPage::with(ctx, UserTab::Edit, form, rank, Message::Error(err));
            render_edit(page_info, hx, jar)
        }
    }
}

#[derive(Deref, Template)]
#[template(path = "pages/user/tokens.html")]
struct TokensPageTemplate(UserPage<TokenList>);

#[derive(Deref, Template)]
#[template(path = "pages/user/tokens.html", block = "user")]
struct TokensFragmentTemplate(UserPage<TokenList>);

fn render_tokens(page_info: UserPage<TokenList>, hx: HxRequest, jar: CookieJar) -> WebResult<Response> {
    if hx.full_page() {
        TokensPageTemplate(page_info).into_response_with_jar(jar)
    } else {
        TokensFragmentTemplate(page_info).into_response_with_jar(jar)
    }
}

async fn tokens_page(
    ctx: Context,
    name: SmallString,
    message: Message,
    created_token: Option<String>,
) -> WebResult<UserPage<TokenList>> {
    let Json(user) = api::user::get(ctx.to_api(), Path(name.clone()), Query(RANK_FIELDS.into())).await?;
    let Json(response) = api::user_token::list(ctx.to_api(), Path(name.clone()), Query(Mask::all().into())).await?;

    let rank = user.rank()?;
    let token_list = TokenList {
        name,
        tokens: response.results,
        created_token,
        form: TokenCreateForm::default(),
    };
    Ok(UserPage::with(ctx, UserTab::Tokens, token_list, rank, message))
}

async fn tokens_tab(ctx: Context, Path(name): Path<SmallString>, hx: HxRequest, jar: CookieJar) -> WebResult<Response> {
    let (jar, message) = web::redirect_message(&ctx.config, jar);
    let page_info = tokens_page(ctx, name, message, None).await?;
    render_tokens(page_info, hx, jar)
}

async fn tokens_create(ctx: Context, hx: HxRequest, jar: CookieJar, form: TokenCreatePathForm) -> WebResult<Response> {
    let result =
        api::user_token::create(ctx.to_api(), form.path(), Query([TokenField::Token].into()), Json(form.to_body()))
            .await;

    let PathForm { path: name, form } = form;
    let page_info = match result {
        Ok(Json(created)) => tokens_page(ctx, name, Message::None, created.token).await?,
        Err(err) => {
            let mut page_info = tokens_page(ctx, name, Message::Error(err), None).await?;
            page_info.user.form = form;
            page_info
        }
    };

    // The response may contain a newly created token, which shouldn't be stored anywhere
    let response = render_tokens(page_info, hx, jar)?;
    Ok(([(CACHE_CONTROL, "no-store")], response).into_response())
}

async fn tokens_revoke(ctx: Context, hx: HxRequest, jar: CookieJar, form: TokenRevokePathForm) -> WebResult<Response> {
    let PathForm { path: name, form } = form;
    let message = match api::user_token::delete(ctx.to_api(), Path((name.clone(), form.id))).await {
        Ok(Json(())) => {
            if !hx.htmx() {
                let tokens_url = url::user_tokens(&name);
                return Ok(web::redirect_with_message(&ctx.config, &tokens_url, hx, jar, TOKEN_REVOKED_MESSAGE));
            }
            Message::Success(TOKEN_REVOKED_MESSAGE.into())
        }
        Err(err) => Message::Error(err),
    };

    let page_info = tokens_page(ctx, name, message, None).await?;
    render_tokens(page_info, hx, jar)
}

#[derive(Deref, Template)]
#[template(path = "pages/user/delete.html")]
struct DeletePageTemplate(UserPage<DeletePathForm>);

#[derive(Deref, Template)]
#[template(path = "pages/user/delete.html", block = "user")]
struct DeleteFragmentTemplate(UserPage<DeletePathForm>);

fn render_delete(page_info: UserPage<DeletePathForm>, hx: HxRequest) -> WebResult<Html> {
    if hx.full_page() {
        DeletePageTemplate(page_info).into_html()
    } else {
        DeleteFragmentTemplate(page_info).into_html()
    }
}

async fn delete_tab(ctx: Context, path: Path<SmallString>, hx: HxRequest) -> WebResult<Html> {
    let Json(user) = api::user::get(ctx.to_api(), path, Query(DELETE_FIELDS.into())).await?;

    let rank = user.rank()?;
    let page_info = UserPage::with(ctx, UserTab::Delete, DeletePathForm::initialize(&user)?, rank, Message::None);
    render_delete(page_info, hx)
}

async fn delete_submit(ctx: Context, hx: HxRequest, mut jar: CookieJar, form: DeletePathForm) -> WebResult<Response> {
    match api::user::delete(ctx.to_api(), form.path(), Json(form.to_body())).await {
        Ok(Json(())) => {
            let Path(name) = form.path();

            let is_self = ctx.is_client(Some(&name));
            if is_self {
                jar = jar.remove(session::removal_cookie(&ctx.config));
            }
            let redirect_url = if is_self || !ctx.has_privilege(Action::UserList) {
                "/"
            } else {
                "/users"
            };
            Ok(web::redirect_with_message(&ctx.config, redirect_url, hx, jar, DELETED_MESSAGE))
        }
        Err(err) => {
            let rank = form.rank;
            let page_info = UserPage::with(ctx, UserTab::Delete, form, rank, Message::Error(err));
            render_delete(page_info, hx).map(Html::into_response)
        }
    }
}
