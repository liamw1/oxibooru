use crate::app::AppState;
use crate::config::Config;
use crate::filesystem::Directory;
use crate::model::enums::MimeType;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use blake3::{Hash, Hasher};
use diesel::deserialize::FromSql;
use diesel::expression::AsExpression;
use diesel::pg::{Pg, PgValue};
use diesel::serialize::{Output, ToSql};
use diesel::sql_types::Bytea;
use diesel::{FromSqlRow, deserialize, serialize};
use hex::{FromHex, FromHexError};
use serde::{Serialize, Serializer};
use std::cell::Cell;
use std::fmt::{Display, Formatter};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use utoipa::ToSchema;

pub const THUMBNAIL_EXTENSION: &str = "jpg";

/// Stores a `post_id` and the cached `file_stem` of its content and generated thumbnail.
pub struct PostHash<'a> {
    state: &'a AppState,
    post_id: i64,
    file_stem: String,
    has_custom_thumbnail: Cell<Option<bool>>,
}

impl<'a> PostHash<'a> {
    /// Creates a new [`PostHash`]. A `custom_thumbnail_size` can be optionally given to speed
    /// up the generation of thumbnail URLs, as it allows for quickly determining if the custom
    /// or generated thumbnail should be used. If this value is not known `thumbnail_url` will
    /// fall back to checking the filesystem.
    pub fn new(state: &'a AppState, post_id: i64, checksum: Checksum, custom_thumbnail_size: Option<i64>) -> Self {
        Self {
            state,
            post_id,
            file_stem: file_stem(state, post_id, checksum.as_ref()),
            has_custom_thumbnail: Cell::new(custom_thumbnail_size.map(|size| size > 0)),
        }
    }

    pub fn post_id(&self) -> i64 {
        self.post_id
    }

    /// Returns URL to post content.
    pub fn content_url(&self, content_type: MimeType) -> String {
        const POSTS_DIRECTORY: Directory = Directory::Posts;
        let data_url = self.state.config.data_url.trim_end_matches('/');
        format!("{data_url}/{POSTS_DIRECTORY}/{}.{}", self.file_stem, content_type.extension())
    }

    /// Returns URL to post thumbnail. Will be a generated thumbnail by default or
    /// a custom thumbnail if it exists.
    pub fn thumbnail_url(&self) -> String {
        let (thumbnail_folder, file_stem) = if self.has_custom_thumbnail() {
            (Directory::CustomThumbnails, &custom_thumbnail_stem(self.state, self.post_id))
        } else {
            (Directory::GeneratedThumbnails, &self.file_stem)
        };
        let data_url = self.state.config.data_url.trim_end_matches('/');
        format!("{data_url}/{thumbnail_folder}/{file_stem}.{THUMBNAIL_EXTENSION}")
    }

    /// Returns path to post content on disk.
    pub fn content_path(&self, content_type: MimeType) -> PathBuf {
        let filename = format!("{}.{}", self.file_stem, content_type.extension());
        self.state.config.path(Directory::Posts).join(filename)
    }

    pub fn deleted_content_path(&self, content_type: MimeType) -> PathBuf {
        let filename = format!("{}.{}", self.file_stem, content_type.extension());
        self.state.config.path(Directory::DeletedPosts).join(filename)
    }

    /// Returns path to generated post thumbnail on disk.
    pub fn generated_thumbnail_path(&self) -> PathBuf {
        let filename = format!("{}.{THUMBNAIL_EXTENSION}", self.file_stem);
        self.state.config.path(Directory::GeneratedThumbnails).join(filename)
    }

    /// Returns path to custom post thumbnail on disk.
    pub fn custom_thumbnail_path(&self) -> PathBuf {
        let filename = format!("{}.{THUMBNAIL_EXTENSION}", custom_thumbnail_stem(self.state, self.post_id));
        self.state.config.path(Directory::CustomThumbnails).join(filename)
    }

    fn has_custom_thumbnail(&self) -> bool {
        self.has_custom_thumbnail.get().unwrap_or_else(|| {
            // If it is not known, check filesystem
            let custom_thumbnail_exists = self.custom_thumbnail_path().exists();
            self.has_custom_thumbnail.replace(Some(custom_thumbnail_exists));
            custom_thumbnail_exists
        })
    }
}

pub type Checksum = GenericChecksum<32>;
pub type Md5Checksum = GenericChecksum<16>;

/// Represents a fixed-size checksum of length `N`.
/// Can be deserialized from the database without allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, AsExpression, FromSqlRow, ToSchema)]
#[diesel(sql_type = Bytea)]
#[schema(value_type = String, description = "Hex-encoded checksum", pattern = "^[0-9a-fA-F]+$")]
pub struct GenericChecksum<const N: usize>([u8; N]);

impl<const N: usize> GenericChecksum<N> {
    /// Constructs a [`GenericChecksum`] using the first `N` values in a slice of `bytes`.
    /// If the length of the slice is less than `N`, the remaining checksum bytes will be set to 0.
    const fn from_bytes(bytes: &[u8]) -> Self {
        let mut checksum = [0; N];
        let mut index = 0;
        while index < bytes.len() && index < N {
            checksum[index] = bytes[index];
            index += 1;
        }
        Self(checksum)
    }

    #[cfg(test)]
    pub const fn from_bytes_test(bytes: &[u8]) -> Self {
        Self::from_bytes(bytes)
    }
}

impl<const N: usize> AsRef<[u8]> for GenericChecksum<N> {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

impl<const N: usize> From<[u8; N]> for GenericChecksum<N> {
    fn from(value: [u8; N]) -> Self {
        Self(value)
    }
}

impl From<Hash> for Checksum {
    fn from(value: Hash) -> Self {
        Self(value.into())
    }
}

impl<const N: usize> FromStr for GenericChecksum<N>
where
    [u8; N]: FromHex<Error = FromHexError>,
{
    type Err = FromHexError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        <[u8; N]>::from_hex(s).map(Self)
    }
}

impl<const N: usize> Display for GenericChecksum<N> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

impl<const N: usize> Serialize for GenericChecksum<N> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(self.0))
    }
}

impl<const N: usize> ToSql<Bytea, Pg> for GenericChecksum<N> {
    fn to_sql<'a>(&'a self, out: &mut Output<'a, '_, Pg>) -> serialize::Result {
        <[u8] as ToSql<Bytea, Pg>>::to_sql(self.as_ref(), out)
    }
}

impl<const N: usize> FromSql<Bytea, Pg> for GenericChecksum<N> {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        Ok(Self::from_bytes(value.as_bytes()))
    }
}

pub fn gravatar_url(config: &Config, lowercase_username: &str) -> String {
    let username_hash = blake3::hash(lowercase_username.as_bytes());
    let hex_encoded_hash = hex::encode(username_hash.as_bytes());
    format!("https://gravatar.com/avatar/{hex_encoded_hash}?d=retro&s={}", config.thumbnails.avatar_width)
}

/// Computes the BLAKE3 and MD5 checksums of the file at `path` in a single pass.
///
/// BLAKE3 is strongly preferred for duplicate detection. MD5 is vulnerable to collisions
/// and is only computed for convience for search on other sites.
pub fn compute_checksums(path: &Path) -> std::io::Result<(Checksum, Md5Checksum)> {
    const KB: usize = 1024;
    const MB: usize = 1024 * KB;
    const BUFFER_CAPACITY: usize = 4 * MB;

    let mut file = File::open(path)?;
    let mut md5_ctx = md5::Context::new();
    let mut blake3_hasher = blake3::Hasher::new();

    let mut buffer = vec![0; BUFFER_CAPACITY];
    loop {
        let n = file.read(buffer.as_mut_slice())?;
        if n == 0 {
            break;
        }

        blake3_hasher.update(&buffer[..n]);
        md5_ctx.consume(&buffer[..n]);
    }

    let checksum = GenericChecksum(blake3_hasher.finalize().into());
    let md5_checksum = GenericChecksum(md5_ctx.compute().0);
    Ok((checksum, md5_checksum))
}

/// Hashes the given bytes with Blake3 and encodes the hash with URL-safe base64.
pub fn compute_url_safe_hash(content: &[u8]) -> String {
    let hash = blake3::hash(content);
    URL_SAFE_NO_PAD.encode(hash.as_bytes())
}

fn custom_thumbnail_stem(state: &AppState, post_id: i64) -> String {
    file_stem(state, post_id, &[])
}

fn file_stem(state: &AppState, post_id: i64, extra_hash_input: &[u8]) -> String {
    let hash = Hasher::new_keyed(&state.content_key)
        .update(&post_id.to_le_bytes())
        .update(extra_hash_input)
        .finalize();
    let encoded_hash = URL_SAFE_NO_PAD.encode(hash.as_bytes());

    let outer_bucket = post_id / 1_000_000;
    let inner_bucket = (post_id / 10_000) % 100;
    format!("{outer_bucket:06}/{inner_bucket:02}/{post_id}_{encoded_hash}")
}
