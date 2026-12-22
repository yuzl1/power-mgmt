use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Database(sqlx::Error),
    #[error("database migration error: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
    #[error("crypto error: {0}")]
    Crypto(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("validation error: {0}")]
    Validation(String),
    #[error("secret error: {0}")]
    Secret(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<sqlx::Error> for StoreError {
    fn from(value: sqlx::Error) -> Self {
        match &value {
            sqlx::Error::Database(db) => {
                let message = db.message();
                if message.contains("UNIQUE constraint failed") {
                    StoreError::Conflict(message.to_string())
                } else if message.contains("FOREIGN KEY constraint failed") {
                    StoreError::Conflict("referenced by another record".into())
                } else {
                    StoreError::Database(value)
                }
            }
            sqlx::Error::RowNotFound => StoreError::NotFound("row not found".into()),
            _ => StoreError::Database(value),
        }
    }
}
