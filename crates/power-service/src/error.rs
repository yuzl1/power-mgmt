use power_core::DriverError;
use power_store::StoreError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ServiceError {
    #[error("invalid request: {0}")]
    BadRequest(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("busy: {0}")]
    Busy(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("operation timed out: {0}")]
    Timeout(String),
    #[error("driver error: {0}")]
    Driver(#[from] DriverError),
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("internal error: {0}")]
    Internal(String),
}

impl ServiceError {
    pub fn status_code(&self) -> u16 {
        match self {
            ServiceError::BadRequest(_) => 400,
            ServiceError::Forbidden(_) => 403,
            ServiceError::NotFound(_) => 404,
            ServiceError::Conflict(_) | ServiceError::Busy(_) => 409,
            ServiceError::Timeout(_) => 504,
            ServiceError::Driver(err) => match err {
                DriverError::InvalidConfig(_) => 400,
                DriverError::Busy(_) => 409,
                DriverError::NodeNotFound(_) | DriverError::ChannelNotFound(_) => 404,
                DriverError::Timeout(_) => 504,
                DriverError::Unsupported(_) => 422,
                _ => 502,
            },
            ServiceError::Store(err) => match err {
                StoreError::NotFound(_) => 404,
                StoreError::Conflict(_) => 409,
                StoreError::Validation(_) => 400,
                _ => 500,
            },
            ServiceError::Internal(_) => 500,
        }
    }
}
