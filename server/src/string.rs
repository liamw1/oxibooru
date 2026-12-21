use crate::resource::JoinExt;
use compact_str::{CompactString, ToCompactString};
use diesel::deserialize::{FromSql, FromSqlRow};
use diesel::pg::sql_types::Citext;
use diesel::pg::{Pg, PgValue};
use diesel::serialize::{Output, ToSql};
use diesel::sql_types::{SingleValue, Text};
use diesel::{AsExpression, declare_sql_function, deserialize, serialize};
use serde::{Deserialize, Deserializer, Serialize};
use std::borrow::{Borrow, Cow};
use std::fmt::{Display, Formatter};
use std::ops::Deref;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use utoipa::ToSchema;

#[declare_sql_function]
extern "SQL" {
    fn lower<T: SingleValue>(text: T) -> Text;

    #[sql_name = "lower"]
    fn lower_pattern(pattern: Text) -> Text;
}

/// A wrapper over a [`String`] that's meant to contain sensitive data.
/// Uses custom [`Debug`] implementation so that text can't be accidentally leaked
/// via panic logs.
#[derive(Clone, PartialEq, Eq, Deserialize, AsExpression, FromSqlRow, ToSchema)]
#[diesel(sql_type = Text, sql_type = Citext)]
#[schema(value_type = String, description = "")]
pub struct SecretString(String);

impl SecretString {
    pub const fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    pub const fn read(&self) -> &str {
        self.0.as_str()
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl FromIterator<char> for SecretString {
    fn from_iter<T: IntoIterator<Item = char>>(iter: T) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result<(), std::fmt::Error> {
        write!(f, "SecretString([REDACTED])")
    }
}

impl ToSql<Text, Pg> for SecretString {
    fn to_sql<'a>(&'a self, out: &mut Output<'a, '_, Pg>) -> serialize::Result {
        <str as ToSql<Text, Pg>>::to_sql(&self.0, out)
    }
}

impl ToSql<Citext, Pg> for SecretString {
    fn to_sql<'a>(&'a self, out: &mut Output<'a, '_, Pg>) -> serialize::Result {
        <str as ToSql<Citext, Pg>>::to_sql(&self.0, out)
    }
}

impl FromSql<Text, Pg> for SecretString {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        str::from_utf8(value.as_bytes()).map(Self::from).map_err(Box::from)
    }
}

impl FromSql<Citext, Pg> for SecretString {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        str::from_utf8(value.as_bytes()).map(Self::from).map_err(Box::from)
    }
}

/// A wrapper over [`CompactString`] that can be serialized to or deserialized from the database.
/// Implements Small String Optimization (SSO), so it doesn't allocate if the length is 24 bytes or less.
/// Ideal for strings that are typically short, such as tag names.
#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    AsExpression,
    FromSqlRow,
    ToSchema,
)]
#[diesel(sql_type = Text, sql_type = Citext)]
#[schema(value_type = String, description = "")]
pub struct SmallString(CompactString);

impl SmallString {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Deref for SmallString {
    type Target = str;
    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl AsRef<Path> for SmallString {
    fn as_ref(&self) -> &Path {
        Path::new(self.as_str())
    }
}

impl Borrow<str> for SmallString {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl FromStr for SmallString {
    type Err = !;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        CompactString::from_str(s).map(Self)
    }
}

impl From<&str> for SmallString {
    fn from(value: &str) -> Self {
        Self(CompactString::from(value))
    }
}

impl From<i64> for SmallString {
    fn from(value: i64) -> Self {
        Self(value.to_compact_string())
    }
}

impl From<CompactString> for SmallString {
    fn from(value: CompactString) -> Self {
        Self(value)
    }
}

impl Display for SmallString {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl ToSql<Text, Pg> for SmallString {
    fn to_sql<'a>(&'a self, out: &mut Output<'a, '_, Pg>) -> serialize::Result {
        <str as ToSql<Text, Pg>>::to_sql(self, out)
    }
}

impl ToSql<Citext, Pg> for SmallString {
    fn to_sql<'a>(&'a self, out: &mut Output<'a, '_, Pg>) -> serialize::Result {
        <str as ToSql<Citext, Pg>>::to_sql(self, out)
    }
}

impl FromSql<Text, Pg> for SmallString {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        CompactString::from_utf8(value.as_bytes()).map(Self).map_err(Box::from)
    }
}

impl FromSql<Citext, Pg> for SmallString {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        CompactString::from_utf8(value.as_bytes()).map(Self).map_err(Box::from)
    }
}

impl JoinExt for Vec<SmallString> {
    fn joined(&self) -> String {
        self.join(" ")
    }
}

/// A wrapper over [`Arc<str>`] that can be serialized to or deserialized from the database.
/// It's immutable, but can be cheaply cloned and sent across threads.
/// Meant for potentially large string, like post descriptions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, AsExpression, FromSqlRow, ToSchema)]
#[diesel(sql_type = Text)]
#[schema(value_type = String, description = "")]
pub struct LargeString(Arc<str>);

impl LargeString {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Deref for LargeString {
    type Target = str;
    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl Display for LargeString {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl FromSql<Text, Pg> for LargeString {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        str::from_utf8(value.as_bytes())
            .map(Arc::from)
            .map(Self)
            .map_err(Box::from)
    }
}

impl ToSql<Text, Pg> for LargeString {
    fn to_sql<'a>(&'a self, out: &mut Output<'a, '_, Pg>) -> serialize::Result {
        <str as ToSql<Text, Pg>>::to_sql(self, out)
    }
}

impl<'de> Deserialize<'de> for LargeString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Cow::<str>::deserialize(deserializer)
            .map(|s| Arc::from(s.trim()))
            .map(Self)
    }
}

/// NOTE: This can be replaced by official Pattern trait when stabilized.
pub trait Pattern: Copy {
    fn matches(self, c: char) -> bool;
}

impl Pattern for char {
    fn matches(self, c: char) -> bool {
        self == c
    }
}

#[derive(Clone, Copy)]
pub struct IsWhitespace;

impl Pattern for IsWhitespace {
    fn matches(self, c: char) -> bool {
        c.is_whitespace()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum ParsedChar {
    Normal(char),  // Unquoted, unescaped
    Literal(char), // Inside quotes or after `\`
    Quote,         // An unescaped `"`
    Escape,        // An unescaped `\`
}

/// A general iterator over patterns that are not escaped with `\`.
pub struct SplitUnescaped<'a, P> {
    text: &'a str,
    start: usize,
    pattern: P,
}

impl<'a, P: Pattern> SplitUnescaped<'a, P> {
    pub fn new(text: &'a str, pattern: P) -> Self {
        Self {
            text,
            start: 0,
            pattern,
        }
    }
}

impl<'a, P: Pattern> Iterator for SplitUnescaped<'a, P> {
    type Item = &'a str;
    fn next(&mut self) -> Option<Self::Item> {
        let remainder = self.text.get(self.start..)?;
        if remainder.is_empty() {
            return None;
        }

        if let Some(index) = next_unescaped_split(remainder, self.pattern) {
            // Advance past the delimiter by its actual byte width
            let delimiter_len = remainder[index..].chars().next().map_or(1, char::len_utf8);
            self.start += index + delimiter_len;
            Some(&remainder[..index])
        } else {
            self.start = self.text.len() + 1; // Terminate
            Some(remainder)
        }
    }
}

/// Like [`str::split_whitespace`], but ignores whitespace escaped with `\`.
pub fn split_unescaped_whitespace(text: &str) -> impl Iterator<Item = &str> {
    SplitUnescaped::new(text, IsWhitespace).filter(|term| !term.is_empty())
}

/// Splits `text` into names separated by unescaped whitespace, removing quotes and escapes from each name.
pub fn split_names(text: &str) -> impl Iterator<Item = SmallString> {
    split_unescaped_whitespace(text)
        .map(unescape)
        .filter(|name| !name.is_empty())
        .map(|name| SmallString::from(name.as_str()))
}

/// Finds the byte index of next unescaped character that matches `pattern` in `text`.
pub fn next_unescaped_split<P: Pattern>(text: &str, pattern: P) -> Option<usize> {
    scan(text)
        .find_map(|(i, parsed_char)| matches!(parsed_char, ParsedChar::Normal(c) if pattern.matches(c)).then_some(i))
}

pub fn scan(text: &str) -> impl Iterator<Item = (usize, ParsedChar)> {
    let mut quoted = false;
    let mut escaped = false;
    text.char_indices().map(move |(i, c)| {
        let parsed_char = if escaped {
            escaped = false;
            ParsedChar::Literal(c)
        } else if c == '\\' {
            escaped = true;
            ParsedChar::Escape
        } else if c == '"' {
            quoted = !quoted;
            ParsedChar::Quote
        } else if quoted {
            ParsedChar::Literal(c)
        } else {
            ParsedChar::Normal(c)
        };
        (i, parsed_char)
    })
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_whitespace() || matches!(c, '"' | '\'' | '*' | ',' | '.' | '\\' | ':') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Replaces escaped characters with unescaped ones in `text`.
pub fn unescape(text: &str) -> String {
    scan(text)
        .filter_map(|(_, parsed_char)| match parsed_char {
            ParsedChar::Normal(c) | ParsedChar::Literal(c) => Some(c),
            ParsedChar::Escape | ParsedChar::Quote => None,
        })
        .collect()
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn names() {
        let names: Vec<_> = split_names(r#""a b" c\ d "e\"f" "" g"#).collect();
        assert_eq!(names, ["a b", "c d", "e\"f", "g"].map(SmallString::from));
    }
}
