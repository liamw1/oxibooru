use crate::app::AppState;
use crate::auth::{Client, session};
use crate::resource::user::MicroUser;
use base64::prelude::BASE64_STANDARD;
use base64::{DecodeError, Engine};
use std::str::Utf8Error;
use thiserror::Error;

#[derive(Debug, Error)]
#[error(transparent)]
pub enum AuthenticationError {
    #[error("Token has expired")]
    ExpiredToken,
    FailedConnection(#[from] diesel::r2d2::PoolError),
    FailedQuery(#[from] diesel::result::Error),
    #[error("Invalid authentication type")]
    InvalidAuthType,
    InvalidEncoding(#[from] DecodeError),
    #[error("Authentication credentials are malformed")]
    MalformedCredentials,
    #[error("Invalid username and password combination")]
    UsernamePasswordMismatch,
    #[error("Invalid username and token combination")]
    UsernameTokenMismatch,
    Utf8Conversion(#[from] Utf8Error),
}

pub async fn authenticate_user(
    state: &AppState,
    auth: &str,
) -> Result<(Client, Option<MicroUser>), AuthenticationError> {
    let (auth_type, credentials) = auth.split_once(' ').ok_or(AuthenticationError::MalformedCredentials)?;
    if !auth_type.eq_ignore_ascii_case("Token") {
        return Err(AuthenticationError::InvalidAuthType);
    }

    let (username, token) = decode_credentials(credentials)?;
    let mut conn = state.connection_pool.get().await?;
    let (client, client_user) = session::authenticate_api(conn.as_mut(), &state.config, &username, &token)?;
    Ok((client, Some(client_user)))
}

#[cfg(test)]
pub fn token_credentials_for(username: &str, token: &str) -> String {
    let credentials = format!("{username}:{token}");
    format!("Token {}", BASE64_STANDARD.encode(credentials))
}

/// `credentials` are sent base64 encoded, so this function decodes them to utf-8.
fn decode_credentials(credentials: &str) -> Result<(String, String), AuthenticationError> {
    let decoded_credentials = BASE64_STANDARD.decode(credentials)?;
    let utf8_encoded_credentials = std::str::from_utf8(&decoded_credentials)?;
    utf8_encoded_credentials
        .split_once(':')
        .map(|(username, token)| (username.to_owned(), token.to_owned()))
        .ok_or(AuthenticationError::MalformedCredentials)
}
