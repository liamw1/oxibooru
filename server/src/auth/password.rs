use crate::config::Config;
use crate::string::SecretString;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{Error, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Params, Version};
use argon2::{Argon2, Error as ArgonError};

/// Takes a plaintext `password` and hashes it using a cryptographically secure,
/// memory-hard hash: Argon2id. A randomly generated `salt` is mixed in with the
/// hash to protect against rainbow table attacks.
pub fn hash_password(config: &Config, password: &SecretString) -> Result<(SecretString, SaltString), Error> {
    let salt = SaltString::generate(&mut OsRng);
    let argon_context = create_argon_context(config)?;
    let password_hash = argon_context.hash_password(password.as_bytes(), &salt)?;
    Ok((SecretString::from(password_hash.to_string()), salt))
}

pub fn verify_login(config: &Config, password_hash: Option<&str>, password: &str) -> bool {
    // Hash against a dummy when the user doesn't exist so response timing doesn't reveal valid usernames
    let is_valid = is_valid_password(config, password_hash.unwrap_or(DUMMY_HASH), password).is_ok();
    is_valid && password_hash.is_some()
}

const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$ZHVtbXlzYWx0$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

fn create_argon_context(config: &Config) -> Result<Argon2<'_>, ArgonError> {
    Argon2::new_with_secret(
        config.password_secret.as_bytes(),
        Algorithm::default(),
        Version::default(),
        Params::default(),
    )
}

/// Returns [`Ok`] if the given `password_hash` and `password` match.
fn is_valid_password(config: &Config, password_hash: &str, password: &str) -> Result<(), Error> {
    let argon_context = create_argon_context(config)?;
    PasswordHash::new(password_hash)
        .and_then(|parsed_hash| argon_context.verify_password(password.as_bytes(), &parsed_hash))
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::config;
    use crate::test::*;

    #[test]
    fn hash_password() {
        let test_config = config::test_config(None);
        assert!(is_valid_password(&test_config, TEST_HASH, TEST_PASSWORD).is_ok());
        assert!(is_valid_password(&test_config, TEST_HASH, "wrong_password").is_err());
    }

    #[test]
    fn dummy_hash_matches_current_params() {
        let hash = PasswordHash::new(DUMMY_HASH).unwrap();
        assert_eq!(hash.algorithm, Algorithm::default().ident());
        assert_eq!(hash.version, Some(Version::default().into()));

        let (params, default_params) = (Params::try_from(&hash).unwrap(), Params::default());
        assert_eq!(params.m_cost(), default_params.m_cost());
        assert_eq!(params.t_cost(), default_params.t_cost());
        assert_eq!(params.p_cost(), default_params.p_cost());
        assert_eq!(params.output_len(), Some(default_params.output_len().unwrap_or(Params::DEFAULT_OUTPUT_LEN)));

        // A malformed dummy would fail fast instead of doing the full hash computation
        let test_config = config::test_config(None);
        assert!(matches!(is_valid_password(&test_config, DUMMY_HASH, TEST_PASSWORD), Err(Error::Password)));
        assert!(!verify_login(&test_config, None, TEST_PASSWORD));
    }
}
