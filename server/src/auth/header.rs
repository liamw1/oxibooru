use crate::app::AppState;
use crate::auth::{self, Client};
use crate::resource::user::MicroUser;
use crate::schema::{user, user_token};
use crate::string::{SmallString, lower};
use crate::time::DateTime;
use base64::prelude::BASE64_STANDARD;
use base64::{DecodeError, Engine};
use diesel::{ExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl};
use std::str::Utf8Error;
use std::sync::Arc;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
#[error(transparent)]
pub enum AuthenticationError {
    #[error("Token has been disabled")]
    DisabledToken,
    #[error("Token has expired")]
    ExpiredToken,
    FailedConnection(#[from] diesel::r2d2::PoolError),
    FailedQuery(#[from] diesel::result::Error),
    #[error("Invalid authentication type")]
    InvalidAuthType,
    InvalidEncoding(#[from] DecodeError),
    #[error("Authentication credentials are malformed")]
    MalformedCredentials,
    MalformedToken(#[from] uuid::Error),
    #[error("Invalid username and password combination")]
    UsernamePasswordMismatch,
    #[error("Invalid username and token combination")]
    UsernameTokenMismatch,
    Utf8Conversion(#[from] Utf8Error),
}

/// Authentication can either be done by token-based authentication (recommended)
/// or by sending password as plaintext.
pub async fn authenticate_user(
    state: &AppState,
    auth: &str,
) -> Result<(Client, Option<MicroUser>), AuthenticationError> {
    let (auth_type, credentials) = auth.split_once(' ').ok_or(AuthenticationError::MalformedCredentials)?;
    match auth_type {
        "Basic" => basic_access_authentication(state, credentials).await,
        "Token" => token_authentication(state, credentials).await,
        _ => Err(AuthenticationError::InvalidAuthType),
    }
}

#[cfg(test)]
pub fn basic_credentials_for(username: &str, password: &str) -> String {
    let credentials = format!("{username}:{password}");
    format!("Basic {}", BASE64_STANDARD.encode(credentials))
}

#[cfg(test)]
pub fn token_credentials_for(username: &str, token: Uuid) -> String {
    let credentials = format!("{username}:{token}");
    format!("Token {}", BASE64_STANDARD.encode(credentials))
}

/// `credentials` are sent base64 encoded, so this function decodes them to utf-8.
fn decode_credentials(credentials: &str) -> Result<(String, String), AuthenticationError> {
    let decoded_credentials = BASE64_STANDARD.decode(credentials)?;
    let utf8_encoded_credentials = std::str::from_utf8(&decoded_credentials)?;
    utf8_encoded_credentials
        .split_once(':')
        .map(|(username, pass)| (username.to_owned(), pass.to_owned()))
        .ok_or(AuthenticationError::MalformedCredentials)
}

/// Checks that the given `credentials` are of the form "username:password"
/// and that the username/password combination is valid.
async fn basic_access_authentication(
    state: &AppState,
    credentials: &str,
) -> Result<(Client, Option<MicroUser>), AuthenticationError> {
    let (username, password) = decode_credentials(credentials)?;
    let user: Option<(_, _, SmallString, _, _, String)> = {
        let mut conn = state.connection_pool.get().await?;
        user::table
            .select((user::id, user::name, lower(user::name), user::avatar_style, user::rank, user::password_hash))
            .filter(user::name.eq(username))
            .first(conn.as_mut())
            .optional()?
    };

    // For security reasons, don't give any indication to the user if it was the password
    // or the username that was incorrect.
    tokio::task::spawn_blocking({
        let config = Arc::clone(&state.config);
        move || {
            let password_hash = user.as_ref().map(|(.., password_hash)| password_hash.as_str());
            let is_valid = auth::password::verify_login(&config, password_hash, &password);
            match user {
                Some((user_id, name, lowercase_name, avatar_style, rank, _)) if is_valid => {
                    let client_user = MicroUser::new(&config, name, &lowercase_name, avatar_style);
                    Ok((Client::new(Some(user_id), rank), Some(client_user)))
                }
                _ => Err(AuthenticationError::UsernamePasswordMismatch),
            }
        }
    })
    .await
    .unwrap()
}

/// Checks that the given `credentials` are of the form "username:token"
/// and that the username/token combination is valid and non-expired.
async fn token_authentication(
    state: &AppState,
    credentials: &str,
) -> Result<(Client, Option<MicroUser>), AuthenticationError> {
    let (username, unparsed_token) = decode_credentials(credentials)?;
    let token = Uuid::parse_str(&unparsed_token)?;
    let mut conn = state.connection_pool.get().await?;

    let (user_id, name, lowercase_name, avatar_style, rank, enabled, expiration): (
        _,
        _,
        SmallString,
        _,
        _,
        bool,
        Option<DateTime>,
    ) = user_token::table
        .inner_join(user::table)
        .select((
            user::id,
            user::name,
            lower(user::name),
            user::avatar_style,
            user::rank,
            user_token::enabled,
            user_token::expiration_time,
        ))
        .filter(user::name.eq(username))
        .filter(user_token::id.eq(token))
        .first(conn.as_mut())
        .optional()?
        .ok_or(AuthenticationError::UsernameTokenMismatch)?;
    if !enabled {
        Err(AuthenticationError::DisabledToken)
    } else if expiration.is_some_and(|expiration_time| DateTime::now() > expiration_time) {
        Err(AuthenticationError::ExpiredToken)
    } else {
        let client_user = MicroUser::new(&state.config, name, &lowercase_name, avatar_style);
        Ok((Client::new(Some(user_id), rank), Some(client_user)))
    }
}
