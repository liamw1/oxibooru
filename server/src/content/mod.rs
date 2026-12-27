use crate::api::context::Context;
use crate::api::error::{ApiError, ApiResult};
use crate::content::cache::CachedProperties;
use crate::content::thumbnail::ThumbnailType;
use crate::content::upload::UploadToken;
use image::DynamicImage;
use mime::Mime;
use reqwest::header::{CONTENT_TYPE, HeaderMap, ToStrError};
use url::Url;

pub mod cache;
pub mod decode;
pub mod download;
mod flash;
pub mod hash;
mod jxl;
mod pdf;
pub mod signature;
pub mod thumbnail;
pub mod upload;

/// Contains either the name of a file uploaded to the temporary uploads
/// directory or a url pointing to a file on the web.
///
/// Methods on this object consume it and will save the content to the
/// temporary uploads directory (if not already present) before operating on it.
/// This is because some operations such as video decoding require a path to the
/// content on disk.
pub enum Content {
    Token(UploadToken),
    Url(Url),
}

impl Content {
    /// Constructs a new [`Content`] from either a `token` which represents a file in the
    /// temporary uploads directory or a URL to download the content from.
    ///
    /// If multiple ways of retrieving content are given, the method of retrieving the content will
    /// be the first argument that is not [`None`].
    pub fn new(token: Option<UploadToken>, url: Option<Url>) -> Option<Self> {
        match (token, url) {
            (Some(token), _) => Some(Self::Token(token)),
            (None, Some(url)) => Some(Self::Url(url)),
            (None, None) => None,
        }
    }

    /// Saves content to temporary uploads directory and returns the name of the file written.
    pub async fn save(self, ctx: &Context) -> ApiResult<UploadToken> {
        match self {
            Self::Token(token) => Ok(token),
            Self::Url(url) => download::from_url(ctx, url).await,
        }
    }

    /// Computes thumbnail for uploaded content.
    pub async fn thumbnail(self, ctx: Context, thumbnail_type: ThumbnailType) -> ApiResult<DynamicImage> {
        let token = self.save(&ctx).await?;
        if thumbnail_type == ThumbnailType::Post // Cached thumbnails are only post-thumbnail-sized
            && let Some(properties) = ctx.get_content_cache().get(&token)
        {
            return Ok(properties.thumbnail.clone());
        }

        let temp_path = token.path(&ctx.config);
        tokio::task::spawn_blocking(move || {
            decode::representative_image(&ctx.config, &temp_path, token.mime_type())
                .map(|image| thumbnail::create(&ctx.config, image, thumbnail_type))
        })
        .await?
    }

    /// Retrieves content properties from cache or computes and caches them if not present in cache.
    pub async fn get_or_compute_properties(self, ctx: Context) -> ApiResult<CachedProperties> {
        let token = self.save(&ctx).await?;
        tokio::task::spawn_blocking(move || cache::get_or_compute_properties(&ctx, token)).await?
    }

    /// Removes content properties from cache or computes them if not present in cache.
    pub async fn remove_or_compute_properties(self, ctx: Context) -> ApiResult<CachedProperties> {
        let token = self.save(&ctx).await?;
        tokio::task::spawn_blocking(move || cache::remove_or_compute_properties(&ctx, token)).await?
    }
}

pub fn parse_header(headers: &HeaderMap) -> Result<Option<Mime>, ToStrError> {
    headers
        .get(CONTENT_TYPE)
        .map(|header_value| header_value.to_str())
        .transpose()
        .map(|header| header.and_then(|value| value.parse().ok()))
}

fn map_read_result<T>(result: std::io::Result<T>) -> ApiResult<T> {
    result.map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            ApiError::InvalidUploadToken
        } else {
            ApiError::from(err)
        }
    })
}
