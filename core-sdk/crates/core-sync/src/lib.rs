mod auth;
mod bookmark;
mod client;
mod error;
mod extensions;
mod ffi;
mod lifecycle;
pub mod modules;
mod profile;
pub mod rank;
pub mod store;
mod sync;
mod transport;
pub mod types;

pub use client::{init, init_with_root_certificate, CoreClient};
pub use error::SdkError;
pub use modules::*;
pub use types::*;

uniffi::setup_scaffolding!();
