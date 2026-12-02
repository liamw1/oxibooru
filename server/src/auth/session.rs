use crate::auth::Client;
use crate::config::Config;
use crate::content::hash::Checksum;
use crate::model::enums::{AvatarStyle, UserRank};
use crate::resource::user::MicroUser;
use crate::schema::{user, user_session};
use crate::string::{SmallString, lower};
use crate::time::DateTime;
use crate::update;
use axum_extra::extract::cookie::{Cookie, SameSite};
use diesel::{ExpressionMethods, OptionalExtension, PgConnection, QueryDsl, QueryResult, Queryable, RunQueryDsl};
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

pub fn authenticate(conn: &mut PgConnection, config: &Config, token: &str) -> QueryResult<Session> {
    let id = hash(token);
    let Some(row): Option<SessionRow> = user_session::table
        .inner_join(user::table)
        .select((
            user::id,
            user::name,
            lower(user::name),
            user::avatar_style,
            user::rank,
            user_session::persistent,
            user_session::creation_time,
            user_session::last_usage_time,
        ))
        .filter(user_session::id.eq(id))
        .first(conn)
        .optional()?
    else {
        return Ok(Session::anon());
    };

    let now = DateTime::now();
    if now >= expiration_time(row.persistent, row.creation_time, row.last_usage_time) {
        // TODO: Periodically sweep expired sessions instead so abandoned ones get cleaned up
        diesel::delete(user_session::table.find(id)).execute(conn)?;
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
        refresh_cookie: renew && row.persistent,
    })
}

pub fn cookie(config: &Config, token: String, persistent: bool) -> Cookie<'static> {
    let secure = config
        .domain
        .as_deref()
        .is_some_and(|domain| domain.starts_with("https://"));
    let mut cookie = Cookie::build((SESSION_COOKIE, token))
        .path("/") // TODO: Adjust to base URL
        .http_only(true)
        .secure(secure)
        .same_site(SameSite::Lax);
    if persistent {
        cookie = cookie.max_age(PERSISTENT_IDLE_LIFETIME);
    }
    cookie.build()
}

pub fn removal_cookie() -> Cookie<'static> {
    Cookie::build(SESSION_COOKIE).path("/").build() // TODO: Adjust to base URL
}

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
    persistent: bool,
    creation_time: DateTime,
    last_usage_time: DateTime,
}

fn hash(token: &str) -> Checksum {
    Checksum::from(blake3::hash(token.as_bytes()))
}

fn expiration_time(persistent: bool, creation_time: DateTime, last_usage_time: DateTime) -> DateTime {
    let idle_lifetime = if persistent {
        PERSISTENT_IDLE_LIFETIME
    } else {
        TRANSIENT_IDLE_LIFETIME
    };
    let idle_expiration = last_usage_time + idle_lifetime;
    let max_expiration = creation_time + MAX_LIFETIME;
    std::cmp::min(idle_expiration, max_expiration)
}
