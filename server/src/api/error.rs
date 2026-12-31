use crate::auth::header::AuthenticationError;
use crate::config::RegexType;
use crate::error::{ErrorKind, ErrorName};
use crate::model::enums::{ResourceProperty, ResourceType};
use crate::string::SmallString;
use axum::Json;
use axum::extract::multipart::MultipartError;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use diesel::QueryResult;
use hayro::hayro_syntax::LoadPdfError;
use image::error::{ImageError, LimitError, LimitErrorKind};
use serde::Serialize;
use std::borrow::Cow;
use std::fmt::{Display, Formatter};
use std::sync::Arc;
use thiserror::Error;
use tower_http::timeout::TimeoutError;
use utoipa::ToSchema;

pub type ApiResult<T> = Result<T, ApiError>;

/// Giant error enum of doom
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub enum ApiError {
    #[error("{0} already exists")]
    AlreadyExists(ResourceProperty),
    #[error("Content exceeds maximum allowed size")]
    ContentTooLarge,
    #[error("Cyclic dependency detected in {0}s")]
    CyclicDependency(ResourceType),
    #[error("Cannot delete default {0}")]
    DeleteDefault(ResourceType),
    #[error("PDF has no pages")]
    EmptyPdf,
    #[error("SWF has no decodable images")]
    EmptySwf,
    #[error("Video file has no frames")]
    EmptyVideo,
    #[error("'{0}' does not match on {1} regex")]
    ExpressionFailsRegex(SmallString, RegexType),
    ExtensionRejection(#[from] axum::extract::rejection::ExtensionRejection),
    FailedAuthentication(#[from] AuthenticationError),
    FailedConnection(#[from] diesel::r2d2::PoolError),
    FailedEmailTransport(#[from] lettre::transport::smtp::Error),
    FailedQuery(#[from] diesel::result::Error),
    FfmpegError(Box<dyn std::error::Error + Send + Sync + 'static>),
    FormRejection(#[from] serde_qs::axum::QsQueryRejection),
    #[error("Image buffer of length {2} does not match dimensions {0}x{1}")]
    FrameBufferMismatch(u32, u32, usize),
    FromStr(#[from] Box<dyn std::error::Error + Send + Sync>),
    HeaderDeserialization(#[from] axum::http::header::ToStrError),
    #[error("{0} hidden")]
    Hidden(ResourceType),
    #[error("Cannot change the posts of a pool that has posts hidden from you")]
    HiddenPoolPosts,
    #[error("Insufficient privileges")]
    InsufficientPrivileges,
    InvalidEmailAddress(#[from] lettre::address::AddressError),
    InvalidEmail(#[from] lettre::error::Error),
    #[error("Expiration time must be in the future")]
    InvalidExpirationTime,
    InvalidHeader(#[from] reqwest::header::InvalidHeaderValue),
    InvalidMime(#[from] mime::FromStrError),
    #[error("Notes must have at least 3 points, with coordinates between 0 and 1")]
    InvalidNotePolygon,
    #[error("Invalid sort token")]
    InvalidSort,
    #[error("Token name must be between 1 and 64 characters")]
    InvalidTokenName,
    InvalidTime(#[from] crate::search::TimeParsingError),
    #[error("Upload token is invalid")]
    InvalidUploadToken,
    #[error("Cannot create an anonymous user")]
    InvalidUserRank,
    Image(#[from] image::ImageError),
    JsonRejection(#[from] axum::extract::rejection::JsonRejection),
    JsonSerialization(#[from] serde_json::Error),
    JxlDecoding(#[from] jxl::error::Error),
    #[error("Missing {0} content")]
    MissingContent(ResourceType),
    #[error("Failed to infer content type")]
    MissingContentType,
    #[error("Missing form data")]
    MissingFormData,
    #[error("Missing metadata form")]
    MissingMetadata,
    #[error("Missing smtp info")]
    MissingSmtpInfo,
    Multipart(MultipartError),
    MultipartRejection(#[from] axum::extract::multipart::MultipartRejection),
    #[error("User has no email")]
    NoEmail,
    #[error("{0} needs at least one name")]
    NoNamesGiven(ResourceType),
    NotAnInteger(#[from] std::num::ParseIntError),
    #[error("{0} not found")]
    NotFound(ResourceType),
    #[error("This action requires you to be logged in")]
    NotLoggedIn,
    Password(#[from] argon2::password_hash::Error),
    PathRejection(#[from] axum::extract::rejection::PathRejection),
    PdfLoadError(#[from] PdfLoadError),
    QueryRejection(#[from] axum::extract::rejection::QueryRejection),
    Request(#[from] reqwest::Error),
    #[error("Request timed out")]
    RequestTimeout,
    #[error("Someone else modified this in the meantime. Please try again.")]
    ResourceModified,
    #[error("Cannot merge {0} with itself")]
    SelfMerge(ResourceType),
    #[error("Upload stalled for too long. Please try again.")]
    StalledUpload,
    StdIo(#[from] std::io::Error),
    SwfDecoding(#[from] swf::error::Error),
    TaskJoin(#[from] tokio::task::JoinError),
    #[error("Password reset token is invalid")]
    UnauthorizedPasswordReset,
    #[error("Content type `{0}` not supported")]
    UnsupportedContentType(Cow<'static, str>),
    UnsupportedExtension(#[from] crate::model::enums::ParseExtensionError),
    UrlValidation(#[from] crate::content::download::UrlValidationError),
}

impl ApiError {
    pub fn status_code(&self) -> StatusCode {
        use serde_json::error::Category;

        match self {
            Self::ExtensionRejection(err) => err.status(),
            Self::JsonRejection(err) => err.status(),
            Self::Multipart(err) => err.status(),
            Self::MultipartRejection(err) => err.status(),
            Self::PathRejection(err) => err.status(),
            Self::Request(err) => err.status().unwrap_or(StatusCode::BAD_REQUEST),
            Self::QueryRejection(err) => err.status(),
            Self::FormRejection(_)
            | Self::HeaderDeserialization(_)
            | Self::InvalidMime(_)
            | Self::MissingContent(_)
            | Self::MissingContentType
            | Self::MissingFormData
            | Self::MissingMetadata => StatusCode::BAD_REQUEST,
            Self::NotLoggedIn | Self::Password(_) | Self::UnauthorizedPasswordReset => StatusCode::UNAUTHORIZED,
            Self::Hidden(_) | Self::HiddenPoolPosts | Self::InsufficientPrivileges => StatusCode::FORBIDDEN,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::AlreadyExists(_) | Self::ResourceModified => StatusCode::CONFLICT,
            Self::StalledUpload => StatusCode::REQUEST_TIMEOUT,
            Self::ContentTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::UnsupportedContentType(_) | Self::UnsupportedExtension(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::CyclicDependency(_)
            | Self::DeleteDefault(_)
            | Self::EmptyPdf
            | Self::EmptySwf
            | Self::EmptyVideo
            | Self::ExpressionFailsRegex(..)
            | Self::FfmpegError(_)
            | Self::FrameBufferMismatch(..)
            | Self::FromStr(_)
            | Self::Image(_)
            | Self::InvalidEmail(_)
            | Self::InvalidEmailAddress(_)
            | Self::InvalidSort
            | Self::InvalidExpirationTime
            | Self::InvalidNotePolygon
            | Self::InvalidTokenName
            | Self::InvalidTime(_)
            | Self::InvalidUploadToken
            | Self::InvalidUserRank
            | Self::JxlDecoding(_)
            | Self::NoEmail
            | Self::NoNamesGiven(_)
            | Self::NotAnInteger(_)
            | Self::PdfLoadError(_)
            | Self::SelfMerge(_)
            | Self::SwfDecoding(_)
            | Self::UrlValidation(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::FailedEmailTransport(_)
            | Self::FailedQuery(_)
            | Self::InvalidHeader(_)
            | Self::MissingSmtpInfo
            | Self::StdIo(_)
            | Self::TaskJoin(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Self::FailedConnection(_) | Self::RequestTimeout => StatusCode::SERVICE_UNAVAILABLE,
            Self::FailedAuthentication(err) => match err {
                AuthenticationError::FailedConnection(_) => StatusCode::SERVICE_UNAVAILABLE,
                AuthenticationError::FailedQuery(_) => StatusCode::INTERNAL_SERVER_ERROR,
                _ => StatusCode::UNAUTHORIZED,
            },
            Self::JsonSerialization(err) => match err.classify() {
                Category::Io | Category::Eof => StatusCode::INTERNAL_SERVER_ERROR,
                Category::Syntax | Category::Data => StatusCode::BAD_REQUEST,
            },
        }
    }

    fn category(&self) -> &'static str {
        match self {
            Self::AlreadyExists(_) => "Already Exists",
            Self::ContentTooLarge => "Content Too Large",
            Self::CyclicDependency(_) => "Cyclic Dependency",
            Self::DeleteDefault(_) => "Delete Default",
            Self::EmptyPdf => "Empty PDF",
            Self::EmptySwf => "Empty SWF",
            Self::EmptyVideo => "Empty Video",
            Self::ExpressionFailsRegex(..) => "Expression Fails Regex",
            Self::ExtensionRejection(_) => "Extension Rejection",
            Self::FailedAuthentication(_) => "Failed Authentication",
            Self::FailedConnection(_) => "Failed Connection",
            Self::FailedEmailTransport(_) => "Failed Email Transport",
            Self::FailedQuery(_) => "Failed Query",
            Self::FfmpegError(_) => "FFmpeg Error",
            Self::FormRejection(_) => "Form Rejection",
            Self::FrameBufferMismatch(..) => "Frame Buffer Mismatch",
            Self::FromStr(_) => "FromStr Error",
            Self::HeaderDeserialization(_) => "Header Deserialization",
            Self::Hidden(_) => "Resource Hidden",
            Self::HiddenPoolPosts => "Hidden Pool Posts",
            Self::InsufficientPrivileges => "Insufficient Privileges",
            Self::InvalidEmailAddress(_) => "Invalid Email Address",
            Self::InvalidEmail(_) => "Invalid Email",
            Self::InvalidHeader(_) => "Invalid Header",
            Self::InvalidMime(_) => "Invalid MIME",
            Self::InvalidNotePolygon => "Invalid Note Polygon",
            Self::InvalidSort => "Invalid Sort",
            Self::InvalidExpirationTime => "Invalid Expiration Time",
            Self::InvalidTokenName => "Invalid Token Name",
            Self::InvalidTime(_) => "Invalid Time",
            Self::InvalidUploadToken => "Invalid Upload Token",
            Self::InvalidUserRank => "Invalid User Rank",
            Self::Image(_) => "Image Error",
            Self::JsonRejection(_) => "JSON Rejection",
            Self::JsonSerialization(_) => "JSON Serialization Error",
            Self::JxlDecoding(_) => "JPEG XL Decoding Error",
            Self::MissingContent(_) => "Missing Content",
            Self::MissingContentType => "Missing Content Type",
            Self::MissingFormData => "Missing Form Data",
            Self::MissingMetadata => "Missing Metadata",
            Self::MissingSmtpInfo => "Missing SMTP Info",
            Self::Multipart(_) => "Multipart/Form-Data Error",
            Self::MultipartRejection(_) => "Multipart Rejection",
            Self::NoEmail => "No Email",
            Self::NoNamesGiven(_) => "No Names Given",
            Self::NotAnInteger(_) => "Parse Int Error",
            Self::NotFound(_) => "Resource Not Found",
            Self::NotLoggedIn => "Not Logged In",
            Self::Password(_) => "Password Error",
            Self::PathRejection(_) => "Path Rejection",
            Self::PdfLoadError(_) => "PDF Load Error",
            Self::QueryRejection(_) => "Query Rejection",
            Self::Request(_) => "Request Error",
            Self::RequestTimeout => "Request Timeout",
            Self::ResourceModified => "Resource Modified",
            Self::SelfMerge(_) => "Self Merge",
            Self::StalledUpload => "Stalled Upload",
            Self::StdIo(_) => "IO Error",
            Self::SwfDecoding(_) => "SWF Decoding Error",
            Self::TaskJoin(_) => "Task Join Error",
            Self::UnauthorizedPasswordReset => "Unauthorized Password Reset",
            Self::UnsupportedContentType(_) => "Unsupported Content Type",
            Self::UnsupportedExtension(_) => "Unsupported extension",
            Self::UrlValidation(_) => "URL Validation Error",
        }
    }

    fn response(&self) -> ErrorResponse {
        ErrorResponse {
            name: self.kind(),
            title: self.category(),
            description: self.to_string(),
        }
    }
}

impl From<LimitErrorKind> for ApiError {
    fn from(value: LimitErrorKind) -> Self {
        Self::Image(ImageError::Limits(LimitError::from(value)))
    }
}

impl From<LoadPdfError> for ApiError {
    fn from(value: LoadPdfError) -> Self {
        Self::PdfLoadError(PdfLoadError(value))
    }
}

impl From<MultipartError> for ApiError {
    fn from(value: MultipartError) -> Self {
        // Body timeouts are reported as a failure to read the form, so the cause has to be searched for
        let error: &(dyn std::error::Error + 'static) = &value;
        let is_timeout =
            std::iter::successors(Some(error), |err| err.source()).any(<dyn std::error::Error>::is::<TimeoutError>);
        if is_timeout {
            Self::StalledUpload
        } else {
            Self::Multipart(value)
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (self.status_code(), Json(self.response())).into_response();
        response.extensions_mut().insert(Arc::new(self));
        response
    }
}

/// Wrapper over [`LoadPdfError`] because it doesn't impl Error or Display
#[derive(Debug, Copy, Clone, PartialEq, Eq, Error)]
pub struct PdfLoadError(pub LoadPdfError);

impl Display for PdfLoadError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            LoadPdfError::Decryption(e) => write!(f, "PDF decryption error: {e:?}"),
            LoadPdfError::Invalid => f.write_str("Invalid PDF file"),
        }
    }
}

pub fn map_unique_violation<T>(result: QueryResult<T>, property: ResourceProperty) -> ApiResult<T> {
    use diesel::result::DatabaseErrorKind;
    use diesel::result::Error as DeiselError;

    match result {
        Ok(value) => Ok(value),
        Err(DeiselError::DatabaseError(DatabaseErrorKind::UniqueViolation, _)) => {
            Err(ApiError::AlreadyExists(property))
        }
        Err(err) => Err(err.into()),
    }
}

pub fn map_foreign_key_violation<T>(result: QueryResult<T>, resource: ResourceType) -> ApiResult<T> {
    use diesel::result::DatabaseErrorKind;
    use diesel::result::Error as DeiselError;

    match result {
        Ok(value) => Ok(value),
        Err(DeiselError::DatabaseError(DatabaseErrorKind::ForeignKeyViolation, _)) => Err(ApiError::NotFound(resource)),
        Err(err) => Err(err.into()),
    }
}

pub fn map_unique_or_foreign_key_violation<T>(
    result: QueryResult<T>,
    unique_property: ResourceProperty,
    foreign_resource: ResourceType,
) -> ApiResult<T> {
    use diesel::result::DatabaseErrorKind;
    use diesel::result::Error as DeiselError;

    match result {
        Ok(value) => Ok(value),
        Err(DeiselError::DatabaseError(DatabaseErrorKind::UniqueViolation, _)) => {
            Err(ApiError::AlreadyExists(unique_property))
        }
        Err(DeiselError::DatabaseError(DatabaseErrorKind::ForeignKeyViolation, _)) => {
            Err(ApiError::NotFound(foreign_resource))
        }
        Err(err) => Err(err.into()),
    }
}

/// Response body for errors.
#[derive(Serialize, ToSchema)]
struct ErrorResponse {
    name: ErrorName,
    title: &'static str,
    description: String,
}
