use crate::auth::Client;
use crate::config::Config;
use crate::model::enums::{AvatarStyle, SessionKind, UserRank};
use crate::model::user::NewUserSession;
use crate::resource::user::MicroUser;
use crate::schema::{user, user_session};
use crate::string::{SmallString, lower};
use crate::time::DateTime;
use crate::{auth, update};
use axum_extra::extract::cookie::{Cookie, SameSite};
use diesel::{
    BoolExpressionMethods, ExpressionMethods, Insertable, OptionalExtension, PgConnection, QueryDsl, QueryResult,
    Queryable, RunQueryDsl,
};
use time::Duration;

pub const SESSION_COOKIE: &str = "session";

pub struct Session {
    pub client: Client,
    pub client_user: Option<MicroUser>,
    pub refresh_cookie: bool,
}

impl Session {
    pub fn anon() -> Self {
        Self {
            client: Client::anon(),
            client_user: None,
            refresh_cookie: false,
        }
    }
}

pub fn create(conn: &mut PgConnection, user_id: i64, kind: SessionKind) -> QueryResult<String> {
    delete_expired(conn)?;
    update::user::last_login_time(conn, user_id)?;

    let token = auth::random_token::<32>();
    NewUserSession {
        id: auth::hash_token(&token),
        user_id,
        kind,
    }
    .insert_into(user_session::table)
    .execute(conn)?;
    Ok(token)
}

pub fn revoke(conn: &mut PgConnection, token: &str) -> QueryResult<()> {
    diesel::delete(user_session::table.find(auth::hash_token(token))).execute(conn)?;
    Ok(())
}

pub fn kind(conn: &mut PgConnection, token: &str) -> QueryResult<Option<SessionKind>> {
    user_session::table
        .find(auth::hash_token(token))
        .select(user_session::kind)
        .first(conn)
        .optional()
}

pub fn revoke_all(conn: &mut PgConnection, user_id: i64) -> QueryResult<()> {
    diesel::delete(user_session::table.filter(user_session::user_id.eq(user_id))).execute(conn)?;
    Ok(())
}

pub fn authenticate(conn: &mut PgConnection, config: &Config, token: &str) -> QueryResult<Session> {
    let id = auth::hash_token(token);
    let Some(row): Option<SessionRow> = user_session::table
        .inner_join(user::table)
        .select((
            user::id,
            user::name,
            lower(user::name),
            user::avatar_style,
            user::rank,
            user_session::kind,
            user_session::creation_time,
            user_session::expiration_time,
            user_session::last_usage_time,
        ))
        .filter(user_session::id.eq(id))
        .filter(user_session::kind.ne(SessionKind::Api))
        .first(conn)
        .optional()?
    else {
        return Ok(Session::anon());
    };

    let now = DateTime::now();
    if row.is_expired(now) {
        return Ok(Session::anon());
    }

    let renew = now - row.last_usage_time >= RENEWAL_INTERVAL;
    if renew {
        diesel::update(user_session::table.find(id))
            .set(user_session::last_usage_time.eq(now))
            .execute(conn)?;
        update::user::last_login_time(conn, row.user_id)?;
    }

    Ok(Session {
        client: Client::new(Some(row.user_id), row.rank),
        client_user: Some(MicroUser::new(config, row.name, &row.lowercase_name, row.avatar_style)),
        refresh_cookie: renew && row.kind == SessionKind::Persistent,
    })
}

pub fn cookie(config: &Config, token: String, kind: SessionKind) -> Cookie<'static> {
    let secure = config
        .domain
        .as_deref()
        .is_some_and(|domain| domain.starts_with("https://"));
    let mut cookie = Cookie::build((SESSION_COOKIE, token))
        .path("/") // TODO: Adjust to base URL
        .http_only(true)
        .secure(secure)
        .same_site(SameSite::Lax);
    if kind == SessionKind::Persistent {
        cookie = cookie.max_age(PERSISTENT_IDLE_LIFETIME);
    }
    cookie.build()
}

pub fn removal_cookie() -> Cookie<'static> {
    Cookie::build(SESSION_COOKIE).path("/").build() // TODO: Adjust to base URL
}

// TODO: Make these configurable
const TRANSIENT_IDLE_LIFETIME: Duration = Duration::days(1);
const PERSISTENT_IDLE_LIFETIME: Duration = Duration::days(30);
const MAX_LIFETIME: Duration = Duration::days(365);
const RENEWAL_INTERVAL: Duration = Duration::minutes(5);

#[derive(Queryable)]
struct SessionRow {
    user_id: i64,
    name: SmallString,
    lowercase_name: SmallString,
    avatar_style: AvatarStyle,
    rank: UserRank,
    kind: SessionKind,
    creation_time: DateTime,
    expiration_time: Option<DateTime>,
    last_usage_time: DateTime,
}

impl SessionRow {
    fn is_expired(&self, now: DateTime) -> bool {
        let idle_lifetime = match self.kind {
            SessionKind::Transient => TRANSIENT_IDLE_LIFETIME,
            SessionKind::Persistent => PERSISTENT_IDLE_LIFETIME,
            SessionKind::Api => {
                return self
                    .expiration_time
                    .is_some_and(|expiration_time| now >= expiration_time);
            }
        };
        let idle_expiration = self.last_usage_time + idle_lifetime;
        let max_expiration = self.creation_time + MAX_LIFETIME;
        now >= std::cmp::min(idle_expiration, max_expiration)
    }
}

fn delete_expired(conn: &mut PgConnection) -> QueryResult<()> {
    let now = DateTime::now();
    let past_max_lifetime = user_session::kind
        .ne(SessionKind::Api)
        .and(user_session::creation_time.le(now - MAX_LIFETIME));
    let transient_idle = user_session::kind
        .eq(SessionKind::Transient)
        .and(user_session::last_usage_time.le(now - TRANSIENT_IDLE_LIFETIME));
    let persistent_idle = user_session::kind
        .eq(SessionKind::Persistent)
        .and(user_session::last_usage_time.le(now - PERSISTENT_IDLE_LIFETIME));
    let api_expired = user_session::kind
        .eq(SessionKind::Api)
        .and(user_session::expiration_time.le(now));
    let expired = past_max_lifetime.or(transient_idle).or(persistent_idle).or(api_expired);
    diesel::delete(user_session::table.filter(expired)).execute(conn)?;
    Ok(())
}
