use crate::auth;
use crate::model::user::NewPasswordReset;
use crate::schema::password_reset;
use crate::time::DateTime;
use diesel::dsl::exists;
use diesel::{ExpressionMethods, Insertable, OptionalExtension, PgConnection, QueryDsl, QueryResult, RunQueryDsl};
use time::Duration;

pub const LIFETIME: Duration = Duration::hours(1);

pub fn create_token(conn: &mut PgConnection, user_id: i64) -> QueryResult<Option<String>> {
    delete_expired(conn)?;
    let recent_token = password_reset::table
        .filter(password_reset::user_id.eq(user_id))
        .filter(password_reset::creation_time.gt(DateTime::now() - REQUEST_COOLDOWN));
    if diesel::select(exists(recent_token)).get_result(conn)? {
        return Ok(None);
    }
    diesel::delete(password_reset::table.filter(password_reset::user_id.eq(user_id))).execute(conn)?;

    let token = auth::random_token::<32>();
    NewPasswordReset {
        id: auth::hash_token(&token),
        user_id,
    }
    .insert_into(password_reset::table)
    .execute(conn)?;
    Ok(Some(token))
}

pub fn is_valid(conn: &mut PgConnection, token: &str) -> QueryResult<bool> {
    let valid_token = password_reset::table
        .find(auth::hash_token(token))
        .filter(password_reset::creation_time.gt(DateTime::now() - LIFETIME));
    diesel::select(exists(valid_token)).first(conn)
}

/// Deletes the token and returns the id of the user it belongs to, or [`None`] if the token is invalid.
pub fn consume(conn: &mut PgConnection, token: &str) -> QueryResult<Option<i64>> {
    let hashed_token = auth::hash_token(token);
    let user_id = diesel::delete(password_reset::table.find(hashed_token))
        .filter(password_reset::creation_time.gt(DateTime::now() - LIFETIME))
        .returning(password_reset::user_id)
        .get_result(conn)
        .optional()?;

    if let Some(user_id) = user_id {
        diesel::delete(password_reset::table.filter(password_reset::user_id.eq(user_id))).execute(conn)?;
    }
    Ok(user_id)
}

const REQUEST_COOLDOWN: Duration = Duration::minutes(5);

fn delete_expired(conn: &mut PgConnection) -> QueryResult<()> {
    diesel::delete(password_reset::table.filter(password_reset::creation_time.le(DateTime::now() - LIFETIME)))
        .execute(conn)?;
    Ok(())
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::schema::user;
    use crate::test::*;
    use diesel::Connection;
    use serial_test::parallel;

    fn user_id(conn: &mut PgConnection) -> QueryResult<i64> {
        user::table
            .select(user::id)
            .filter(user::name.eq("regular_user"))
            .first(conn)
    }

    fn backdate(conn: &mut PgConnection, token: &str, age: Duration) -> QueryResult<()> {
        diesel::update(password_reset::table.find(auth::hash_token(token)))
            .set(password_reset::creation_time.eq(DateTime::now() - age))
            .execute(conn)?;
        Ok(())
    }

    #[test]
    #[parallel]
    fn token_is_single_use() {
        get_connection()
            .unwrap()
            .test_transaction::<_, diesel::result::Error, _>(|conn| {
                let user_id = user_id(conn)?;
                let token = create_token(conn, user_id)?.expect("First request should issue a token");
                assert!(is_valid(conn, &token)?);
                assert_eq!(consume(conn, &token)?, Some(user_id));

                assert!(!is_valid(conn, &token)?);
                assert_eq!(consume(conn, &token)?, None);
                Ok(())
            });
    }

    #[test]
    #[parallel]
    fn new_token_replaces_old() {
        get_connection()
            .unwrap()
            .test_transaction::<_, diesel::result::Error, _>(|conn| {
                let user_id = user_id(conn)?;
                let old_token = create_token(conn, user_id)?.expect("First request should issue a token");
                backdate(conn, &old_token, REQUEST_COOLDOWN)?;
                let new_token = create_token(conn, user_id)?.expect("Request after cooldown should issue a token");
                assert!(!is_valid(conn, &old_token)?);
                assert!(is_valid(conn, &new_token)?);
                Ok(())
            });
    }

    #[test]
    #[parallel]
    fn requests_within_cooldown_ignored() {
        get_connection()
            .unwrap()
            .test_transaction::<_, diesel::result::Error, _>(|conn| {
                let user_id = user_id(conn)?;
                let token = create_token(conn, user_id)?.expect("First request should issue a token");
                assert_eq!(create_token(conn, user_id)?, None);
                assert!(is_valid(conn, &token)?, "Ignored request should not invalidate existing token");
                Ok(())
            });
    }

    #[test]
    #[parallel]
    fn expired_and_unknown_tokens_rejected() {
        get_connection()
            .unwrap()
            .test_transaction::<_, diesel::result::Error, _>(|conn| {
                let user_id = user_id(conn)?;
                let token = create_token(conn, user_id)?.expect("First request should issue a token");
                backdate(conn, &token, LIFETIME)?;
                assert!(!is_valid(conn, &token)?);
                assert_eq!(consume(conn, &token)?, None);

                assert!(!is_valid(conn, "not_a_token")?);
                assert_eq!(consume(conn, "not_a_token")?, None);
                Ok(())
            });
    }
}
