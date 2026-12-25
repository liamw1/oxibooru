use crate::content::upload::UploadToken;
use crate::model::enums::{MimeType, PostSafety};
use crate::web::form;
use crate::web::handler::upload::PAUSE_ON_ERROR_DEFAULT;
use serde::{Deserialize, Deserializer};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Bound;
use std::str::FromStr;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Add,
    Upload,
    Continue,
    Cancel,
    Remove(usize),
    MoveUp(usize),
    MoveDown(usize),
}

impl FromStr for Operation {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "add" => Some(Self::Add),
            "upload" => Some(Self::Upload),
            "continue" => Some(Self::Continue),
            "cancel" => Some(Self::Cancel),
            _ => {
                if let Some(index) = s.strip_prefix("remove-") {
                    index.parse().map(Self::Remove).ok()
                } else if let Some(index) = s.strip_prefix("move-up-") {
                    index.parse().map(Self::MoveUp).ok()
                } else if let Some(index) = s.strip_prefix("move-down-") {
                    index.parse().map(Self::MoveDown).ok()
                } else {
                    None
                }
            }
        }
        .ok_or("Failed to parse upload operation")
    }
}

impl<'de> Deserialize<'de> for Operation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = <Cow<str>>::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[derive(PartialEq, Eq)]
pub enum Preview {
    Image,
    Video,
    None,
}

impl From<MimeType> for Preview {
    fn from(mime_type: MimeType) -> Self {
        match mime_type {
            MimeType::Avif
            | MimeType::Bmp
            | MimeType::Gif
            | MimeType::Jpeg
            | MimeType::Jxl
            | MimeType::Png
            | MimeType::Webp => Self::Image,
            MimeType::Mov | MimeType::Mp4 | MimeType::Webm => Self::Video,
            // TODO: Add preview support for PDF and SWF
            MimeType::Pdf | MimeType::Swf => Self::None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct SimilarPost {
    pub post_id: i64,
    pub thumbnail_url: String,
    pub distance: f64,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    pub copy_tags: bool,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    pub add_relation: bool,
}

impl SimilarPost {
    pub fn match_percent(&self) -> String {
        format!("{:.0}", 100.0 * (1.0 - self.distance))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Uploadable {
    pub name: String,
    pub token: UploadToken,
    pub source: Option<String>,
    #[serde(default)]
    pub safety: PostSafety,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    pub anonymous: bool,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    pub has_similar: bool,
    #[serde(default)]
    pub similar_posts: Vec<SimilarPost>,
    // Also marks the upload as attempted, so that it isn't retried until uploading is restarted
    pub message: Option<String>,
}

impl Uploadable {
    pub fn new(name: String, token: UploadToken, anonymous: bool) -> Self {
        Self {
            name,
            token,
            source: None,
            safety: PostSafety::default(),
            anonymous,
            has_similar: false,
            similar_posts: Vec::new(),
            message: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct UploadForm {
    pub operation: Operation,
    #[serde(default)]
    pub uploads: BTreeMap<usize, Uploadable>,
    #[serde(default)]
    pub urls: String,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    pub skip_duplicates: bool,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    pub upload_similar: bool,
    #[serde(default, deserialize_with = "form::checkbox_state")]
    pub pause_on_error: bool,
}

impl UploadForm {
    pub fn initialize() -> Self {
        Self {
            operation: Operation::Add,
            uploads: BTreeMap::new(),
            urls: String::new(),
            skip_duplicates: false,
            upload_similar: false,
            pause_on_error: PAUSE_ON_ERROR_DEFAULT,
        }
    }

    pub fn push_upload(&mut self, uploadable: Uploadable) {
        let index = self.uploads.keys().last().copied().unwrap_or(0) + 1;
        self.uploads.insert(index, uploadable);
    }

    pub fn remove_upload(&mut self, index: usize) {
        self.uploads.remove(&index);
    }

    pub fn move_upload_up(&mut self, index: usize) {
        let previous_index = self
            .uploads
            .range(..index)
            .next_back()
            .map(|(&previous_index, _)| previous_index);
        if let Some(previous_index) = previous_index {
            self.swap_uploads(previous_index, index);
        }
    }

    pub fn move_upload_down(&mut self, index: usize) {
        let next_index = self
            .uploads
            .range((Bound::Excluded(index), Bound::Unbounded))
            .next()
            .map(|(&next_index, _)| next_index);
        if let Some(next_index) = next_index {
            self.swap_uploads(index, next_index);
        }
    }

    pub fn next_pending_upload(&self) -> Option<usize> {
        self.uploads
            .iter()
            .find(|(_, uploadable)| uploadable.message.is_none())
            .map(|(&index, _)| index)
    }

    pub fn clear_upload_messages(&mut self) {
        for uploadable in self.uploads.values_mut() {
            uploadable.message = None;
        }
    }

    fn swap_uploads(&mut self, first_index: usize, second_index: usize) {
        if let Some(first) = self.uploads.remove(&first_index)
            && let Some(second) = self.uploads.insert(second_index, first)
        {
            self.uploads.insert(first_index, second);
        }
    }
}
