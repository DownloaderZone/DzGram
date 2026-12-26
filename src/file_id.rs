//! DzGram file IDs, ported from pyrogram/file_id.py and pyrogram/utils.py.
//! Copyright 2017-present Dan and 2024-present Downloader Zone (LGPL-3.0-or-later).
use crate::{
    Client, InputMessage, Message, Result,
    telegram::tl::{self, Deserializable, Serializable},
};
use anyhow::{Context, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

const WEB: i32 = 1 << 24;
const HAS_REFERENCE: i32 = 1 << 25;
const MAX_LENGTH: usize = 65536;

fn unpack(value: &str) -> Result<Vec<u8>> {
    ensure!(value.len() <= MAX_LENGTH, "oversized file ID");
    let mut bytes = URL_SAFE_NO_PAD.decode(value)?.into_iter();
    let mut out = Vec::new();
    while let Some(byte) = bytes.next() {
        if byte == 0 {
            let count = bytes
                .next()
                .filter(|n| *n != 0)
                .context("invalid zero run")?;
            out.resize(out.len() + count as usize, 0);
        } else {
            out.push(byte);
        }
        ensure!(out.len() <= MAX_LENGTH, "oversized file ID");
    }
    Ok(out)
}

fn pack(data: &[u8]) -> String {
    let mut bytes = Vec::new();
    let mut zeros = 0u8;
    for &byte in data {
        if zeros > 0 && (byte != 0 || zeros == u8::MAX) {
            bytes.extend([0, zeros]);
            zeros = 0;
        }
        if byte == 0 {
            zeros += 1;
        } else {
            bytes.push(byte);
        }
    }
    if zeros != 0 {
        bytes.extend([0, zeros]);
    }
    URL_SAFE_NO_PAD.encode(bytes)
}

#[derive(Clone, Debug, PartialEq)]
pub enum FileUniqueId {
    Web(String),
    Photo { volume_id: i64, local_id: i32 },
    Document(i64),
}

impl FileUniqueId {
    pub fn decode(value: &str) -> Result<Self> {
        let bytes = unpack(value)?;
        let mut buf = tl::Cursor::from_slice(&bytes);
        let id = match i32::deserialize(&mut buf)? {
            0 => Self::Web(String::deserialize(&mut buf)?),
            1 => Self::Photo {
                volume_id: i64::deserialize(&mut buf)?,
                local_id: i32::deserialize(&mut buf)?,
            },
            2 => Self::Document(i64::deserialize(&mut buf)?),
            _ => bail!("unsupported unique file type"),
        };
        ensure!(buf.pos() == bytes.len(), "trailing unique file ID data");
        Ok(id)
    }

    pub fn encode(&self) -> String {
        let mut bytes = Vec::new();
        match self {
            Self::Web(url) => {
                bytes.extend(0i32.to_le_bytes());
                bytes.extend(url.to_bytes());
            }
            Self::Photo {
                volume_id,
                local_id,
            } => {
                bytes.extend(1i32.to_le_bytes());
                bytes.extend(volume_id.to_le_bytes());
                bytes.extend(local_id.to_le_bytes());
            }
            Self::Document(id) => {
                bytes.extend(2i32.to_le_bytes());
                bytes.extend(id.to_le_bytes());
            }
        }
        pack(&bytes)
    }
}

/// Telegram media references. Preserve version-specific location data on re-encoding.
pub struct FileId {
    pub major: u8,
    pub minor: u8,
    pub file_type: i32,
    pub dc_id: i32,
    pub media_id: Option<i64>,
    pub access_hash: i64,
    pub file_reference: Vec<u8>,
    pub url: Option<String>,
    location: Vec<u8>,
}

impl FileId {
    pub fn decode(value: &str) -> Result<Self> {
        let mut data = unpack(value)?;
        let major = data.pop().context("missing version")?;
        let minor = if major >= 4 {
            data.pop().context("missing minor version")?
        } else {
            0
        };
        let mut buf = tl::Cursor::from_slice(&data);
        let flags = i32::deserialize(&mut buf)?;
        let file_type = flags & !(WEB | HAS_REFERENCE);
        ensure!(
            (0..=17).contains(&file_type),
            "unknown file_type {file_type}"
        );
        let dc_id = i32::deserialize(&mut buf)?;
        let url = (flags & WEB != 0)
            .then(|| String::deserialize(&mut buf))
            .transpose()?;
        let file_reference = if flags & HAS_REFERENCE != 0 {
            Vec::<u8>::deserialize(&mut buf)?
        } else {
            Vec::new()
        };
        let media_id = url
            .is_none()
            .then(|| i64::deserialize(&mut buf))
            .transpose()?;
        let access_hash = i64::deserialize(&mut buf)?;
        let location = data[buf.pos()..].to_vec();
        if url.is_none() && matches!(file_type, 0..=2 | 11 | 12) {
            let _volume = i64::deserialize(&mut buf)?;
            let source = if major < 4 {
                0
            } else {
                i32::deserialize(&mut buf)?
            };
            let required = match source {
                0 | 1 => 12,
                2..=4 => 20,
                _ => bail!("unknown thumbnail_source {source}"),
            };
            ensure!(
                data.len() >= buf.pos() + required,
                "truncated photo location"
            );
        }
        Ok(Self {
            major,
            minor,
            file_type,
            dc_id,
            media_id,
            access_hash,
            file_reference,
            url,
            location,
        })
    }

    pub fn encode(&self) -> String {
        let mut flags = self.file_type;
        if self.url.is_some() {
            flags |= WEB;
        }
        if !self.file_reference.is_empty() {
            flags |= HAS_REFERENCE;
        }
        let mut data = flags.to_le_bytes().to_vec();
        data.extend(self.dc_id.to_le_bytes());
        if let Some(url) = &self.url {
            data.extend(url.to_bytes());
        }
        if !self.file_reference.is_empty() {
            data.extend(self.file_reference.to_bytes());
        }
        if let Some(id) = self.media_id {
            data.extend(id.to_le_bytes());
        }
        data.extend(self.access_hash.to_le_bytes());
        data.extend(&self.location);
        if self.major >= 4 {
            data.push(self.minor);
        }
        data.push(self.major);
        pack(&data)
    }

    pub fn into_media(self, spoiler: bool) -> Result<tl::enums::InputMedia> {
        let id = self
            .media_id
            .context("web file ID cannot be sent as cached media")?;
        let access_hash = self.access_hash;
        let file_reference = self.file_reference;
        match self.file_type {
            0 | 1 => bail!("thumbnails and profile photos are download-only"),
            2 | 11 | 12 => Ok(tl::types::InputMediaPhoto {
                id: tl::types::InputPhoto {
                    id,
                    access_hash,
                    file_reference,
                }
                .into(),
                spoiler,
                live_photo: false,
                ttl_seconds: None,
                video: None,
            }
            .into()),
            _ => Ok(tl::types::InputMediaDocument {
                id: tl::types::InputDocument {
                    id,
                    access_hash,
                    file_reference,
                }
                .into(),
                spoiler,
                video_cover: None,
                video_timestamp: None,
                ttl_seconds: None,
                query: None,
            }
            .into()),
        }
    }
}

impl Client {
    pub async fn send_cached_media(
        &self,
        chat: &str,
        file_id: &str,
        caption: &str,
        spoiler: bool,
    ) -> Result<Message> {
        let media = FileId::decode(file_id)?.into_media(spoiler)?;
        self.send_message(chat, InputMessage::new().text(caption).media(media))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_and_current_file_ids() -> Result<()> {
        for value in [
            "BQADBAADQNKSZqjl5DcROGn_eu5JtgAEAgAEAg",
            "BQACAgIAAx0CAAGgr9AAAgmPX7b4UxbjNoFEO_L0I4s6wrXNJA8AAgQAA4GkuUm9FFvIaOhXWR4E",
            "AgACAgIAAx0CAAGgr9AAAgmZX7b7IPLRl8NcV3EJkzHwI1gwT-oAAq2nMRuBpLlJPJY-URZfhTkgfeqKEAADAQADAgADbQADAZ8BAAEeBA",
        ] {
            let file = FileId::decode(value)?;
            assert_eq!(file.encode(), value);
            file.into_media(false)?;
        }
        for value in ["AgADBAADgaS5SQ", "AQADIH3qihAAA_-eAQAB"] {
            assert_eq!(FileUniqueId::decode(value)?.encode(), value);
        }
        let profile = FileId::decode("AQADAgATIH3qihAAAwIAA3t3-P______AAjhngEAAR4E")?;
        assert!(profile.into_media(false).is_err());
        assert_eq!(unpack(&pack(&[0; 600]))?, vec![0; 600]);
        Ok(())
    }
}
