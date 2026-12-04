use std::fmt;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no OpticFilm 8200i SE (USB 07b3:1825) found")]
    NotFound,
    #[error("USB: {0}")]
    Usb(String),
    #[error("scanner: {0}")]
    Device(String),
    #[error("invalid scan request: {0}")]
    InvalidRequest(String),
    /// Stopped through `Scanner::set_stop`; the carriage is parked.
    #[error("scan stopped")]
    Stopped,
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn device_err(args: fmt::Arguments) -> Error {
    Error::Device(args.to_string())
}

macro_rules! bail {
    ($($arg:tt)*) => {
        return Err($crate::error::device_err(format_args!($($arg)*)))
    };
}
pub(crate) use bail;
