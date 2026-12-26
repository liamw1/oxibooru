use diesel::deserialize::FromSql;
use diesel::pg::{Pg, PgValue};
use diesel::serialize::{IsNull, Output, ToSql};
use diesel::sql_types::SmallInt;
use diesel::{AsExpression, FromSqlRow, deserialize, serialize};
use serde::{Deserialize, Serialize, Serializer};
use serde_repr::{Deserialize_repr, Serialize_repr};
use std::io::Write;
use std::ops::{BitAnd, BitOr, BitOrAssign};
use std::path::Path;
use std::str::FromStr;
use strum::{Display, EnumCount, EnumIter, EnumString, FromRepr, IntoEnumIterator, IntoStaticStr};
use thiserror::Error;
use utoipa::openapi::schema::{Schema, SchemaType};
use utoipa::openapi::{ObjectBuilder, RefOr, Type};
use utoipa::{PartialSchema, ToSchema};

/// In general, the order of these enums should not be changed.
/// They are encoded in the database as an integer, so changing
/// the underlying representation of an enum changes its meaning.
///
/// New enum variants should therefore always be appended at the end
/// or have their underlying values specified explicitly.

#[derive(Debug, Error, PartialEq, Eq)]
#[error("{0} is not a supported file extension")]
pub struct ParseExtensionError(String);

#[derive(
    Debug,
    Default,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Display,
    FromRepr,
    AsExpression,
    FromSqlRow,
    Serialize,
    Deserialize,
    ToSchema,
)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
#[diesel(sql_type = SmallInt)]
#[repr(i16)]
pub enum AvatarStyle {
    #[default]
    Gravatar,
    Manual,
}

impl ToSql<SmallInt, Pg> for AvatarStyle {
    fn to_sql(&self, out: &mut Output<Pg>) -> serialize::Result {
        out.write_all(&(*self as i16).to_be_bytes())?;
        Ok(IsNull::No)
    }
}

impl FromSql<SmallInt, Pg> for AvatarStyle {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        let database_value = i16::from_sql(value)?;
        Self::from_repr(database_value).ok_or("Failed to deserialize avatar style".into())
    }
}

#[derive(
    Debug,
    Display,
    Clone,
    Copy,
    PartialEq,
    Eq,
    EnumString,
    FromRepr,
    AsExpression,
    FromSqlRow,
    Serialize,
    Deserialize,
    ToSchema,
)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
#[diesel(sql_type = SmallInt)]
#[repr(i16)]
pub enum PostType {
    Image,
    Animation,
    Video,
    Flash,
    Document,
}

impl PostType {
    /// Videos, flash, and documents are excluded so that notes don't cover their controls.
    pub fn supports_notes(self) -> bool {
        match self {
            Self::Image | Self::Animation => true,
            Self::Video | Self::Flash | Self::Document => false,
        }
    }
}

impl ToSql<SmallInt, Pg> for PostType {
    fn to_sql(&self, out: &mut Output<Pg>) -> serialize::Result {
        out.write_all(&(*self as i16).to_be_bytes())?;
        Ok(IsNull::No)
    }
}

impl FromSql<SmallInt, Pg> for PostType {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        let database_value = i16::from_sql(value)?;
        Self::from_repr(database_value).ok_or("Failed to deserialize post type".into())
    }
}

#[derive(
    Debug, Display, Copy, Clone, PartialEq, Eq, FromRepr, AsExpression, FromSqlRow, Serialize, Deserialize, ToSchema,
)]
#[diesel(sql_type = SmallInt)]
#[repr(i16)]
pub enum MimeType {
    #[serde(rename = "image/bmp")]
    #[strum(serialize = "image/bmp")]
    Bmp,
    #[serde(rename = "image/gif")]
    #[strum(serialize = "image/gif")]
    Gif,
    #[serde(rename = "image/jpeg")]
    #[strum(serialize = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/png")]
    #[strum(serialize = "image/png")]
    Png,
    #[serde(rename = "image/webp")]
    #[strum(serialize = "image/webp")]
    Webp,
    #[serde(rename = "video/mp4")]
    #[strum(serialize = "video/mp4")]
    Mp4,
    #[serde(rename = "video/quicktime")]
    #[strum(serialize = "video/quicktime")]
    Mov,
    #[serde(rename = "video/webm")]
    #[strum(serialize = "video/webm")]
    Webm,
    #[serde(rename = "application/x-shockwave-flash")]
    #[strum(serialize = "application/x-shockwave-flash")]
    Swf,
    #[serde(rename = "image/avif")]
    #[strum(serialize = "image/avif")]
    Avif,
    #[serde(rename = "application/pdf")]
    #[strum(serialize = "application/pdf")]
    Pdf,
    #[serde(rename = "image/jxl")]
    #[strum(serialize = "image/jxl")]
    Jxl,
}

impl MimeType {
    /// Attempts to construct a [`MimeType`] from `extension`.
    /// Returns [`ParseExtensionError`] if `extension` is not supported.
    pub fn from_extension(extension: &str) -> Result<Self, ParseExtensionError> {
        match extension.to_ascii_lowercase().as_str() {
            "avif" => Ok(Self::Avif),
            "bmp" | "dib" => Ok(Self::Bmp),
            "gif" => Ok(Self::Gif),
            "jpg" | "jpeg" | "jpe" | "jif" | "jfif" | "jfi" => Ok(Self::Jpeg),
            "jxl" => Ok(Self::Jxl),
            "png" => Ok(Self::Png),
            "mp4" | "m4v" => Ok(Self::Mp4),
            "mov" | "movie" | "qt" => Ok(Self::Mov),
            "webm" => Ok(Self::Webm),
            "webp" => Ok(Self::Webp),
            "swf" => Ok(Self::Swf),
            "pdf" => Ok(Self::Pdf),
            _ => Err(ParseExtensionError(extension.into())),
        }
    }

    /// Attempts to extract [`MimeType`] from `path` extension.
    /// Returns [`None`] if `path` has no extension or has one that's not supported.
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_string_lossy();
        Self::from_extension(&extension).ok()
    }

    /// Returns corresponding extension for [`MimeType`].
    pub fn extension(self) -> &'static str {
        match self {
            Self::Avif => "avif",
            Self::Bmp => "bmp",
            Self::Gif => "gif",
            Self::Jpeg => "jpg",
            Self::Jxl => "jxl",
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Mp4 => "mp4",
            Self::Mov => "mov",
            Self::Webm => "webm",
            Self::Swf => "swf",
            Self::Pdf => "pdf",
        }
    }
}

impl FromStr for MimeType {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let content_type = s.split(';').next().unwrap_or(s).trim().to_ascii_lowercase();
        match content_type.as_str() {
            "application/x-shockwave-flash" | "application/vnd.adobe.flash.movie" => Ok(MimeType::Swf),
            "application/pdf" => Ok(MimeType::Pdf),
            "image/avif" => Ok(MimeType::Avif),
            "image/bmp" => Ok(MimeType::Bmp),
            "image/gif" => Ok(MimeType::Gif),
            "image/jpeg" => Ok(MimeType::Jpeg),
            "image/jxl" => Ok(MimeType::Jxl),
            "image/png" => Ok(MimeType::Png),
            "image/webp" => Ok(MimeType::Webp),
            "video/mp4" | "video/x-m4v" => Ok(MimeType::Mp4),
            "video/quicktime" => Ok(MimeType::Mov),
            "video/webm" => Ok(MimeType::Webm),
            _ => Err(format!("MIME type {content_type} is not supported")),
        }
    }
}

impl ToSql<SmallInt, Pg> for MimeType {
    fn to_sql(&self, out: &mut Output<Pg>) -> serialize::Result {
        out.write_all(&(*self as i16).to_be_bytes())?;
        Ok(IsNull::No)
    }
}

impl FromSql<SmallInt, Pg> for MimeType {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        let database_value = i16::from_sql(value)?;
        Self::from_repr(database_value).ok_or("Failed to deserialize mime type".into())
    }
}

#[derive(
    Debug,
    Display,
    Copy,
    Clone,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    EnumIter,
    EnumString,
    FromRepr,
    IntoStaticStr,
    AsExpression,
    FromSqlRow,
    Serialize,
    Deserialize,
    ToSchema,
)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
#[diesel(sql_type = SmallInt)]
#[repr(i16)]
pub enum PostSafety {
    #[default]
    Safe,
    Sketchy,
    Unsafe,
}

impl From<PostSafety> for u64 {
    fn from(value: PostSafety) -> Self {
        value as u64
    }
}

impl ToSql<SmallInt, Pg> for PostSafety {
    fn to_sql(&self, out: &mut Output<Pg>) -> serialize::Result {
        out.write_all(&(*self as i16).to_be_bytes())?;
        Ok(IsNull::No)
    }
}

impl FromSql<SmallInt, Pg> for PostSafety {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        let database_value = i16::from_sql(value)?;
        Self::from_repr(database_value).ok_or("Failed to deserialize post safety".into())
    }
}

#[derive(
    Clone, Copy, Display, PartialEq, Eq, EnumCount, EnumIter, EnumString, FromRepr, IntoStaticStr, Deserialize, ToSchema,
)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
pub enum PostFlag {
    Loop,
    Sound,
}

impl From<PostFlag> for u16 {
    fn from(value: PostFlag) -> Self {
        1 << value as u16
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, AsExpression, FromSqlRow, ToSchema)]
#[diesel(sql_type = SmallInt)]
#[schema(value_type = Vec<PostFlag>)]
pub struct PostFlags(u16); // Bit mask of possible flags

impl PostFlags {
    /// Constructs a new [`PostFlags`] with no flags set.
    pub const fn none() -> Self {
        Self(0)
    }

    /// Constructs a new [`PostFlags`] with a single `flag` set.
    pub const fn one(flag: PostFlag) -> Self {
        Self(1 << flag as u16)
    }

    /// Constructs a new [`PostFlags`] with a set of `flags` set.
    pub fn from_slice(flags: &[PostFlag]) -> Self {
        flags.iter().fold(Self::none(), |flags, &flag| flags | flag)
    }

    pub fn contains(self, flag: PostFlag) -> bool {
        (self & flag).0 != 0
    }

    pub fn to_vec(self) -> Vec<PostFlag> {
        PostFlag::iter().filter(|&flag| self.contains(flag)).collect()
    }
}

impl From<PostFlags> for u16 {
    fn from(value: PostFlags) -> Self {
        value.0
    }
}

impl BitOr for PostFlags {
    type Output = Self;
    fn bitor(self, rhs: PostFlags) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOr<PostFlag> for PostFlags {
    type Output = Self;
    fn bitor(self, rhs: PostFlag) -> Self::Output {
        Self(self.0 | u16::from(rhs))
    }
}

impl BitOrAssign for PostFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitOrAssign<PostFlag> for PostFlags {
    fn bitor_assign(&mut self, rhs: PostFlag) {
        self.0 |= u16::from(rhs);
    }
}

impl BitAnd<PostFlag> for PostFlags {
    type Output = Self;
    fn bitand(self, rhs: PostFlag) -> Self::Output {
        Self(self.0 & u16::from(rhs))
    }
}

impl ToSql<SmallInt, Pg> for PostFlags {
    fn to_sql(&self, out: &mut Output<Pg>) -> serialize::Result {
        out.write_all(&(self.0.cast_signed()).to_be_bytes())?;
        Ok(IsNull::No)
    }
}

impl FromSql<SmallInt, Pg> for PostFlags {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        i16::from_sql(value).map(i16::cast_unsigned).map(Self)
    }
}

impl Serialize for PostFlags {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        const _: () = assert!(PostFlag::COUNT <= 16);

        let flags: Vec<&str> = PostFlag::iter()
            .filter(|&flag| *self & flag != Self::none()) // Check if flag is set
            .map(Into::into)
            .collect();
        flags.serialize(serializer)
    }
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Display,
    EnumIter,
    EnumString,
    FromRepr,
    IntoStaticStr,
    AsExpression,
    FromSqlRow,
    Serialize,
    Deserialize,
    ToSchema,
)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
#[diesel(sql_type = SmallInt)]
#[repr(i16)]
pub enum UserRank {
    Anonymous,
    Restricted,
    Regular,
    Power,
    Moderator,
    Administrator,
}

impl UserRank {
    pub fn title(self) -> &'static str {
        match self {
            Self::Restricted => "restricted user",
            Self::Regular => "regular user",
            Self::Power => "power user",
            rank @ (Self::Anonymous | Self::Moderator | Self::Administrator) => rank.into(),
        }
    }
}

impl ToSql<SmallInt, Pg> for UserRank {
    fn to_sql(&self, out: &mut Output<Pg>) -> serialize::Result {
        out.write_all(&(*self as i16).to_be_bytes())?;
        Ok(IsNull::No)
    }
}

impl FromSql<SmallInt, Pg> for UserRank {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        let database_value = i16::from_sql(value)?;
        Self::from_repr(database_value).ok_or("Failed to deserialize user privilege".into())
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize_repr, Deserialize_repr)]
#[repr(i16)]
pub enum Rating {
    Dislike = -1,
    #[default]
    None = 0,
    Like = 1,
}

impl From<Score> for Rating {
    fn from(value: Score) -> Self {
        match value {
            Score::Dislike => Self::Dislike,
            Score::Like => Self::Like,
        }
    }
}

impl ToSchema for Rating {
    fn name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("Rating")
    }
}

impl PartialSchema for Rating {
    fn schema() -> RefOr<Schema> {
        ObjectBuilder::new()
            .schema_type(SchemaType::new(Type::Integer))
            .description(Some("Rating value: -1 (dislike), 0 (none), or 1 (like)"))
            .minimum(Some(-1))
            .maximum(Some(1))
            .examples([-1, 0, 1])
            .into()
    }
}

#[derive(Debug, Clone, Copy, FromRepr, AsExpression, FromSqlRow)]
#[diesel(sql_type = SmallInt)]
#[repr(i16)]
pub enum Score {
    Dislike = -1,
    Like = 1,
}

impl TryFrom<Rating> for Score {
    type Error = &'static str;
    fn try_from(value: Rating) -> Result<Self, Self::Error> {
        match value {
            Rating::None => Err("Cannot convert `None` to Score"),
            Rating::Dislike => Ok(Self::Dislike),
            Rating::Like => Ok(Self::Like),
        }
    }
}

impl ToSql<SmallInt, Pg> for Score {
    fn to_sql(&self, out: &mut Output<Pg>) -> serialize::Result {
        out.write_all(&(*self as i16).to_be_bytes())?;
        Ok(IsNull::No)
    }
}

impl FromSql<SmallInt, Pg> for Score {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        let database_value = i16::from_sql(value)?;
        Self::from_repr(database_value).ok_or("Failed to deserialize score".into())
    }
}

#[derive(Debug, Display, Clone, Copy, EnumString, FromRepr, AsExpression, FromSqlRow, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[diesel(sql_type = SmallInt)]
#[repr(i16)]
pub enum ResourceOperation {
    Created,
    Modified,
    Merged,
    Deleted,
}

impl ToSql<SmallInt, Pg> for ResourceOperation {
    fn to_sql(&self, out: &mut Output<Pg>) -> serialize::Result {
        out.write_all(&(*self as i16).to_be_bytes())?;
        Ok(IsNull::No)
    }
}

impl FromSql<SmallInt, Pg> for ResourceOperation {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        let database_value = i16::from_sql(value)?;
        Self::from_repr(database_value).ok_or("Failed to deserialize resource operation".into())
    }
}

#[derive(Debug, Display, Clone, Copy, EnumString, FromRepr, AsExpression, FromSqlRow, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
#[diesel(sql_type = SmallInt)]
#[repr(i16)]
pub enum ResourceType {
    Comment,
    Pool,
    PoolCategory,
    Post,
    Tag,
    TagCategory,
    TagImplication,
    TagSuggestion,
    User,
    UserToken,
}

impl ToSql<SmallInt, Pg> for ResourceType {
    fn to_sql(&self, out: &mut Output<Pg>) -> serialize::Result {
        out.write_all(&(*self as i16).to_be_bytes())?;
        Ok(IsNull::No)
    }
}

impl FromSql<SmallInt, Pg> for ResourceType {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        let database_value = i16::from_sql(value)?;
        Self::from_repr(database_value).ok_or("Failed to deserialize resource type".into())
    }
}

#[derive(Debug, Display)]
#[strum(serialize_all = "snake_case")]
pub enum ResourceProperty {
    PoolName,
    PoolPost,
    PoolCategoryName,
    PostContent,
    PostFeature,
    PostRelation,
    TagName,
    TagCategoryName,
    UserName,
    UserEmail,
    UserTokenName,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, FromRepr, AsExpression, FromSqlRow)]
#[diesel(sql_type = SmallInt)]
#[repr(i16)]
pub enum SessionKind {
    Transient,
    Persistent,
    Api,
}

impl ToSql<SmallInt, Pg> for SessionKind {
    fn to_sql(&self, out: &mut Output<Pg>) -> serialize::Result {
        out.write_all(&(*self as i16).to_be_bytes())?;
        Ok(IsNull::No)
    }
}

impl FromSql<SmallInt, Pg> for SessionKind {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        let database_value = i16::from_sql(value)?;
        Self::from_repr(database_value).ok_or("Failed to deserialize session kind".into())
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn safety_ordering() {
        assert!(PostSafety::Safe < PostSafety::Sketchy);
        assert!(PostSafety::Sketchy < PostSafety::Unsafe);
        assert_eq!(PostSafety::Safe, PostSafety::Safe);
        assert_ne!(PostSafety::Safe, PostSafety::Unsafe);
    }

    #[test]
    fn rank_ordering() {
        assert!(UserRank::Restricted < UserRank::Regular);
        assert!(UserRank::Administrator > UserRank::Moderator);
        assert_eq!(UserRank::Regular, UserRank::Regular);
        assert_ne!(UserRank::Regular, UserRank::Moderator);
    }
}
