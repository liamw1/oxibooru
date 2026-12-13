use crate::model::enums::Rating;
use crate::time::DateTime;
use serde::Deserialize;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Operation {
    Write,
    Preview,
    Save,
    Cancel,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScoreOperation {
    Like,
    Dislike,
    Unrate,
}

impl From<ScoreOperation> for Rating {
    fn from(value: ScoreOperation) -> Self {
        match value {
            ScoreOperation::Like => Rating::Like,
            ScoreOperation::Dislike => Rating::Dislike,
            ScoreOperation::Unrate => Rating::None,
        }
    }
}

#[derive(Deserialize)]
pub struct CreateForm {
    pub operation: Operation,
    pub text: String,
}

#[derive(Deserialize)]
pub struct EditForm {
    pub operation: Operation,
    pub version: DateTime,
    pub text: String,
}

#[derive(Deserialize)]
pub struct ScoreForm {
    pub operation: ScoreOperation,
}
