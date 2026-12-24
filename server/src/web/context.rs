use crate::api;
use crate::api::error::{ApiError, ApiResult};
use crate::app::AppState;
use crate::auth::Client;
use crate::config::Action;
use crate::model::enums::{PostType, UserRank};
use crate::model::settings::BrowsingSettings;
use crate::resource::NotRequested;
use crate::resource::comment::CommentInfo;
use crate::resource::user::MicroUser;
use axum::RequestPartsExt;
use axum::extract::{Extension, FromRef, FromRequestParts, State};
use axum::http::request::Parts;
use std::borrow::{Borrow, Cow};
use std::ops::Deref;
use strum::IntoEnumIterator;

#[derive(Clone)]
pub struct Context {
    pub state: AppState,
    pub client: Client,
    pub client_user: Option<MicroUser>,
    pub settings: BrowsingSettings,
}

impl Context {
    pub fn to_api(&self) -> api::context::Context {
        api::context::Context::new(self.state.clone(), self.client)
    }

    pub fn site_name(&self) -> &str {
        &self.config.public_info.name
    }

    pub fn display_name<'a>(&self, name: &'a str) -> Cow<'a, str> {
        if self.settings.underscores_as_spaces {
            Cow::Owned(name.replace('_', " "))
        } else {
            Cow::Borrowed(name)
        }
    }

    pub fn safety_enabled(&self) -> bool {
        self.config.public_info.enable_safety
    }

    pub fn is_client(&self, owner: Option<&str>) -> bool {
        self.client_user.as_ref().is_some_and(|user| Some(&*user.name) == owner)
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

    pub fn can_edit_comment(&self, comment: &CommentInfo) -> Result<bool, NotRequested> {
        comment.author().map(|author| {
            self.has_privilege(Action::CommentEditOwn)
                && (self.is_client(author) || self.has_privilege(Action::CommentEditAny))
        })
    }

    pub fn can_delete_comment(&self, comment: &CommentInfo) -> Result<bool, NotRequested> {
        comment.author().map(|author| {
            self.has_privilege(Action::CommentDeleteOwn)
                && (self.is_client(author) || self.has_privilege(Action::CommentDeleteAny))
        })
    }

    pub fn can_edit_posts(&self) -> bool {
        self.has_privilege(Action::PostEditContent)
            || self.has_privilege(Action::PostEditDescription)
            || self.has_privilege(Action::PostEditFlag)
            || self.has_privilege(Action::PostEditNote)
            || self.has_privilege(Action::PostEditRelation)
            || self.has_privilege(Action::PostEditSafety)
            || self.has_privilege(Action::PostEditSource)
            || self.has_privilege(Action::PostEditTag)
            || self.has_privilege(Action::PostEditThumbnail)
            || self.has_privilege(Action::PostFeature)
            || self.has_privilege(Action::PostDelete)
            || self.has_privilege(Action::PostMerge)
    }

    pub fn can_edit_notes(&self, post_type: impl Borrow<PostType>) -> bool {
        self.has_privilege(Action::PostEditNote) && post_type.borrow().supports_notes()
    }

    pub fn can_edit_pools(&self) -> bool {
        self.has_privilege(Action::PoolEditName)
            || self.has_privilege(Action::PoolEditCategory)
            || self.has_privilege(Action::PoolEditDescription)
            || self.has_privilege(Action::PoolEditPost)
    }

    pub fn can_edit_pool_categories(&self) -> bool {
        self.has_privilege(Action::PoolCategoryCreate)
            || self.has_privilege(Action::PoolCategoryEditName)
            || self.has_privilege(Action::PoolCategoryEditColor)
            || self.has_privilege(Action::PoolCategoryDelete)
            || self.has_privilege(Action::PoolCategorySetDefault)
    }

    pub fn can_edit_tags(&self) -> bool {
        self.has_privilege(Action::TagEditName)
            || self.has_privilege(Action::TagEditCategory)
            || self.has_privilege(Action::TagEditDescription)
            || self.has_privilege(Action::TagEditImplication)
            || self.has_privilege(Action::TagEditSuggestion)
    }

    pub fn can_edit_tag_categories(&self) -> bool {
        self.has_privilege(Action::TagCategoryCreate)
            || self.has_privilege(Action::TagCategoryEditName)
            || self.has_privilege(Action::TagCategoryEditColor)
            || self.has_privilege(Action::TagCategoryEditOrder)
            || self.has_privilege(Action::TagCategoryDelete)
            || self.has_privilege(Action::TagCategorySetDefault)
    }

    pub fn can_edit_user(&self, name: &str, rank: impl Borrow<UserRank> + Copy) -> bool {
        self.can_edit_user_name(name, rank)
            || self.can_edit_user_password(name, rank)
            || self.can_edit_user_email(name, rank)
            || self.can_edit_user_avatar(name, rank)
            || self.can_edit_user_rank(name, rank)
    }

    pub fn can_edit_user_name(&self, name: &str, rank: impl Borrow<UserRank>) -> bool {
        self.can_act_on_user(name, *rank.borrow(), Action::UserEditSelfName, Action::UserEditAnyName)
    }

    pub fn can_edit_user_password(&self, name: &str, rank: impl Borrow<UserRank>) -> bool {
        self.can_act_on_user(name, *rank.borrow(), Action::UserEditSelfPass, Action::UserEditAnyPass)
    }

    pub fn can_edit_user_email(&self, name: &str, rank: impl Borrow<UserRank>) -> bool {
        self.can_act_on_user(name, *rank.borrow(), Action::UserEditSelfEmail, Action::UserEditAnyEmail)
    }

    pub fn can_edit_user_avatar(&self, name: &str, rank: impl Borrow<UserRank>) -> bool {
        self.can_act_on_user(name, *rank.borrow(), Action::UserEditSelfAvatar, Action::UserEditAnyAvatar)
    }

    pub fn can_edit_user_rank(&self, name: &str, rank: impl Borrow<UserRank>) -> bool {
        self.can_act_on_user(name, *rank.borrow(), Action::UserEditSelfRank, Action::UserEditAnyRank)
    }

    pub fn can_delete_user(&self, name: &str, rank: impl Borrow<UserRank>) -> bool {
        self.can_act_on_user(name, *rank.borrow(), Action::UserDeleteSelf, Action::UserDeleteAny)
    }

    pub fn can_list_user_tokens(&self, name: &str, rank: impl Borrow<UserRank>) -> bool {
        self.can_act_on_user(name, *rank.borrow(), Action::UserTokenListSelf, Action::UserTokenListAny)
    }

    pub fn can_create_user_token(&self, name: &str, rank: impl Borrow<UserRank>) -> bool {
        self.can_act_on_user(name, *rank.borrow(), Action::UserTokenCreateSelf, Action::UserTokenCreateAny)
    }

    pub fn can_delete_user_token(&self, name: &str, rank: impl Borrow<UserRank>) -> bool {
        self.can_act_on_user(name, *rank.borrow(), Action::UserTokenDeleteSelf, Action::UserTokenDeleteAny)
    }

    pub fn assignable_ranks(&self) -> impl Iterator<Item = UserRank> {
        UserRank::iter().filter(|&rank| rank != UserRank::Anonymous && rank <= self.client.rank)
    }

    fn can_act_on_user(&self, name: &str, rank: UserRank, action_self: Action, action_any: Action) -> bool {
        let can_act_on_other = self.has_privilege(action_any) && self.client.rank >= rank;
        self.has_privilege(action_self) && (self.is_client(Some(name)) || can_act_on_other)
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
        let client_user = parts.extensions.get().cloned().unwrap_or_default();
        let settings = parts.extensions.get().copied().unwrap_or_default();
        Ok(Self {
            state,
            client,
            client_user,
            settings,
        })
    }
}
