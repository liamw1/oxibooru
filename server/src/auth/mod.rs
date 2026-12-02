use crate::model::enums::UserRank;

pub mod header;
pub mod password;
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
