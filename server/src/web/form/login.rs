use crate::string::{SecretString, SmallString};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct LoginForm {
    pub name: SmallString,
    pub password: SecretString,
    #[serde(default)]
    pub remember_user: bool,
    pub next: Option<String>,
}

#[derive(Deserialize)]
pub struct RegistrationForm {
    pub name: SmallString,
    pub password: SecretString,
    #[serde(default)]
    pub email: String,
}

#[derive(Deserialize)]
pub struct LoginParams {
    pub next: Option<String>,
}

pub fn redirect_target(next: Option<&str>) -> &str {
    next.filter(|next| {
        next.starts_with('/')
            && !next.starts_with("//")
            && !next.chars().any(|c| c == '\\' || c.is_control() || c.is_whitespace())
    })
    .unwrap_or("/")
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn redirect_target_rejects_offsite() {
        assert_eq!(redirect_target(Some("/post/5?query=tag")), "/post/5?query=tag");

        assert_eq!(redirect_target(None), "/");
        assert_eq!(redirect_target(Some("")), "/");
        assert_eq!(redirect_target(Some("/")), "/");

        assert_eq!(redirect_target(Some("posts")), "/");
        assert_eq!(redirect_target(Some("http:/evil.example")), "/");
        assert_eq!(redirect_target(Some("https:evil.example")), "/");
        assert_eq!(redirect_target(Some("https://evil.example")), "/");

        assert_eq!(redirect_target(Some("//evil.example")), "/");
        assert_eq!(redirect_target(Some(" //evil.example")), "/");
        assert_eq!(redirect_target(Some("///evil.example")), "/");
        assert_eq!(redirect_target(Some("\\/evil.example")), "/");
        assert_eq!(redirect_target(Some("\t//evil.example")), "/");

        assert_eq!(redirect_target(Some("/ /evil.example")), "/");
        assert_eq!(redirect_target(Some("/\\evil.example")), "/");
        assert_eq!(redirect_target(Some("/\t/evil.example")), "/");
        assert_eq!(redirect_target(Some("/\n/evil.example")), "/");
        assert_eq!(redirect_target(Some("/\\/evil.example")), "/");
        assert_eq!(redirect_target(Some("/\r/evil.example")), "/");
        assert_eq!(redirect_target(Some("/\r\n/evil.example")), "/");
        assert_eq!(redirect_target(Some("/\0/evil.example")), "/");
        assert_eq!(redirect_target(Some("/\u{1F}/evil.example")), "/");
        assert_eq!(redirect_target(Some("/\u{85}/evil.example")), "/");
        assert_eq!(redirect_target(Some("/\u{A0}/evil.example")), "/");
        assert_eq!(redirect_target(Some("/\u{2028}/evil.example")), "/");
        assert_eq!(redirect_target(Some("/\u{3000}/evil.example")), "/");

        assert_eq!(redirect_target(Some("javascript:alert(1)")), "/");
    }
}
