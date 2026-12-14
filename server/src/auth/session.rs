use crate::auth::Client;
use crate::auth::header::AuthenticationError;
use crate::config::Config;
use crate::content::hash::Checksum;
use crate::model::enums::{AvatarStyle, SessionKind, UserRank};
use crate::model::settings::BrowsingSettings;
use crate::model::user::NewUserSession;
use crate::resource::user::MicroUser;
use crate::schema::{user, user_session, user_settings};
use crate::string::{SmallString, lower};
use crate::time::DateTime;
use crate::{auth, update};
use axum_extra::extract::cookie::{Cookie, SameSite};
use diesel::{
    BoolExpressionMethods, ExpressionMethods, Insertable, JoinOnDsl, NullableExpressionMethods, OptionalExtension,
    PgConnection, QueryDsl, QueryResult, Queryable, RunQueryDsl,
};
use time::Duration;

pub const SESSION_COOKIE: &str = "session";

pub struct Session {
    pub client: Client,
    pub client_user: Option<MicroUser>,
    pub settings: Option<BrowsingSettings>,
    pub refresh_cookie: bool,
}

impl Session {
    pub fn anon() -> Self {
        Self {
            client: Client::anon(),
            client_user: None,
            settings: None,
            refresh_cookie: false,
        }
    }
}

pub fn create(conn: &mut PgConnection, user_id: i64, kind: SessionKind) -> QueryResult<String> {
    update::user::last_login_time(conn, user_id)?;
    insert(conn, user_id, kind, None, None)
}

pub fn create_api(
    conn: &mut PgConnection,
    user_id: i64,
    name: &str,
    expiration_time: Option<DateTime>,
) -> QueryResult<String> {
    insert(conn, user_id, SessionKind::Api, Some(name), expiration_time)
}

pub fn id(token: &str) -> Checksum {
    auth::hash_token(token)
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
    let Some(row) = find(conn, &id, Lookup::Browser)? else {
        return Ok(Session::anon());
    };

    let now = DateTime::now();
    if row.is_expired(now) {
        return Ok(Session::anon());
    }

    let renewed = row.renew(conn, &id, now)?;
    Ok(Session {
        client: Client::new(Some(row.user_id), row.rank),
        client_user: Some(MicroUser::new(config, row.name, &row.lowercase_name, row.avatar_style)),
        settings: Some(row.settings.unwrap_or_default()),
        refresh_cookie: renewed && row.kind == SessionKind::Persistent,
    })
}

pub fn authenticate_api(conn: &mut PgConnection, username: &str, token: &str) -> Result<Client, AuthenticationError> {
    let id = auth::hash_token(token);
    let row = find(conn, &id, Lookup::Api { username })?.ok_or(AuthenticationError::UsernameTokenMismatch)?;

    let now = DateTime::now();
    if row.is_expired(now) {
        return Err(AuthenticationError::ExpiredToken);
    }

    row.renew(conn, &id, now)?;
    Ok(Client::new(Some(row.user_id), row.rank))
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

pub fn delete_expired(conn: &mut PgConnection) -> QueryResult<()> {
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

#[cfg(test)]
pub fn insert_test_session(
    conn: &mut PgConnection,
    user_id: i64,
    token: &str,
    kind: SessionKind,
    expiration_time: Option<DateTime>,
) -> QueryResult<()> {
    NewUserSession {
        id: auth::hash_token(token),
        user_id,
        kind,
        name: (kind == SessionKind::Api).then_some(token),
        expiration_time,
    }
    .insert_into(user_session::table)
    .on_conflict_do_nothing()
    .execute(conn)?;
    Ok(())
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
    settings: Option<BrowsingSettings>,
}

impl SessionRow {
    fn renew(&self, conn: &mut PgConnection, id: &Checksum, now: DateTime) -> QueryResult<bool> {
        if now - self.last_usage_time < RENEWAL_INTERVAL {
            return Ok(false);
        }

        diesel::update(user_session::table.find(id))
            .set(user_session::last_usage_time.eq(now))
            .execute(conn)?;
        if self.kind != SessionKind::Api {
            update::user::last_login_time(conn, self.user_id)?;
        }
        Ok(true)
    }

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

#[derive(Clone, Copy)]
enum Lookup<'a> {
    Browser,
    Api { username: &'a str },
}

fn insert(
    conn: &mut PgConnection,
    user_id: i64,
    kind: SessionKind,
    name: Option<&str>,
    expiration_time: Option<DateTime>,
) -> QueryResult<String> {
    delete_expired(conn)?;

    let token = auth::random_token::<32>();
    NewUserSession {
        id: auth::hash_token(&token),
        user_id,
        kind,
        name,
        expiration_time,
    }
    .insert_into(user_session::table)
    .execute(conn)?;
    Ok(token)
}

fn find(conn: &mut PgConnection, id: &Checksum, lookup: Lookup) -> QueryResult<Option<SessionRow>> {
    let mut query = user_session::table
        .inner_join(user::table)
        .left_join(user_settings::table.on(user_settings::user_id.eq(user_session::user_id)))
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
            user_settings::settings.nullable(),
        ))
        .filter(user_session::id.eq(id))
        .into_boxed();
    query = match lookup {
        Lookup::Browser => query.filter(user_session::kind.ne(SessionKind::Api)),
        Lookup::Api { username } => query
            .filter(user_session::kind.eq(SessionKind::Api))
            .filter(user::name.eq(username)),
    };
    query.first(conn).optional()
}
