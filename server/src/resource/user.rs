use crate::api::context::Context;
use crate::config::{Action, Config};
use crate::content::hash;
use crate::model::enums::{AvatarStyle, Score, UserRank};
use crate::model::user::User;
use crate::resource;
use crate::resource::field::{Batcher, Mask};
use crate::schema::{post_score, user};
use crate::string::{SecretString, SmallString, lower};
use crate::time::DateTime;
use crate::{config, user_stats};
use diesel::{ExpressionMethods, Identifiable, PgConnection, QueryDsl, QueryResult, RunQueryDsl};
use serde::Serialize;
use server_macros::resource;
use strum::EnumString;
use utoipa::ToSchema;

/// A user resource stripped down to `name` and `avatarUrl` fields.
#[derive(Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MicroUser {
    /// The user name.
    #[schema(examples("username"))]
    pub name: SmallString,
    /// The URL to the avatar.
    #[schema(examples("https://gravatar.com/avatar/60602eb3c4f?d=retro&s=300"))]
    pub avatar_url: String,
}

impl MicroUser {
    pub fn new(config: &Config, display_name: SmallString, lowercase_name: &str, avatar_style: AvatarStyle) -> Self {
        let avatar_url = match avatar_style {
            AvatarStyle::Gravatar => hash::gravatar_url(config, lowercase_name),
            AvatarStyle::Manual => config::custom_avatar_url(lowercase_name),
        };
        Self {
            name: display_name,
            avatar_url,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Visibility {
    client_id: Option<i64>,
    client_rank: UserRank,
    any_email: bool,
}

impl Visibility {
    pub fn new(ctx: &Context) -> Self {
        Self {
            client_id: ctx.client.id,
            client_rank: ctx.client.rank,
            any_email: ctx.has_privilege(Action::UserEditAnyEmail),
        }
    }

    pub fn owner(user_id: i64) -> Self {
        Self {
            client_id: Some(user_id),
            client_rank: UserRank::Anonymous,
            any_email: false,
        }
    }

    fn is_owner(self, user_id: i64) -> bool {
        self.client_id == Some(user_id)
    }

    fn shows_email(self, user_id: i64, user_rank: UserRank) -> bool {
        self.is_owner(user_id) || (self.any_email && self.client_rank >= user_rank)
    }
}

#[derive(Clone, Serialize, ToSchema)]
#[serde(untagged)]
pub enum PrivateData<T> {
    Expose(T),
    Visible(bool), // Set to false to indicate hidden
}

impl<T> PrivateData<T> {
    pub fn exposed(&self) -> Option<&T> {
        match self {
            Self::Expose(value) => Some(value),
            Self::Visible(_) => None,
        }
    }
}

#[derive(Clone, Copy, EnumString, ToSchema)]
#[strum(serialize_all = "camelCase")]
pub enum Field {
    Version,
    Name,
    Email,
    Rank,
    LastLoginTime,
    CreationTime,
    AvatarStyle,
    AvatarUrl,
    CommentCount,
    UploadedPostCount,
    LikedPostCount,
    DislikedPostCount,
    FavoritePostCount,
}

impl From<Field> for u64 {
    fn from(value: Field) -> Self {
        value as u64
    }
}

/// A single user.
#[resource]
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserInfo {
    /// Resource version. See [versioning](#Versioning).
    pub version: DateTime,
    /// The user name.
    pub name: SmallString,
    /// The user email. It is available only if the request is authenticated by the same user,
    /// or the authenticated user can change the email. If it's unavailable, the server returns `false`.
    /// If the user hasn't specified an email, the server returns `null`.
    pub email: PrivateData<Option<String>>,
    /// The user rank, which effectively affects their privileges.
    pub rank: UserRank,
    /// The last login time.
    pub last_login_time: DateTime,
    /// The user registration time.
    pub creation_time: DateTime,
    /// How to render the user avatar.
    pub avatar_style: AvatarStyle,
    /// The URL to the avatar.
    pub avatar_url: String,
    /// Number of comments.
    pub comment_count: i64,
    /// Number of uploaded posts.
    pub uploaded_post_count: i64,
    /// Nubmer of liked posts. It is available only if the request is authenticated by the same user.
    /// If it's unavailable, the server returns `false`.
    pub liked_post_count: PrivateData<i64>,
    /// Number of disliked posts. It is available only if the request is authenticated by the same user.
    /// If it's unavailable, the server returns `false`.
    pub disliked_post_count: PrivateData<i64>,
    /// Number of favorited posts.
    pub favorite_post_count: i64,
}

impl UserInfo {
    pub fn new_from_id(
        conn: &mut PgConnection,
        config: &Config,
        user_id: i64,
        fields: Mask<Field>,
        visibility: Visibility,
    ) -> QueryResult<Self> {
        Self::new_batch_from_ids(conn, config, &[user_id], fields, visibility).map(resource::single)
    }

    pub fn new_batch(
        conn: &mut PgConnection,
        config: &Config,
        users: Vec<User>,
        fields: Mask<Field>,
        visibility: Visibility,
    ) -> QueryResult<Vec<Self>> {
        #[allow(clippy::wildcard_imports)]
        use crate::schema::user_statistics::dsl::*;

        let f = Batcher::new(fields, users.len());
        let mut avatar_urls = f.exec(Field::AvatarUrl, || get_avatar_urls(conn, config, &users))?;
        let mut comment_counts = f.exec(Field::CommentCount, || user_stats!(conn, &users, comment_count))?;
        let mut upload_counts = f.exec(Field::UploadedPostCount, || user_stats!(conn, &users, upload_count))?;
        let mut like_counts = f.exec(Field::LikedPostCount, || get_ratings(conn, &users, Score::Like, visibility))?;
        let mut dislike_counts =
            f.exec(Field::DislikedPostCount, || get_ratings(conn, &users, Score::Dislike, visibility))?;
        let mut favorite_counts = f.exec(Field::FavoritePostCount, || user_stats!(conn, &users, favorite_count))?;

        let mut results = users
            .into_iter()
            .rev()
            .map(|user| Self {
                version: fields[Field::Version].then_some(user.last_edit_time),
                name: fields[Field::Name].then_some(user.name),
                email: fields[Field::Email].then(|| {
                    if visibility.shows_email(user.id, user.rank) {
                        PrivateData::Expose(user.email.map(SecretString::into_string))
                    } else {
                        PrivateData::Visible(false)
                    }
                }),
                rank: fields[Field::Rank].then_some(user.rank),
                last_login_time: fields[Field::LastLoginTime].then_some(user.last_login_time),
                creation_time: fields[Field::CreationTime].then_some(user.creation_time),
                avatar_style: fields[Field::AvatarStyle].then_some(user.avatar_style),
                avatar_url: avatar_urls.pop(),
                comment_count: comment_counts.pop(),
                uploaded_post_count: upload_counts.pop(),
                liked_post_count: like_counts.pop(),
                disliked_post_count: dislike_counts.pop(),
                favorite_post_count: favorite_counts.pop(),
            })
            .collect::<Vec<_>>();
        results.reverse();
        Ok(results)
    }

    pub fn new_batch_from_ids(
        conn: &mut PgConnection,
        config: &Config,
        user_ids: &[i64],
        fields: Mask<Field>,
        visibility: Visibility,
    ) -> QueryResult<Vec<Self>> {
        let unordered_users = user::table.filter(user::id.eq_any(user_ids)).load(conn)?;
        let users = resource::order_as(unordered_users, user_ids);
        Self::new_batch(conn, config, users, fields, visibility)
    }
}

fn get_avatar_urls(conn: &mut PgConnection, config: &Config, users: &[User]) -> QueryResult<Vec<String>> {
    let user_ids: Vec<_> = users.iter().map(Identifiable::id).copied().collect();
    user::table
        .select((user::id, lower(user::name), user::avatar_style))
        .filter(user::id.eq_any(&user_ids))
        .load::<(_, SmallString, _)>(conn)
        .map(|user_info| {
            resource::order_transformed_as(user_info, &user_ids, |&(id, _, _)| id)
                .into_iter()
                .map(|(_, lowercase_name, avatar_style)| config.avatar_url(&lowercase_name, avatar_style))
                .collect()
        })
}

fn get_ratings(
    conn: &mut PgConnection,
    users: &[User],
    score: Score,
    visibility: Visibility,
) -> QueryResult<Vec<PrivateData<i64>>> {
    let Some(owner_id) = users.iter().map(|user| user.id).find(|&id| visibility.is_owner(id)) else {
        return Ok(vec![PrivateData::Visible(false); users.len()]);
    };

    let rating_count = post_score::table
        .filter(post_score::user_id.eq(owner_id))
        .filter(post_score::score.eq(score))
        .count()
        .first(conn)?;
    Ok(users
        .iter()
        .map(|user| {
            if user.id == owner_id {
                PrivateData::Expose(rating_count)
            } else {
                PrivateData::Visible(false)
            }
        })
        .collect())
}

#[doc(hidden)]
#[macro_export]
macro_rules! user_stats {
    ($conn:expr, $users:expr, $column:expr) => {{
        let user_ids: Vec<_> = $users.iter().map(Identifiable::id).copied().collect();
        $crate::schema::user_statistics::table
            .select(($crate::schema::user_statistics::user_id, $column))
            .filter($crate::schema::user_statistics::user_id.eq_any(&user_ids))
            .load($conn)
            .map(|user_stats| {
                resource::order_transformed_as(user_stats, &user_ids, |&(id, _)| id)
                    .into_iter()
                    .map(|(_, stat)| stat)
                    .collect::<Vec<i64>>()
            })
    }};
}
