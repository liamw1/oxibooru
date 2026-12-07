use crate::string::{SecretString, SmallString};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct RequestForm {
    pub identifier: SmallString,
}

#[derive(Deserialize)]
pub struct ResetForm {
    pub password: SecretString,
}
