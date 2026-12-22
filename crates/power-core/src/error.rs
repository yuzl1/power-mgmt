use std::time::Duration;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum DriverError {
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("hardware unavailable: {0}")]
    Unavailable(String),
    #[error("channel busy: {0}")]
    Busy(String),
    #[error("operation timed out after {0:?}")]
    Timeout(Duration),
    #[error("pulse rejected: requested {requested}ms exceeds max {max}ms")]
    PulseTooLong { requested: u32, max: u32 },
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("secret error: {0}")]
    Secret(String),
    #[error("remote node error: {0}")]
    Remote(String),
    #[error("node not found: {0}")]
    NodeNotFound(String),
    #[error("channel not found: {0}")]
    ChannelNotFound(u16),
    #[error("configuration mismatch: {0}")]
    ConfigMismatch(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PolicyError {
    #[error("pulse duration must be greater than zero")]
    ZeroPulse,
    #[error("pulse duration {requested}ms is below minimum {min}ms")]
    BelowMinimum { requested: u32, min: u32 },
    #[error("no pulse headroom: maximum allowed is {max}ms")]
    NoHeadroom { max: u32 },
    #[error("hold duration {requested}ms is outside allowed range {min}..={max}ms")]
    HoldOutOfRange { requested: u32, min: u32, max: u32 },
}
