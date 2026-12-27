//! DzGram file IDs, ported from pyrogram/file_id.py and pyrogram/utils.py.
//! Copyright 2017-present Dan and 2024-present Downloader Zone (LGPL-3.0-or-later).
use crate::{Client, InputMessage, Message, Result, tl};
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
        let id = match buf.int()? {
            0 => Self::Web(buf.string()?),
            1 => Self::Photo {
                volume_id: buf.long()?,
                local_id: buf.int()?,
            },
            2 => Self::Document(buf.long()?),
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
                bytes.extend(tl::pack(url.as_bytes()));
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
    pub(crate) fn document(item: &serde_json::Value, file_type: i32) -> Result<Self> {
        Ok(Self {
            major: 4,
            minor: 30,
            file_type,
            dc_id: i32::try_from(tl::num(&item["dc_id"])?)?,
            media_id: Some(tl::num(&item["id"])?),
            access_hash: tl::num(&item["access_hash"])?,
            file_reference: tl::bytes(&item["file_reference"])?,
            url: None,
            location: Vec::new(),
        })
    }
    pub fn decode(value: &str) -> Result<Self> {
        let mut data = unpack(value)?;
        let major = data.pop().context("missing version")?;
        let minor = if major >= 4 {
            data.pop().context("missing minor version")?
        } else {
            0
        };
        let mut buf = tl::Cursor::from_slice(&data);
        let flags = buf.int()?;
        let file_type = flags & !(WEB | HAS_REFERENCE);
        ensure!(
            (0..=17).contains(&file_type),
            "unknown file_type {file_type}"
        );
        let dc_id = buf.int()?;
        let url = (flags & WEB != 0).then(|| buf.string()).transpose()?;
        let file_reference = if flags & HAS_REFERENCE != 0 {
            buf.blob()?.to_vec()
        } else {
            Vec::new()
        };
        let media_id = url.is_none().then(|| buf.long()).transpose()?;
        let access_hash = buf.long()?;
        let location = data[buf.pos()..].to_vec();
        if url.is_none() && matches!(file_type, 0..=2 | 11 | 12) {
            let _volume = buf.long()?;
            let source = if major < 4 { 0 } else { buf.int()? };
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
            data.extend(tl::pack(url.as_bytes()));
        }
        if !self.file_reference.is_empty() {
            data.extend(tl::pack(&self.file_reference));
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

    pub fn into_media(self, spoiler: bool) -> Result<serde_json::Value> {
        let id = self
            .media_id
            .context("web file ID cannot be sent as cached media")?;
        let kind = match self.file_type {
            0 | 1 => bail!("thumbnails and profile photos are download-only"),
            2 | 11 | 12 => "Photo",
            _ => "Document",
        };
        Ok(
            serde_json::json!({"_":format!("inputMedia{kind}"),"spoiler":spoiler,
            "id":{"_":format!("input{kind}"),"id":id,"access_hash":self.access_hash,"file_reference":tl::binary(&self.file_reference)}}),
        )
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
