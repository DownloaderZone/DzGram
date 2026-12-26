use crate::{Client, InputMessage, Message, Result, tl::*, wire::random_id};
use anyhow::{Context, ensure};
use md5::{Digest, Md5};
use serde_json::{Value as V, json};
use std::path::Path;
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncWriteExt},
};

const PART: usize = 512 * 1024;
impl Client {
    pub async fn send_file(
        &self,
        chat: &str,
        path: &Path,
        caption: &str,
        photo: bool,
    ) -> Result<Message> {
        let peer = self.resolve_peer(chat).await?;
        let mut f = File::open(path).await?;
        let size = usize::try_from(f.metadata().await?.len())?;
        let parts = size.div_ceil(PART);
        ensure!((1..=8000).contains(&parts), "empty or oversized file");
        let big = size > 10 * 1024 * 1024;
        let id = random_id();
        let mut hash = Md5::new();
        let mut buf = vec![0u8; PART];
        for part in 0..parts {
            let data = &mut buf[..PART.min(size - part * PART)];
            f.read_exact(data).await?;
            if !big {
                hash.update(&*data);
            }
            let query = json!({"_":if big{"upload.saveBigFilePart"}else{"upload.saveFilePart"},
                "file_id":id,"file_part":part,"file_total_parts":parts,"bytes":binary(data)});
            ensure!(self.invoke(&query).await? == true, "file part rejected");
        }
        let name = path
            .file_name()
            .context("missing file name")?
            .to_string_lossy();
        let file = json!({"_":if big{"inputFileBig"}else{"inputFile"},"id":id,"parts":parts,"name":name,"md5_checksum":format!("{:x}",hash.finalize())});
        let media = if photo {
            json!({"_":"inputMediaUploadedPhoto","file":file})
        } else {
            json!({"_":"inputMediaUploadedDocument","file":file,"mime_type":"application/octet-stream","attributes":[{"_":"documentAttributeFilename","file_name":name}]})
        };
        self.send(peer, InputMessage::new().text(caption).media(media))
            .await
    }
    async fn download_part(&self, dc: i32, query: &V) -> Result<V> {
        match self.rpc_at(dc, query).await {
            Err(e)
                if dc != self.home() && e.to_string().starts_with("401 AUTH_KEY_UNREGISTERED") =>
            {
                let auth = self
                    .invoke(&json!({"_":"auth.exportAuthorization","dc_id":dc}))
                    .await?;
                self.rpc_at(
                    dc,
                    &json!({"_":"auth.importAuthorization","id":auth["id"],"bytes":auth["bytes"]}),
                )
                .await?;
                self.rpc_at(dc, query).await
            }
            result => result,
        }
    }
}
impl Message {
    pub async fn download_media(&self, path: impl AsRef<Path>) -> Result<bool> {
        let Some(media) = self.media() else {
            return Ok(false);
        };
        let (item, location, thumb) = if kind(&media["document"]) == "document" {
            (&media["document"], "inputDocumentFileLocation", "")
        } else if kind(&media["photo"]) == "photo" {
            let photo = &media["photo"];
            let Some(size) = list(&photo["sizes"]).iter().rev().find(|s| {
                matches!(
                    kind(s),
                    "photoSize" | "photoSizeProgressive" | "photoCachedSize"
                )
            }) else {
                return Ok(false);
            };
            (
                photo,
                "inputPhotoFileLocation",
                size["type"].as_str().context("missing photo size")?,
            )
        } else {
            return Ok(false);
        };
        let dc = i32::try_from(num(&item["dc_id"])?)?;
        let location = json!({"_":location,"id":item["id"],"access_hash":item["access_hash"],"file_reference":item["file_reference"],"thumb_size":thumb});
        let path = std::path::absolute(path)?;
        let (f, temp) =
            tempfile::NamedTempFile::new_in(path.parent().context("missing parent directory")?)?
                .into_parts();
        let mut file = File::from_std(f);
        let mut offset = 0u64;
        loop {
            let r = self
                .client
                .download_part(
                    dc,
                    &json!({"_":"upload.getFile","location":location,"offset":offset,"limit":PART}),
                )
                .await?;
            ensure!(
                kind(&r) == "upload.file",
                "unsupported download response {}",
                kind(&r)
            );
            let chunk = bytes(&r["bytes"])?;
            ensure!(chunk.len() <= PART, "oversized file part");
            file.write_all(&chunk).await?;
            offset += chunk.len() as u64;
            if chunk.len() < PART || item["size"] == offset {
                break;
            }
        }
        ensure!(
            item["size"].as_u64().is_none_or(|n| n == offset),
            "incomplete download"
        );
        file.flush().await?;
        drop(file);
        temp.persist(path)?;
        Ok(true)
    }
}
