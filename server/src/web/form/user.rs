use crate::api::error::ApiResult;
use crate::api::user::UserUpdateBody;
use crate::api::user_token::UserTokenCreateBody;
use crate::content::upload::UploadToken;
use crate::extract::DeleteBody;
use crate::model::enums::{AvatarStyle, UserRank};
use crate::resource::NotRequested;
use crate::resource::user::UserInfo;
use crate::resource::user_token::UserTokenInfo;
use crate::string::{SecretString, SmallString};
use crate::time::DateTime;
use crate::web::PathForm;
use crate::web::context::Context;
use crate::web::form::{self, FormField, SelectField};
use serde::Deserialize;
use time::Date;

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EditOperation {
    #[default]
    Save,
    Auto,
    Upload,
    AddAvatarUrl,
}

pub type EditPathForm = PathForm<SmallString, EditForm>;

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct EditForm {
    #[serde(default)]
    pub operation: EditOperation,
    pub version: DateTime,
    pub name: Option<FormField<SmallString>>,
    pub password: Option<SecretString>,
    pub email: Option<FormField<String>>,
    pub rank: Option<SelectField<UserRank>>,
    pub avatar_style: Option<SelectField<AvatarStyle>>,
    pub avatar_token: Option<UploadToken>,
    #[serde(default)]
    pub new_avatar_url: String,
    pub target_rank: UserRank,
}

impl EditPathForm {
    pub fn initialize(user: &UserInfo) -> Result<Self, NotRequested> {
        let path = user.name()?.clone();
        let form = EditForm {
            operation: EditOperation::Save,
            version: user.version()?,
            name: Some(FormField::from(path.clone())),
            password: None,
            email: user
                .email()?
                .exposed()
                .map(|email| FormField::from(email.clone().unwrap_or_default())),
            rank: Some(SelectField::from(user.rank()?)),
            avatar_style: Some(SelectField::from(user.avatar_style()?)),
            avatar_token: None,
            new_avatar_url: String::new(),
            target_rank: user.rank()?,
        };
        Ok(Self { path, form })
    }

    pub fn is_dirty(&self) -> bool {
        self.avatar_token.is_some()
            || !self.new_avatar_url.is_empty()
            || self.name.as_ref().is_some_and(FormField::is_modified)
            || self.email.as_ref().is_some_and(FormField::is_modified)
            || self.rank.as_ref().is_some_and(SelectField::is_modified)
            || self.avatar_style.as_ref().is_some_and(SelectField::is_modified)
    }

    pub fn name(&self) -> Result<&str, !> {
        Ok(&self.path)
    }

    pub fn has_manual_avatar(&self) -> bool {
        self.avatar_style
            .as_ref()
            .is_some_and(|style| *style.current() == AvatarStyle::Manual)
    }

    pub fn set_avatar(&mut self, token: UploadToken) {
        if let Some(style) = &mut self.avatar_style {
            *style = SelectField {
                current: AvatarStyle::Manual,
                original: Some(*style.original()),
            };
        }
        self.avatar_token = Some(token);
    }

    pub async fn download_avatar(&mut self, ctx: &Context) -> ApiResult<()> {
        let mut token = None;
        form::download_url(ctx, &mut self.form.new_avatar_url, &mut token).await?;
        if let Some(token) = token {
            self.set_avatar(token);
        }
        Ok(())
    }

    pub fn to_body(&self) -> UserUpdateBody {
        UserUpdateBody {
            version: self.version,
            name: self.name.as_ref().and_then(FormField::form_value_cloned),
            password: self
                .password
                .as_ref()
                .filter(|password| !password.read().is_empty())
                .cloned(),
            email: self
                .email
                .as_ref()
                .and_then(FormField::form_value_deref)
                .map(|email| (!email.is_empty()).then(|| SecretString::from(email))),
            rank: self.rank.as_ref().and_then(SelectField::form_value_cloned),
            avatar_style: self.avatar_style.as_ref().and_then(SelectField::form_value_cloned),
            avatar_token: self.avatar_token.clone().filter(|_| self.has_manual_avatar()),
            avatar_url: None,
        }
    }
}

pub type DeletePathForm = PathForm<SmallString, DeleteForm>;

#[derive(Deserialize)]
pub struct DeleteForm {
    pub version: DateTime,
    pub rank: UserRank,
}

impl DeletePathForm {
    pub fn initialize(user: &UserInfo) -> Result<Self, NotRequested> {
        let path = user.name()?.clone();
        let form = DeleteForm {
            version: user.version()?,
            rank: user.rank()?,
        };
        Ok(Self { path, form })
    }

    pub fn name(&self) -> Result<&str, !> {
        Ok(&self.path)
    }

    pub fn to_body(&self) -> DeleteBody {
        DeleteBody { version: self.version }
    }
}

pub type TokenCreatePathForm = PathForm<SmallString, TokenCreateForm>;

#[derive(Default, Deserialize)]
pub struct TokenCreateForm {
    #[serde(default)]
    pub name: String,
    #[serde(default, deserialize_with = "form::optional_date")]
    pub expiration_date: Option<Date>,
}

impl TokenCreatePathForm {
    pub fn to_body(&self) -> UserTokenCreateBody {
        UserTokenCreateBody {
            name: self.form.name.clone(),
            expiration_time: self
                .expiration_date
                .map(|date| date.next_day().unwrap_or(Date::MAX).midnight().assume_utc().into()),
        }
    }
}

pub type TokenRevokePathForm = PathForm<SmallString, TokenRevokeForm>;

#[derive(Deserialize)]
pub struct TokenRevokeForm {
    pub id: String,
}

pub struct TokenList {
    pub name: SmallString,
    pub tokens: Vec<UserTokenInfo>,
    pub created_token: Option<String>,
    pub form: TokenCreateForm,
}

impl TokenList {
    pub fn name(&self) -> Result<&str, !> {
        Ok(&self.name)
    }
}
