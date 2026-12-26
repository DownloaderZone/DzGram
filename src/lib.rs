//! DzGram's asynchronous Telegram client.
mod auth;
mod client;
mod crypto;
pub mod file_id;
mod media;
mod messages;
mod storage;
pub mod tl;
mod wire;
pub mod telegram {
    pub use crate::tl;
}
pub use anyhow::Result;
pub use client::*;
pub use messages::*;
