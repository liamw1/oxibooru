use crate::content::hash::Checksum;
use crate::model::enums::{AvatarStyle, SessionKind, UserRank};
use crate::schema::{password_reset, user, user_session};
use crate::string::{SecretString, SmallString};
use crate::time::DateTime;
use diesel::pg::Pg;
use diesel::{Identifiable, Insertable, Queryable, Selectable};
use std::option::Option;

#[derive(Insertable)]
#[diesel(table_name = user)]
#[diesel(check_for_backend(Pg))]
pub struct NewUser<'a> {
    pub name: &'a str,
    pub password_hash: &'a str,
    pub password_salt: &'a str,
    pub email: Option<&'a str>,
    pub rank: UserRank,
    pub avatar_style: AvatarStyle,
}

#[derive(Identifiable, Queryable, Selectable)]
#[diesel(table_name = user)]
#[diesel(check_for_backend(Pg))]
pub struct User {
    pub id: i64,
    pub name: SmallString,
    pub password_hash: SecretString,
    pub password_salt: SecretString,
    pub email: Option<SecretString>,
    pub rank: UserRank,
    pub avatar_style: AvatarStyle,
    pub creation_time: DateTime,
    pub last_login_time: DateTime,
    pub last_edit_time: DateTime,
    #[allow(dead_code)]
    custom_avatar_size: i64,
    #[allow(dead_code)]
    search_seed: f32,
}

#[derive(Insertable)]
#[diesel(table_name = user_session)]
#[diesel(check_for_backend(Pg))]
pub struct NewUserSession<'a> {
    pub id: Checksum,
    pub user_id: i64,
    pub kind: SessionKind,
    pub name: Option<&'a str>,
    pub expiration_time: Option<DateTime>,
}

#[derive(Queryable, Selectable)]
#[diesel(table_name = user_session)]
#[diesel(check_for_backend(Pg))]
pub struct UserSession {
    pub id: Checksum,
    pub name: Option<String>,
    pub creation_time: DateTime,
    pub expiration_time: Option<DateTime>,
    pub last_usage_time: DateTime,
}

#[derive(Insertable)]
#[diesel(table_name = password_reset)]
#[diesel(check_for_backend(Pg))]
pub struct NewPasswordReset {
    pub id: Checksum,
    pub user_id: i64,
}
