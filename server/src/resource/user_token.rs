use crate::content::hash::Checksum;
use crate::model::user::UserSession;
use crate::resource::field::Mask;
use crate::time::DateTime;
use serde::Serialize;
use server_macros::resource;
use strum::EnumString;
use utoipa::ToSchema;

#[derive(Clone, Copy, EnumString, ToSchema)]
#[strum(serialize_all = "camelCase")]
pub enum Field {
    Id,
    Name,
    Token,
    CreationTime,
    ExpirationTime,
    LastUsageTime,
}

impl From<Field> for u64 {
    fn from(value: Field) -> Self {
        value as u64
    }
}

/// A single API token.
#[resource]
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserTokenInfo {
    /// Identifier used to revoke the token.
    pub id: Checksum,
    /// The name of the token, unique among the user's tokens.
    pub name: String,
    /// The token that can be used to authenticate the user. Only present when the token is created.
    pub token: String,
    /// Time the token was created.
    pub creation_time: DateTime,
    /// Time when the token expires. `null` if it never expires.
    pub expiration_time: Option<DateTime>,
    /// The last time this token was used to authenticate a request.
    pub last_usage_time: DateTime,
}

impl UserTokenInfo {
    pub fn new(session: UserSession, token: Option<String>, fields: Mask<Field>) -> Self {
        Self {
            id: fields[Field::Id].then_some(session.id),
            name: fields[Field::Name].then(|| session.name.unwrap_or_default()),
            token: fields[Field::Token].then_some(token).flatten(),
            creation_time: fields[Field::CreationTime].then_some(session.creation_time),
            expiration_time: fields[Field::ExpirationTime].then_some(session.expiration_time),
            last_usage_time: fields[Field::LastUsageTime].then_some(session.last_usage_time),
        }
    }
}
