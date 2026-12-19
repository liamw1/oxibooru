use crate::api::tag_category::{TagCategoryCreateBody, TagCategoryUpdateBody};
use crate::extract::DeleteBody;
use crate::resource::NotRequested;
use crate::resource::tag_category::TagCategoryInfo;
use crate::string::SmallString;
use crate::time::DateTime;
use crate::web::Message;
use crate::web::form::FormField;
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;
use std::str::FromStr;

#[derive(Debug, Clone, Copy)]
pub enum Operation {
    Save,
    Add,
    Remove(i64),
    MakeDefault(i64),
}

impl FromStr for Operation {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "save" => Some(Self::Save),
            "add" => Some(Self::Add),
            _ => {
                if let Some(index) = s.strip_prefix("remove-") {
                    index.parse().ok().map(Self::Remove)
                } else if let Some(index) = s.strip_prefix("make-default-") {
                    index.parse().ok().map(Self::MakeDefault)
                } else {
                    None
                }
            }
        }
        .ok_or("Failed to parse tag category operation")
    }
}

impl<'de> Deserialize<'de> for Operation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = <&str>::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[derive(Deserialize)]
pub struct Row {
    pub version: Option<DateTime>,
    pub name: FormField<SmallString>,
    pub color: FormField<SmallString>,
    pub order: FormField<i32>,
    pub usages: i64,
    pub default: FormField<bool>,
    #[serde(default)]
    pub deleted: bool,
}

impl Row {
    pub fn is_dirty(&self) -> bool {
        self.version.is_none()
            || self.deleted
            || self.name.is_modified()
            || self.color.is_modified()
            || self.order.is_modified()
            || self.default.is_modified()
    }

    fn new() -> Self {
        const DEFAULT_COLOR: &str = "#000000";
        Self {
            version: None,
            name: FormField::from(SmallString::default()),
            color: FormField::from(SmallString::from(DEFAULT_COLOR)),
            order: FormField::from(0),
            usages: 0,
            default: FormField::from(false),
            deleted: false,
        }
    }

    pub fn initialize(info: &TagCategoryInfo) -> Result<Self, NotRequested> {
        Ok(Self {
            version: Some(info.version()?),
            name: FormField::from(info.name()?.clone()),
            color: FormField::from(info.color()?.clone()),
            order: FormField::from(info.order()?),
            usages: info.usages()?,
            default: FormField::from(info.default()?),
            deleted: false,
        })
    }

    pub fn is_new(&self) -> bool {
        self.version.is_none()
    }

    pub fn is_default(&self) -> bool {
        *self.default.current()
    }

    /// Sets whether this row is the default. `committed` means the change is already in the database.
    pub fn set_default(&mut self, default: bool, committed: bool) {
        let original = if committed { default } else { *self.default.original() };
        self.default = FormField {
            current: default,
            original: Some(original),
        };
    }

    pub fn has_new_default(&self) -> bool {
        self.is_default() && !self.default.original()
    }

    pub fn delete_body(&self) -> Option<DeleteBody> {
        self.version.map(|version| DeleteBody { version })
    }

    pub fn search_url(&self) -> String {
        format!("tags?search-text=category:{}", self.name.original())
    }

    pub fn to_create_body(&self) -> TagCategoryCreateBody {
        TagCategoryCreateBody {
            order: *self.order.current(),
            name: self.name.current().clone(),
            color: self.color.current().clone(),
        }
    }

    pub fn to_update_body(&self) -> Option<TagCategoryUpdateBody> {
        let body = TagCategoryUpdateBody {
            version: self.version?,
            order: self.order.form_value_cloned(),
            name: self.name.form_value_cloned(),
            color: self.color.form_value_cloned(),
        };
        (body.order.is_some() || body.name.is_some() || body.color.is_some()).then_some(body)
    }
}

#[derive(Deserialize)]
pub struct ListForm {
    pub operation: Operation,
    #[serde(default)]
    pub categories: BTreeMap<i64, Row>,
}

impl ListForm {
    pub fn initialize(categories: &[TagCategoryInfo]) -> Result<BTreeMap<i64, Row>, NotRequested> {
        (0..)
            .zip(categories)
            .map(|(index, info)| Row::initialize(info).map(|row| (index, row)))
            .collect()
    }

    pub fn add_row(&mut self) -> Message {
        let next_index = self.categories.last_key_value().map_or(0, |(index, _)| index + 1);
        self.categories.insert(next_index, Row::new());
        Message::None
    }

    pub fn remove_row(&mut self, index: i64) -> Message {
        if let Some(row) = self.categories.get_mut(&index)
            && !row.is_default()
        {
            if row.is_new() {
                self.categories.remove(&index);
            } else {
                row.deleted = true;
            }
        }
        Message::None
    }

    pub fn make_default(&mut self, index: i64) -> Message {
        if self.categories.get(&index).is_some_and(|row| !row.deleted) {
            for (&row_index, row) in &mut self.categories {
                row.set_default(row_index == index, false);
            }
        }
        Message::None
    }
}
