use crate::api::error::{ApiError, ApiResult};
use crate::api::post::{FeatureBody, PostMergeBody, PostUpdateBody};
use crate::content::upload::UploadToken;
use crate::extract::{DeleteBody, MergeBody};
use crate::model::enums::{MimeType, PostFlag, PostFlags, PostSafety, PostType};
use crate::model::settings::Fit;
use crate::resource::post::{Mode, Note, PostInfo};
use crate::resource::{JoinExt, NotRequested};
use crate::string::{LargeString, SmallString};
use crate::time::DateTime;
use crate::web::context::Context;
use crate::web::form::pool::ElementMap as PoolElementMap;
use crate::web::form::tag::ElementMap as TagElementMap;
use crate::web::form::{self, FormField, SelectField};
use crate::web::{self, Message, PathForm, WebResult};
use serde::{Deserialize, Deserializer, Serialize};
use std::str::FromStr;
use strum::Display;
use url::Url;

#[derive(Clone, Copy, Display, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum EditMode {
    Tag,
    Safety,
    Delete,
}

#[derive(PartialEq, Eq)]
pub enum Focus {
    Tag,
    Pool,
    None,
}

#[derive(Debug, Clone, Copy)]
pub enum Operation {
    Auto,
    Save,
    Feature,
    Delete,
    AddTag,
    AddPool,
    RemoveTag(i64),
    RemovePool(i64),
}

impl FromStr for Operation {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "auto" => Some(Self::Auto),
            "save" => Some(Self::Save),
            "feature" => Some(Self::Feature),
            "delete" => Some(Self::Delete),
            "add-tag" => Some(Self::AddTag),
            "add-pool" => Some(Self::AddPool),
            _ => {
                if let Some(index) = s.strip_prefix("remove-tag-") {
                    index.parse().map(Self::RemoveTag).ok()
                } else if let Some(index) = s.strip_prefix("remove-pool-") {
                    index.parse().map(Self::RemovePool).ok()
                } else {
                    None
                }
            }
        }
        .ok_or("Failed to parse post operation")
    }
}

impl<'de> Deserialize<'de> for Operation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = <&str>::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SocialOperation {
    Like,
    Dislike,
    Unrate,
    Favorite,
    Unfavorite,
}

#[derive(Deserialize)]
pub struct SocialForm {
    pub operation: SocialOperation,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct SafetyToggleForm {
    pub edit: Option<EditMode>,
    pub search_text: Option<String>,
    pub toggle: PostSafety,
}

pub type FitPathForm = PathForm<i64, FitForm>;

#[derive(Deserialize)]
pub struct FitForm {
    pub fit: Fit,
    pub query: Option<String>,
}

pub type EditPathForm = PathForm<i64, EditForm>;

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct EditForm {
    pub operation: Operation,
    pub version: DateTime,
    #[serde(default)]
    pub original_flags: Vec<PostFlag>,
    pub safety: Option<SelectField<PostSafety>>,
    pub relations: Option<FormField<String>>,
    pub flags: Option<FormField<Vec<PostFlag>>>,
    pub source: Option<FormField<LargeString>>,
    pub description: Option<FormField<LargeString>>,
    pub tags: Option<FormField<TagElementMap>>,
    pub pools: Option<FormField<PoolElementMap>>,
    #[serde(rename = "type")]
    type_: PostType,
    mime_type: MimeType,
    canvas_width: i32,
    canvas_height: i32,
    content_url: String,
    thumbnail_url: String,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    pub has_custom_thumbnail: bool,
    pub content_token: Option<UploadToken>,
    #[serde(default)]
    pub new_content_url: String,
    pub thumbnail_token: Option<UploadToken>,
    #[serde(default)]
    pub new_thumbnail_url: String,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    pub remove_thumbnail: bool,
    new_tags: Option<SmallString>,
    new_pools: Option<SmallString>,
}

impl EditPathForm {
    pub fn initialize(post: PostInfo) -> Result<Self, NotRequested> {
        let path = post.id()?;
        let form = EditForm {
            operation: Operation::Auto,
            version: post.version()?,
            original_flags: post.flags().map(PostFlags::to_vec)?,
            type_: post.type_()?,
            mime_type: post.mime_type()?,
            canvas_width: post.canvas_width()?,
            canvas_height: post.canvas_height()?,
            content_url: post.content_url().cloned()?,
            thumbnail_url: post.thumbnail_url().cloned()?,
            has_custom_thumbnail: post.has_custom_thumbnail()?,
            content_token: None,
            new_content_url: String::new(),
            thumbnail_token: None,
            new_thumbnail_url: String::new(),
            remove_thumbnail: false,
            safety: post.safety.map(SelectField::from),
            relations: post.relations.as_ref().map(JoinExt::joined).map(FormField::from),
            flags: post.flags.map(PostFlags::to_vec).map(FormField::from),
            source: post.source.map(FormField::from),
            description: post.description.map(FormField::from),
            tags: post.tags.map(TagElementMap::from).map(FormField::from),
            pools: post.pools.map(PoolElementMap::from).map(FormField::from),
            new_tags: None,
            new_pools: None,
        };
        Ok(Self { path, form })
    }

    pub fn is_dirty(&self) -> bool {
        self.content_token.is_some()
            || self.thumbnail_token.is_some()
            || !self.new_content_url.is_empty()
            || !self.new_thumbnail_url.is_empty()
            || self.remove_thumbnail
            || self.safety.as_ref().is_some_and(SelectField::is_modified)
            || self.relations.as_ref().is_some_and(FormField::is_modified)
            || self.flags.as_ref().is_some_and(FormField::is_modified)
            || self.source.as_ref().is_some_and(FormField::is_modified)
            || self.description.as_ref().is_some_and(FormField::is_modified)
            || self.tags.as_ref().is_some_and(FormField::is_modified)
            || self.pools.as_ref().is_some_and(FormField::is_modified)
    }

    pub fn id(&self) -> Result<i64, !> {
        Ok(self.path)
    }

    pub fn type_(&self) -> Result<PostType, !> {
        Ok(self.type_)
    }

    pub fn mime_type(&self) -> Result<MimeType, !> {
        Ok(self.mime_type)
    }

    pub fn canvas_width(&self) -> Result<i32, !> {
        Ok(self.canvas_width)
    }

    pub fn canvas_height(&self) -> Result<i32, !> {
        Ok(self.canvas_height)
    }

    pub fn content_url(&self) -> Result<&str, !> {
        Ok(&self.content_url)
    }

    pub fn thumbnail_url(&self) -> Result<&str, !> {
        Ok(&self.thumbnail_url)
    }

    pub fn flags(&self) -> Result<PostFlags, !> {
        Ok(PostFlags::from_slice(&self.original_flags))
    }

    pub fn tag_count(&self) -> usize {
        self.tags.as_ref().map_or(0, |tags| tags.current().len())
    }

    pub fn pool_count(&self) -> usize {
        self.pools.as_ref().map_or(0, |pools| pools.current().len())
    }

    pub fn note_count(&self) -> usize {
        0 // TODO
    }

    pub fn notes(&self) -> Result<&[Note], !> {
        Ok(&[]) // TODO
    }

    pub fn url<T: Serialize>(&self, mode: Mode, params: &T) -> Result<String, serde_urlencoded::ser::Error> {
        match mode {
            Mode::View => web::post_url(self.path, params),
            Mode::Edit => web::post_edit_url(self.path, params),
        }
    }

    pub fn to_body(&self) -> ApiResult<PostUpdateBody> {
        Ok(PostUpdateBody {
            version: self.version,
            safety: self.safety.as_ref().and_then(SelectField::form_value_cloned),
            source: self.source.as_ref().and_then(FormField::form_value_cloned),
            description: self.description.as_ref().and_then(FormField::form_value_cloned),
            relations: self
                .relations
                .as_ref()
                .and_then(FormField::form_value_deref)
                .map(form::split_into_ids)
                .transpose()?,
            tags: self
                .tags
                .as_ref()
                .and_then(FormField::form_value)
                .map(TagElementMap::names),
            pools: self
                .pools
                .as_ref()
                .and_then(FormField::form_value)
                .map(PoolElementMap::names),
            notes: None,
            flags: self.flags.as_ref().and_then(FormField::form_value_cloned),
            content_token: self.content_token.clone(),
            content_url: parse_url(&self.new_content_url)?,
            thumbnail_token: if self.remove_thumbnail {
                Some(None)
            } else {
                self.thumbnail_token.clone().map(Some)
            },
            thumbnail_url: parse_url(&self.new_thumbnail_url)?,
        })
    }

    pub fn replaces_media(&self) -> bool {
        self.content_token.is_some()
            || self.thumbnail_token.is_some()
            || self.remove_thumbnail
            || !self.new_content_url.trim().is_empty()
            || !self.new_thumbnail_url.trim().is_empty()
    }

    pub fn to_feature_body(&self) -> FeatureBody {
        FeatureBody { id: self.path }
    }

    pub fn to_delete_body(&self) -> DeleteBody {
        DeleteBody { version: self.version }
    }

    pub fn with_tag_removed(mut self, index: i64) -> (Self, Focus, Message) {
        if let Some(tags) = &mut self.tags {
            tags.current.remove(&index);
        }
        (self, Focus::None, Message::None)
    }

    pub fn with_pool_removed(mut self, index: i64) -> (Self, Focus, Message) {
        if let Some(pools) = &mut self.pools {
            pools.current.remove(&index);
        }
        (self, Focus::None, Message::None)
    }

    pub async fn with_new_tags(mut self, ctx: Context) -> WebResult<(Self, Focus, Message)> {
        if let Some(new_names) = self.new_tags.take()
            && !new_names.is_empty()
        {
            self.tags
                .get_or_insert_default()
                .current
                .append_tags(ctx, &new_names)
                .await?;
        }
        Ok((self, Focus::None, Message::None))
    }

    pub async fn with_new_pools(mut self, ctx: Context) -> WebResult<(Self, Focus, Message)> {
        if let Some(new_names) = self.new_pools.take()
            && !new_names.is_empty()
        {
            self.pools
                .get_or_insert_default()
                .current
                .append_pools(ctx, &new_names)
                .await?;
        }
        Ok((self, Focus::None, Message::None))
    }

    pub async fn auto_modify(self, ctx: Context) -> WebResult<(Self, Focus, Message)> {
        let has_tag_input = !self.new_tags.as_deref().is_none_or(str::is_empty);
        let has_pool_input = !self.new_pools.as_deref().is_none_or(str::is_empty);
        let focus = match (has_tag_input, has_pool_input) {
            (false | true, true) => Focus::Pool,
            (true, false) => Focus::Tag,
            (false, false) => Focus::None,
        };

        let (form, ..) = self.with_new_tags(ctx.clone()).await?;
        let (form, ..) = form.with_new_pools(ctx).await?;
        Ok((form, focus, Message::None))
    }
}

#[derive(Clone, Copy, Display, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum Side {
    Left,
    Right,
}

pub type MergeSearchPathForm = PathForm<i64, MergeSearchForm>;

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MergeSearchForm {
    pub target_id: i64,
}

pub type MergePathForm = PathForm<i64, MergeForm>;

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MergeForm {
    pub version: DateTime,
    pub target_id: i64,
    pub target_version: DateTime,
    pub merge_to: Side,
    pub content: Side,
}

impl MergePathForm {
    pub fn to_body(&self) -> PostMergeBody {
        let post_info = match self.merge_to {
            Side::Left => MergeBody {
                remove: self.target_id,
                merge_to: self.path,
                remove_version: self.target_version,
                merge_to_version: self.version,
            },
            Side::Right => MergeBody {
                remove: self.path,
                merge_to: self.target_id,
                remove_version: self.version,
                merge_to_version: self.target_version,
            },
        };
        PostMergeBody {
            post_info,
            replace_content: self.content != self.merge_to,
        }
    }
}

fn parse_url(url: &str) -> ApiResult<Option<Url>> {
    let url = url.trim();
    if url.is_empty() {
        return Ok(None);
    }
    Url::parse(url).map(Some).map_err(|err| ApiError::FromStr(err.into()))
}
