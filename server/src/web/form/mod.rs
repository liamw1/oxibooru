use crate::api::error::{ApiError, ApiResult};
use crate::content::upload::UploadToken;
use crate::content::{Content, download};
use crate::filesystem;
use crate::string::{self, SmallString};
use crate::web::context::Context;
use axum::extract::Multipart;
use axum::extract::multipart::Field;
use serde::de::{DeserializeOwned, IntoDeserializer};
use serde::{Deserialize, Deserializer};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::num::ParseIntError;
use std::ops::Deref;
use strum::Display;
use time::Date;
use tokio::task::JoinHandle;
use url::{Url, form_urlencoded};

pub mod comment;
pub mod gallery;
pub mod login;
pub mod password_reset;
pub mod pool;
pub mod pool_category;
pub mod post;
pub mod settings;
pub mod tag;
pub mod tag_category;
pub mod upload;
pub mod user;

#[derive(Clone, Copy, Default, Display)]
#[strum(serialize_all = "lowercase")]
pub enum ElementClass {
    New,
    Added,
    Duplicate,
    Implication,
    #[default]
    #[strum(serialize = "")]
    None,
}

#[derive(Deserialize)]
pub struct FormField<T> {
    #[serde(default)]
    current: T,
    #[serde(default = "some_default")]
    original: Option<T>,
}

impl<T> FormField<T> {
    pub fn current(&self) -> &T {
        &self.current
    }

    pub fn original(&self) -> &T {
        self.original.as_ref().unwrap_or(&self.current)
    }
}

impl<T: Eq> FormField<T> {
    pub fn is_modified(&self) -> bool {
        self.original.as_ref().is_some_and(|original| self.current != *original)
    }

    pub fn form_value(&self) -> Option<&T> {
        self.original
            .as_ref()
            .is_none_or(|original| self.current != *original)
            .then_some(&self.current)
    }

    pub fn form_value_cloned(&self) -> Option<T>
    where
        T: Clone,
    {
        self.original
            .as_ref()
            .is_none_or(|original| self.current != *original)
            .then_some(self.current.clone())
    }

    pub fn form_value_deref<R>(&self) -> Option<&R>
    where
        T: Deref<Target = R>,
        R: ?Sized,
    {
        self.original
            .as_ref()
            .is_none_or(|original| self.current != *original)
            .then_some(&*self.current)
    }
}

impl<T: Default> Default for FormField<T> {
    fn default() -> Self {
        Self {
            current: T::default(),
            original: Some(T::default()),
        }
    }
}

impl<T> From<T> for FormField<T> {
    fn from(value: T) -> Self {
        Self {
            current: value,
            original: None,
        }
    }
}

#[derive(Deserialize)]
pub struct SelectField<T> {
    current: T,
    original: Option<T>,
}

impl<T> SelectField<T> {
    pub fn current(&self) -> &T {
        &self.current
    }

    pub fn original(&self) -> &T {
        self.original.as_ref().unwrap_or(&self.current)
    }
}

impl<T: Eq> SelectField<T> {
    pub fn is_modified(&self) -> bool {
        self.original.as_ref().is_some_and(|original| self.current != *original)
    }
}

impl<T: Eq + Clone> SelectField<T> {
    pub fn form_value_cloned(&self) -> Option<T> {
        self.original
            .as_ref()
            .is_none_or(|original| self.current != *original)
            .then(|| self.current.clone())
    }
}

impl<T> From<T> for SelectField<T> {
    fn from(value: T) -> Self {
        Self {
            current: value,
            original: None,
        }
    }
}

pub struct UploadedFile {
    pub field_name: String,
    pub file_name: String,
    pub token: ApiResult<UploadToken>,
}

pub struct MultipartForm<T> {
    pub form: T,
    pub files: Vec<UploadedFile>,
}

pub async fn parse_multipart<T: DeserializeOwned>(
    ctx: &Context,
    mut multipart: Multipart,
    is_file_field: impl Fn(&str) -> bool,
    verify_upload: impl Fn(&str) -> ApiResult<()>,
) -> ApiResult<MultipartForm<T>> {
    // Making a thumbnail means decoding the whole image,
    // so this limits how much memory a request can use at once.
    const MAX_PENDING_FILES: usize = 4;

    let mut text_size = 0;
    let mut fields = Vec::new();
    let mut files = Vec::new();
    let mut pending_files: VecDeque<PendingFile> = VecDeque::new();
    while let Some(field) = multipart.next_field().await? {
        let field_name = field.name().unwrap_or_default().to_owned();
        if !is_file_field(&field_name) {
            let value = read_text(field, &mut text_size).await?;
            fields.push((field_name, value));
            continue;
        }

        // Browsers send an empty part when no file is selected
        let file_name = field.file_name().unwrap_or_default().to_owned();
        if file_name.is_empty() {
            continue;
        }

        verify_upload(&field_name)?;
        if pending_files.len() == MAX_PENDING_FILES
            && let Some(file) = pending_files.pop_front()
        {
            files.push(file.finish().await);
        }
        let task = filesystem::save_uploaded_file(&ctx.config, field)
            .await
            .map(|token| tokio::spawn(create_thumbnail(ctx.clone(), token)));
        pending_files.push_back(PendingFile {
            field_name,
            file_name,
            task,
        });
    }
    for file in pending_files {
        files.push(file.finish().await);
    }

    // The regular fields are re-encoded so that they can be deserialized in the same way as any other form
    let encoded_fields = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish();
    serde_qs::Config::new()
        .use_form_encoding(true)
        .deserialize_str(&encoded_fields)
        .map_err(|err| ApiError::FromStr(err.into()))
        .map(|form| MultipartForm { form, files })
}

pub async fn download_url(ctx: &Context, url: &mut String, token: &mut Option<UploadToken>) -> ApiResult<()> {
    if url.trim().is_empty() {
        return Ok(());
    }

    *token = Some(download(ctx, url).await?);
    url.clear();
    Ok(())
}

pub async fn download(ctx: &Context, url: &str) -> ApiResult<UploadToken> {
    let url = Url::parse(url).map_err(|err| ApiError::FromStr(err.into()))?;
    let token = download::from_url(&ctx.to_api(), url).await?;
    create_thumbnail(ctx.clone(), token).await
}

struct PendingFile {
    field_name: String,
    file_name: String,
    task: ApiResult<JoinHandle<ApiResult<UploadToken>>>,
}

impl PendingFile {
    async fn finish(self) -> UploadedFile {
        let token = match self.task {
            Ok(task) => task.await.map_err(ApiError::from).flatten(),
            Err(err) => Err(err),
        };
        UploadedFile {
            field_name: self.field_name,
            file_name: self.file_name,
            token,
        }
    }
}

async fn create_thumbnail(ctx: Context, token: UploadToken) -> ApiResult<UploadToken> {
    let properties = Content::Token(token).get_or_compute_properties(ctx.to_api()).await?;
    tokio::task::spawn_blocking(move || {
        filesystem::save_upload_thumbnail(&ctx.config, &properties.token, properties.thumbnail)?;
        Ok(properties.token)
    })
    .await?
}

async fn read_text(mut field: Field<'_>, total_size: &mut usize) -> ApiResult<String> {
    // Text is read into memory, so it needs its own limit on routes that don't limit the size of the request
    const MB: usize = 1024 * 1024;
    const MAX_TOTAL_SIZE: usize = 8 * MB;

    let mut text = Vec::new();
    *total_size += field.name().map_or(0, str::len);
    while let Some(chunk) = field.chunk().await? {
        *total_size += chunk.len();
        if *total_size > MAX_TOTAL_SIZE {
            return Err(ApiError::ContentTooLarge);
        }
        text.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&text).into_owned())
}

fn some_default<T: Default>() -> Option<T> {
    Some(T::default())
}

fn split_into_names(joined_names: &str) -> Vec<SmallString> {
    string::split_names(joined_names).collect()
}

fn split_into_ids(joined_ids: &str) -> Result<Vec<i64>, ParseIntError> {
    string::split_unescaped_whitespace(joined_ids)
        .map(str::parse)
        .collect::<Result<_, _>>()
}

fn optional_date<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Date>, D::Error> {
    let value: Option<String> = Option::deserialize(deserializer)?;
    value
        .filter(|value| !value.is_empty())
        .map(|value| Date::deserialize(IntoDeserializer::into_deserializer(value)))
        .transpose()
}

fn checkbox_state<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    const OFF: [&str; 4] = ["false", "off", "0", ""];
    Option::deserialize(deserializer).map(|value: Option<Cow<str>>| {
        value.is_some_and(|value| !OFF.iter().any(|off| value.eq_ignore_ascii_case(off)))
    })
}
