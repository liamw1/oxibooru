use crate::content::hash::Checksum;
use crate::model::enums::UserRank;
use argon2::password_hash::rand_core::{OsRng, RngCore};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

pub mod header;
pub mod password;
pub mod password_reset;
pub mod session;

#[derive(Clone, Copy)]
pub struct Client {
    pub id: Option<i64>,
    pub rank: UserRank,
}

impl Client {
    pub fn new(id: Option<i64>, rank: UserRank) -> Self {
        Self { id, rank }
    }

    pub fn anon() -> Self {
        Self {
            id: None,
            rank: UserRank::Anonymous,
        }
    }

    pub fn is_anon(&self) -> bool {
        self.id.is_none()
    }
}

pub fn random_token<const N: usize>() -> String {
    let mut bytes = [0; N];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn hash_token(token: &str) -> Checksum {
    Checksum::from(blake3::hash(token.as_bytes()))
}
