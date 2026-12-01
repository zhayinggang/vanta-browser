#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, uniffi::Error)]
#[repr(i32)]
pub enum SdkError {
    #[error("NetworkOffline")]
    NetworkOffline = 1,
    #[error("HttpTimeout")]
    HttpTimeout = 2,
    #[error("Unauthorized")]
    Unauthorized = 3,
    #[error("RefreshTokenRevoked")]
    RefreshTokenRevoked = 4,
    #[error("VersionConflict")]
    VersionConflict = 5,
    #[error("StorageIoError")]
    StorageIoError = 6,
    #[error("CryptoError")]
    CryptoError = 7,
    #[error("InvalidArgument")]
    InvalidArgument = 8,
    #[error("NotReady")]
    NotReady = 9,
    #[error("Closed")]
    Closed = 10,
    #[error("Internal")]
    Internal = 11,
    #[error("SnapshotRequired")]
    SnapshotRequired = 12,
    #[error("InvalidTree")]
    InvalidTree = 13,
    #[error("Unavailable")]
    Unavailable = 14,
    #[error("Forbidden")]
    Forbidden = 15,
    #[error("NotFound")]
    NotFound = 16,
    #[error("AlreadyExists")]
    AlreadyExists = 17,
}

impl From<rusqlite::Error> for SdkError {
    fn from(_: rusqlite::Error) -> Self {
        Self::StorageIoError
    }
}
