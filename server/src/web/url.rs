use crate::content::upload::UploadToken;
use crate::filesystem::Directory;
use crate::string;
use crate::web::handler::user::PostFilter;
use percent_encoding::{NON_ALPHANUMERIC, PercentEncode};
use serde::Serialize;
use serde_urlencoded::ser::Error;
use std::borrow::Borrow;
use std::fmt::Display;

pub fn comment_create<T: Serialize>(post_id: impl Borrow<i64>, params: &T) -> Result<String, Error> {
    with_params(&format!("post/{}/comment", post_id.borrow()), params)
}

pub fn comment_delete<T: Serialize>(comment_id: impl Borrow<i64>, params: &T) -> Result<String, Error> {
    with_params(&format!("comment/{}/delete", comment_id.borrow()), params)
}

pub fn comment_edit<T: Serialize>(comment_id: impl Borrow<i64>, params: &T) -> Result<String, Error> {
    with_params(&format!("comment/{}/edit", comment_id.borrow()), params)
}

pub fn comment_score<T: Serialize>(comment_id: impl Borrow<i64>, params: &T) -> Result<String, Error> {
    with_params(&format!("comment/{}/score", comment_id.borrow()), params)
}

pub fn comments(offset: u64) -> String {
    match offset {
        0 => String::from("comments"),
        offset => format!("comments?offset={offset}"),
    }
}

pub fn flash_player(url: &str) -> String {
    format!("flash-player?url={}", encode(url))
}

pub fn login(next: Option<&str>) -> String {
    match next {
        Some(next) => format!("login?next={}", encode(next)),
        None => String::from("login"),
    }
}

pub fn password_reset(token: impl Display) -> String {
    format!("password-reset/{token}")
}

pub fn pool(name: &str) -> String {
    format!("pool/{}", encode(name))
}

pub fn pool_category_search(name: &str) -> String {
    format!("pools?search-text=category:{}", encode(&string::escape(name)))
}

pub fn pool_delete(name: &str) -> String {
    format!("pool/{}/delete", encode(name))
}

pub fn pool_edit(name: &str) -> String {
    format!("pool/{}/edit", encode(name))
}

pub fn pool_merge(name: &str) -> String {
    format!("pool/{}/merge", encode(name))
}

pub fn pool_search(name: &str) -> String {
    format!("posts?search-text=pool:{}", encode(&string::escape(name)))
}

pub fn post(post_id: impl Display) -> String {
    format!("post/{post_id}")
}

pub fn post_bulk<T: Serialize>(post_id: impl Borrow<i64>, params: &T) -> Result<String, Error> {
    with_params(&format!("post/{}/bulk", post_id.borrow()), params)
}

pub fn post_edit<T: Serialize>(post_id: impl Borrow<i64>, params: &T) -> Result<String, Error> {
    with_params(&format!("post/{}/edit", post_id.borrow()), params)
}

pub fn post_fit(post_id: impl Display) -> String {
    format!("post/{post_id}/fit")
}

pub fn post_merge(post_id: impl Display) -> String {
    format!("post/{post_id}/merge")
}

pub fn post_merge_search(post_id: impl Display) -> String {
    format!("post/{post_id}/merge/search")
}

pub fn post_search(filter: impl Borrow<PostFilter>, name: &str) -> String {
    let search_text = format!("{}:{}", filter.borrow(), string::escape(name));
    format!("posts?search-text={}", encode(&search_text))
}

pub fn post_social<T: Serialize>(post_id: impl Borrow<i64>, params: &T) -> Result<String, Error> {
    with_params(&format!("post/{}/social", post_id.borrow()), params)
}

pub fn post_with_params<T: Serialize>(post_id: impl Borrow<i64>, params: &T) -> Result<String, Error> {
    with_params(&format!("post/{}", post_id.borrow()), params)
}

pub fn posts<T: Serialize>(params: &T) -> Result<String, Error> {
    with_params("posts", params)
}

pub fn posts_delete<T: Serialize>(params: &T) -> Result<String, Error> {
    with_params("posts/delete", params)
}

pub fn tag(name: &str) -> String {
    format!("tag/{}", encode(name))
}

pub fn tag_category_search(name: &str) -> String {
    format!("tags?search-text=category:{}", encode(&string::escape(name)))
}

pub fn tag_delete(name: &str) -> String {
    format!("tag/{}/delete", encode(name))
}

pub fn tag_edit(name: &str) -> String {
    format!("tag/{}/edit", encode(name))
}

pub fn tag_merge(name: &str) -> String {
    format!("tag/{}/merge", encode(name))
}

pub fn tag_search(name: &str) -> String {
    format!("posts?search-text={}", encode(&string::escape(name)))
}

pub fn temporary_upload(token: &UploadToken) -> String {
    format!("data/{}/{token}", Directory::TemporaryUploads)
}

pub fn temporary_upload_thumbnail(token: &UploadToken) -> String {
    format!("data/{}/{}", Directory::TemporaryUploads, token.thumbnail_name())
}

pub fn user(name: &str) -> String {
    format!("user/{}", encode(name))
}

pub fn user_delete(name: &str) -> String {
    format!("user/{}/delete", encode(name))
}

pub fn user_edit(name: &str) -> String {
    format!("user/{}/edit", encode(name))
}

pub fn user_tokens(name: &str) -> String {
    format!("user/{}/tokens", encode(name))
}

pub fn user_tokens_create(name: &str) -> String {
    format!("user/{}/tokens/create", encode(name))
}

pub fn user_tokens_revoke(name: &str) -> String {
    format!("user/{}/tokens/revoke", encode(name))
}

pub fn with_params<T: Serialize>(base: &str, params: &T) -> Result<String, Error> {
    serde_urlencoded::to_string(params).map(|query_string| {
        if query_string.is_empty() {
            base.to_owned()
        } else {
            format!("{base}?{query_string}")
        }
    })
}

fn encode(text: &str) -> PercentEncode<'_> {
    percent_encoding::utf8_percent_encode(text, NON_ALPHANUMERIC)
}
