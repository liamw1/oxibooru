use crate::model::enums::PostSafety;
use serde::{Deserialize, Deserializer, Serialize};
use std::str::FromStr;
use strum::Display;

#[derive(Clone, Copy, Display, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum EditMode {
    Tag,
    Safety,
    Delete,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct SafetyToggleForm {
    pub toggle: PostSafety,
    pub search_text: Option<String>,
    pub edit: Option<EditMode>,
    pub bulk_tag: Option<String>,
}

#[derive(Clone, Copy)]
pub enum BulkOperation {
    Tag,
    Untag,
    Safety(PostSafety),
}

impl FromStr for BulkOperation {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "tag" => Ok(Self::Tag),
            "untag" => Ok(Self::Untag),
            _ => s
                .parse()
                .map(Self::Safety)
                .map_err(|_| "Failed to parse bulk edit operation"),
        }
    }
}

impl<'de> Deserialize<'de> for BulkOperation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = <&str>::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[derive(Deserialize)]
pub struct BulkEditForm {
    pub operation: BulkOperation,
}

#[derive(Deserialize)]
pub struct BulkDeleteForm {
    #[serde(default)]
    pub post: Vec<i64>,
}
