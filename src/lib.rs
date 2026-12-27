//! DzGram's asynchronous Telegram client.
//!
//! Open a [`Client`] on a Tokio runtime. Authenticate a bot with
//! [`Client::start_bot`], or use [`Client::send_code`] and [`Client::sign_in`]
//! for a user. A user can transfer a document through Saved Messages:
//!
//! ```no_run
//! use dzgram::{Client, Result};
//! use std::path::Path;
//!
//! async fn round_trip(client: &Client) -> Result<()> {
//!     let message = client.send_file("me", Path::new("input.bin"), "", false).await?;
//!     let saved = message.download_with_window("output.bin", Some(1)).await?;
//!     assert!(saved);
//!     Ok(())
//! }
//! ```
//!
//! [`Client::next_message`] consumes incoming messages. Use [`Client::next_update`]
//! for the underlying update stream. Call [`Client::close`] when finished.
mod auth;
mod bots;
pub use bots::{BotInfo, BotInfoField};
mod cdn;
mod chats;
mod client;
mod contacts;
pub use contacts::PhoneContact;
mod crypto;
pub mod file_id;
mod media;
mod messages;
#[cfg(all(test, target_os = "linux"))]
mod staging;
mod storage;
pub mod tl;
mod topics;
mod wire;
pub mod telegram {
    pub use crate::tl;
}
pub use anyhow::Result;
pub use client::*;
pub use messages::*;
pub use wire::TelegramError;
