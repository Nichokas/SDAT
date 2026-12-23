//! TIDAL API models: the legacy v1/v2 JSON models and the JSON:API (`openapi`) models.

pub mod client;
mod device_link;
pub mod legacy;
pub mod openapi;

pub use client::*;
pub(crate) use device_link::{DEVICE_CODE_GRANT, poll_device_code};
