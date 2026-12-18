use crate::model::enums::PostSafety;
use crate::resource::field::Mask;
use crate::schema::user_settings;
use diesel::deserialize::FromSql;
use diesel::pg::{Pg, PgValue};
use diesel::serialize::{Output, ToSql};
use diesel::sql_types::Jsonb;
use diesel::{
    AsExpression, ExpressionMethods, FromSqlRow, PgConnection, QueryResult, RunQueryDsl, deserialize, serialize,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::num::NonZeroU64;
use std::ops::{Deref, DerefMut};
use strum::{Display, EnumIter, EnumMessage, IntoEnumIterator};
use thiserror::Error;
use tracing::warn;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, AsExpression, FromSqlRow)]
#[diesel(sql_type = Jsonb)]
#[serde(default)]
pub struct BrowsingSettings {
    pub theme: Theme,
    pub fit_mode: Fit,
    pub safety_filter: SafetyFilter,
    pub posts_per_page: PostsPerPage,
    pub upscale_small_posts: bool,
    pub transparency_grid: bool,
    pub autoplay_videos: bool,
    pub underscores_as_spaces: bool,
    pub post_flow: bool,
    pub endless_scroll: bool,
    pub keyboard_shortcuts: bool,
    pub tag_suggestions: bool,
}

impl BrowsingSettings {
    pub fn save(&self, conn: &mut PgConnection, user_id: i64) -> QueryResult<()> {
        diesel::insert_into(user_settings::table)
            .values((user_settings::user_id.eq(user_id), user_settings::settings.eq(self)))
            .on_conflict(user_settings::user_id)
            .do_update()
            .set(user_settings::settings.eq(self))
            .execute(conn)?;
        Ok(())
    }

    pub fn insert_if_absent(&self, conn: &mut PgConnection, user_id: i64) -> QueryResult<()> {
        diesel::insert_into(user_settings::table)
            .values((user_settings::user_id.eq(user_id), user_settings::settings.eq(self)))
            .on_conflict_do_nothing()
            .execute(conn)?;
        Ok(())
    }
}

impl Default for BrowsingSettings {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            fit_mode: Fit::default(),
            safety_filter: SafetyFilter::default(),
            posts_per_page: PostsPerPage::default(),
            upscale_small_posts: false,
            transparency_grid: true,
            autoplay_videos: false,
            underscores_as_spaces: false,
            post_flow: false,
            endless_scroll: false,
            keyboard_shortcuts: true,
            tag_suggestions: true,
        }
    }
}

impl ToSql<Jsonb, Pg> for BrowsingSettings {
    fn to_sql<'b>(&'b self, out: &mut Output<'b, '_, Pg>) -> serialize::Result {
        let value = serde_json::to_value(self)?;
        <Value as ToSql<Jsonb, Pg>>::to_sql(&value, &mut out.reborrow())
    }
}

impl FromSql<Jsonb, Pg> for BrowsingSettings {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        let value = <Value as FromSql<Jsonb, Pg>>::from_sql(value)?;
        // A setting that changed type shouldn't make every page fail to load
        Ok(serde_json::from_value(value).unwrap_or_else(|err| {
            warn!("Could not deserialize user settings, falling back to defaults. Details:\n{err}");
            Self::default()
        }))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Display, EnumIter, EnumMessage, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum Theme {
    #[default]
    #[strum(message = "Follow system")]
    System,
    #[strum(message = "Light")]
    Light,
    #[strum(message = "Dark")]
    Dark,
}

impl Theme {
    pub fn color_scheme(self) -> &'static str {
        match self {
            Self::System => "light dark",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Display, EnumIter, EnumMessage, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum Fit {
    #[strum(message = "Original zoom")]
    Original,
    #[strum(message = "fit width")]
    Width,
    #[strum(message = "height")]
    Height,
    #[default]
    #[strum(message = "both")]
    Both,
}

impl Fit {
    pub fn next_mode(self) -> Self {
        Self::iter()
            .cycle()
            .nth(self as usize + 1)
            .expect("A cyclic iterator never ends")
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SafetyFilter {
    enabled_safeties: Mask<PostSafety>,
}

impl SafetyFilter {
    pub fn query_filter(self) -> Option<&'static str> {
        match (self[PostSafety::Safe], self[PostSafety::Sketchy], self[PostSafety::Unsafe]) {
            (false, false, false) => Some("-safety:safe,sketchy,unsafe"),
            (false, false, true) => Some("safety:unsafe"),
            (false, true, false) => Some("safety:sketchy"),
            (false, true, true) => Some("-safety:safe"),
            (true, false, false) => Some("safety:safe"),
            (true, false, true) => Some("-safety:sketchy"),
            (true, true, false) => Some("-safety:unsafe"),
            (true, true, true) => None,
        }
    }
}

impl Default for SafetyFilter {
    fn default() -> Self {
        Self {
            enabled_safeties: Mask::none() | PostSafety::Safe | PostSafety::Sketchy,
        }
    }
}

impl Deref for SafetyFilter {
    type Target = Mask<PostSafety>;
    fn deref(&self) -> &Self::Target {
        &self.enabled_safeties
    }
}

impl DerefMut for SafetyFilter {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.enabled_safeties
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct PostsPerPage(u16);

impl PostsPerPage {
    pub const MIN: u16 = 10;
    pub const MAX: u16 = 100;

    pub fn get(self) -> u16 {
        self.0
    }
}

impl Default for PostsPerPage {
    fn default() -> Self {
        Self(42)
    }
}

impl TryFrom<u16> for PostsPerPage {
    type Error = PostsPerPageOutOfRange;
    fn try_from(value: u16) -> Result<Self, Self::Error> {
        (Self::MIN..=Self::MAX)
            .contains(&value)
            .then_some(Self(value))
            .ok_or(PostsPerPageOutOfRange)
    }
}

impl From<PostsPerPage> for u16 {
    fn from(value: PostsPerPage) -> Self {
        value.0
    }
}

impl From<PostsPerPage> for NonZeroU64 {
    fn from(value: PostsPerPage) -> Self {
        Self::new(u64::from(value.0)).expect("PostsPerPage is at least PostsPerPage::MIN")
    }
}

#[derive(Debug, Error)]
#[error("Posts per page must be between {} and {}", PostsPerPage::MIN, PostsPerPage::MAX)]
pub struct PostsPerPageOutOfRange;
