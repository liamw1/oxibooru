use crate::string::{self, ParsedChar, SmallString};
use askama::Template;
use serde::Deserialize;
use std::num::NonZeroU64;
use std::ops::Range;

pub const AUTOCOMPLETE_LIMIT: NonZeroU64 = NonZeroU64::new(15).unwrap();

#[derive(Deserialize)]
pub struct AutocompleteParams {
    before: String,
    after: String,
    mode: AutocompleteMode,
}

impl AutocompleteParams {
    pub fn completion(&self) -> Option<Completion> {
        let text = format!("{}{}", self.before, self.after);
        match self.mode {
            AutocompleteMode::Query => Completion::query(&text, self.before.len()),
            AutocompleteMode::Name => Completion::name(&text),
        }
    }
}

pub struct Completion {
    mode: AutocompleteMode,
    word: String,
    quoted: bool,
    before: String,
    after: String,
}

impl Completion {
    pub fn search_pattern(&self) -> String {
        let prefix_wildcard = self.word.chars().count() >= MIN_LENGTH_FOR_SUBSTRING_SEARCH;
        let prefix = if prefix_wildcard { "*" } else { "" };
        format!("{prefix}{}*", escape_name(&self.word, false))
    }

    pub fn suggestion(
        &self,
        names: &[SmallString],
        implied: &[SmallString],
        category: &SmallString,
        count: i64,
    ) -> Suggestion {
        let name = self.matching_name(names);
        let (head, tail) = match self.mode {
            AutocompleteMode::Query => {
                let terms: Vec<_> = std::iter::once(name)
                    .chain(implied.iter().map(SmallString::as_str))
                    .map(|name| escape_name(name, self.quoted))
                    .collect();
                let term = terms.join(" ");
                let delimited = self.after.starts_with(',') || self.after.starts_with("..");
                let (space, tail) = if delimited {
                    ("", self.after.as_str())
                } else {
                    (" ", self.after.trim_start())
                };
                (format!("{}{term}{space}", self.before), tail.to_owned())
            }
            AutocompleteMode::Name => (names[0].to_string(), String::new()),
        };
        Suggestion {
            name: name.to_owned(),
            category: category.clone(),
            count,
            head,
            tail,
        }
    }

    fn matching_name<'a>(&self, names: &'a [SmallString]) -> &'a str {
        let word = self.word.to_lowercase();
        names
            .iter()
            .find(|name| name.to_lowercase().starts_with(&word))
            .or_else(|| names.iter().find(|name| name.to_lowercase().contains(&word)))
            .unwrap_or(&names[0])
    }

    fn name(text: &str) -> Option<Self> {
        let name = text.trim();
        (!name.is_empty()).then(|| Self {
            mode: AutocompleteMode::Name,
            word: name.to_owned(),
            quoted: false,
            before: String::new(),
            after: String::new(),
        })
    }

    fn query(text: &str, cursor: usize) -> Option<Self> {
        let separators = separators(text);
        let (previous, following) = separators.split_at(separators.partition_point(|sep| sep.range.start < cursor));
        let word_start = previous.last().map_or(0, |sep| sep.range.end);
        let word_end = following.first().map_or(text.len(), |sep| sep.range.start);
        let term_start = previous
            .iter()
            .rfind(|sep| sep.between_terms)
            .map_or(0, |sep| sep.range.end);
        let term_end = following
            .iter()
            .find(|sep| sep.between_terms)
            .map_or(text.len(), |sep| sep.range.start);

        let is_negated = word_start == term_start && text[word_start..].starts_with('-');
        let word_start = word_start + usize::from(is_negated);
        let word_text = text.get(word_start..cursor)?;
        let word = string::unescape(word_text);
        let is_token = string::next_unescaped_split(&text[term_start..term_end], ':').is_some();
        let has_wildcard = string::next_unescaped_split(word_text, '*').is_some();
        if word.is_empty() || is_token || has_wildcard {
            return None;
        }

        Some(Self {
            mode: AutocompleteMode::Query,
            word,
            quoted: string::scan(word_text).any(|(_, parsed_char)| parsed_char == ParsedChar::Quote),
            before: text[..word_start].to_owned(),
            after: text[word_end..].to_owned(),
        })
    }
}

pub struct Suggestion {
    pub name: String,
    pub category: SmallString,
    pub count: i64,
    pub head: String,
    pub tail: String,
}

#[derive(Template)]
#[template(path = "partials/autocomplete.html")]
pub struct AutocompleteTemplate {
    pub category_prefix: &'static str,
    pub suggestions: Vec<Suggestion>,
}

const MIN_LENGTH_FOR_SUBSTRING_SEARCH: usize = 3;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum AutocompleteMode {
    Query,
    Name,
}

struct Separator {
    range: Range<usize>,
    between_terms: bool,
}

fn separators(text: &str) -> Vec<Separator> {
    let mut chars = string::scan(text).peekable();
    let mut separators = Vec::new();
    while let Some((index, parsed_char)) = chars.next() {
        let (length, between_terms) = match parsed_char {
            ParsedChar::Normal(c) if c.is_whitespace() => (c.len_utf8(), true),
            ParsedChar::Normal(',') => (1, false),
            ParsedChar::Normal('.') if chars.next_if(|(_, next)| *next == ParsedChar::Normal('.')).is_some() => {
                (2, false)
            }
            _e => continue,
        };
        separators.push(Separator {
            range: index..index + length,
            between_terms,
        });
    }
    separators
}

fn escape_name(name: &str, quoted: bool) -> String {
    if quoted {
        format!("\"{}\"", name.replace('\\', r"\\").replace('"', r#"\""#))
    } else if name.starts_with('-') {
        format!("\\{}", string::escape(name))
    } else {
        string::escape(name)
    }
}

#[cfg(test)]
mod test {
    use super::*;

    fn pick(text: &str, cursor: usize, name: &str) -> Option<String> {
        let completion = Completion::query(text, cursor)?;
        let suggestion = completion.suggestion(&[SmallString::from(name)], &[], &SmallString::from("default"), 0);
        Some(format!("{}|{}", suggestion.head, suggestion.tail))
    }

    #[test]
    fn query_completion() {
        // Words are separated by whitespace, commas and ranges
        assert_eq!(pick("foo ba", 6, "bar").as_deref(), Some("foo bar |"));
        assert_eq!(pick("-ba", 3, "bar").as_deref(), Some("-bar |"));
        assert_eq!(pick("a,b,ba", 6, "bar").as_deref(), Some("a,b,bar |"));
        assert_eq!(pick("-a..ba", 6, "bar").as_deref(), Some("-a..bar |"));

        // Text after the word is kept
        assert_eq!(pick("ba,c", 2, "bar").as_deref(), Some("bar|,c"));
        assert_eq!(pick("foo ba bar", 6, "bar").as_deref(), Some("foo bar |bar"));
        assert_eq!(pick("\"a fo\" x", 5, "a foo").as_deref(), Some("\"a foo\" |x"));

        // Special characters in names are escaped
        assert_eq!(pick(r"a\,ba", 5, "a,bar").as_deref(), Some(r"a\,bar |"));
        assert_eq!(pick("x a", 3, "a:b").as_deref(), Some(r"x a\:b |"));
        assert_eq!(pick(r"a\:b", 4, "a:b:c").as_deref(), Some(r"a\:b\:c |"));
        assert_eq!(pick("a,-ba", 5, "-bar").as_deref(), Some(r"a,\-bar |"));
        assert_eq!(pick("a,-ba", 5, "x-bar").as_deref(), Some(r"a,x-bar |"));

        // Quoted words complete to quoted names
        assert_eq!(pick("x \"a b\" fo", 10, "foo").as_deref(), Some("x \"a b\" foo |"));
        assert_eq!(pick("x \"long na", 10, "long name").as_deref(), Some("x \"long name\" |"));
        assert_eq!(pick("\"a,b", 4, r#"a,b"c"#).as_deref(), Some(r#""a,b\"c" |"#));
        assert_eq!(pick("-\"lo", 4, "long").as_deref(), Some("-\"long\" |"));
        assert_eq!(pick("lo\"ng n", 7, "long name").as_deref(), Some("\"long name\" |"));
        assert_eq!(pick("w\"o", 3, "wolf").as_deref(), Some("\"wolf\" |"));
        assert_eq!(pick("W\"o", 3, "wolf").as_deref(), Some("\"wolf\" |"));
        assert_eq!(pick("w\"ol", 4, "big wolf").as_deref(), Some("\"big wolf\" |"));
        assert_eq!(pick("\"a\"b", 4, "abc").as_deref(), Some("\"abc\" |"));

        // No completion for tokens, wildcards, empty words or inside ranges
        assert_eq!(pick("sort-count:0", 12, "bar"), None);
        assert_eq!(pick("fo*", 3, "bar"), None);
        assert_eq!(pick("foo ", 4, "bar"), None);
        assert_eq!(pick("a..b", 2, "bar"), None);
        assert_eq!(pick("tag:a,fo", 8, "bar"), None);
        assert_eq!(pick("-", 1, "bar"), None);
    }

    #[test]
    fn implied_names() {
        let completion = Completion::query("x fo,y", 4).unwrap();
        let implied = [SmallString::from("bar"), SmallString::from("a b")];
        let suggestion = completion.suggestion(&[SmallString::from("foo")], &implied, &SmallString::from("default"), 0);
        assert_eq!(format!("{}|{}", suggestion.head, suggestion.tail), r"x foo bar a\ b|,y");
    }

    #[test]
    fn quoted_pattern() {
        assert_eq!(Completion::query("\"long na", 8).unwrap().search_pattern(), r"*long\ na*");
        assert_eq!(Completion::query("\"lo\"", 3).unwrap().search_pattern(), "lo*");
    }
}
