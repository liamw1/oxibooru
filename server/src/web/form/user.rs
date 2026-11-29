use crate::extract::DeleteBody;
use crate::resource::NotRequested;
use crate::resource::user::UserInfo;
use crate::string::SmallString;
use crate::time::DateTime;
use crate::web::PathForm;
use serde::Deserialize;
use std::convert::Infallible;

pub type DeletePathForm = PathForm<SmallString, DeleteForm>;

#[derive(Deserialize)]
pub struct DeleteForm {
    pub version: DateTime,
}

impl DeletePathForm {
    pub fn initialize(user: &UserInfo) -> Result<Self, NotRequested> {
        let path = user.name()?.clone();
        let form = DeleteForm {
            version: user.version()?,
        };
        Ok(Self { path, form })
    }

    pub fn name(&self) -> Result<&str, Infallible> {
        Ok(&self.path)
    }

    pub fn to_body(&self) -> DeleteBody {
        DeleteBody { version: self.version }
    }
}
