use crate::api::error::{ApiError, ApiResult};
use crate::app::AppState;
use crate::auth::Client;
use crate::config::Action;
use crate::content::cache::RingCache;
use crate::db::Connection;
use crate::model::enums::UserRank;
use crate::search::preferences::Preferences;
use axum::RequestPartsExt;
use axum::extract::{Extension, FromRef, FromRequestParts, State};
use axum::http::request::Parts;
use diesel::result::Error as DieselError;
use std::ops::Deref;
use std::sync::{MutexGuard, PoisonError};

#[derive(Clone)]
pub struct Context {
    pub state: AppState,
    pub client: Client,
}

impl Context {
    pub fn new(state: AppState, client: Client) -> Self {
        Self { state, client }
    }

    pub async fn transaction<T, E, F>(&self, f: F) -> ApiResult<T>
    where
        T: Send + 'static,
        E: From<DieselError> + Send + 'static,
        F: FnOnce(&mut Connection, &Self) -> Result<T, E> + Send + 'static,
        ApiError: From<E>,
    {
        let ctx = self.clone();
        self.connection_pool.transaction(move |conn| f(conn, &ctx)).await
    }

    /// Checks if the client can perform given `action`.
    pub fn has_privilege(&self, action: Action) -> bool {
        self.client.rank >= self.config.privileges()[action]
    }

    /// Returns error if client cannot perform given `action`.
    pub fn verify_privilege(&self, action: Action) -> ApiResult<()> {
        self.has_privilege(action)
            .then_some(())
            .ok_or(ApiError::InsufficientPrivileges)
    }

    pub fn get_content_cache(&self) -> MutexGuard<'_, RingCache> {
        self.content_cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn preferences(&self) -> &Preferences {
        match self.client.rank {
            UserRank::Anonymous => &self.config.anonymous_preferences,
            UserRank::Restricted => &self.config.restricted_preferences,
            UserRank::Regular => &self.config.regular_preferences,
            UserRank::Power => &self.config.power_preferences,
            UserRank::Moderator => &self.config.moderator_preferences,
            UserRank::Administrator => &self.config.administrator_preferences,
        }
    }
}

impl Deref for Context {
    type Target = AppState;
    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl<S> FromRequestParts<S> for Context
where
    S: Send + Sync,
    AppState: FromRef<S>,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let Ok(State(state)) = State::<AppState>::from_request_parts(parts, state).await;
        let Extension(client) = parts.extract().await.map_err(ApiError::from)?;
        Ok(Self::new(state, client))
    }
}
