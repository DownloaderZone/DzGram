use crate::{Client, InputMessage, Message, Result, tl::*, wire::random_id};
use anyhow::{Context, ensure};
use md5::{Digest, Md5};
use serde_json::json;
use std::{collections::VecDeque, io::SeekFrom, path::Path};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
};

const PART: usize = 512 * 1024;
const MAX_DOWNLOAD: u64 = 1 << 32;

// Reserve the TL header, then read straight into the request's payload.
fn upload_request(id: i64, part: usize, total: usize, big: bool, len: usize) -> (Vec<u8>, usize) {
    let mut out = Vec::with_capacity(len + 28);
    let tag = if big { 0xde7b673du32 } else { 0xb304a621 };
    out.extend(tag.to_le_bytes());
    out.extend(id.to_le_bytes());
    out.extend((part as i32).to_le_bytes());
    if big {
        out.extend((total as i32).to_le_bytes())
    }
    if len < 254 {
        out.push(len as u8)
    } else {
        out.extend(((len as u32) << 8 | 254).to_le_bytes())
    }
    let start = out.len();
    out.resize((start + len).next_multiple_of(4), 0);
    (out, start)
}
fn download_request(location: &[u8], offset: u64, limit: usize, cdn: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(location.len() + 20);
    out.extend(0xbe5335beu32.to_le_bytes());
    out.extend((if cdn { 2i32 } else { 0 }).to_le_bytes());
    out.extend(location);
    out.extend(offset.to_le_bytes());
    out.extend((limit as i32).to_le_bytes());
    out
}
fn payload(response: &[u8]) -> Result<&[u8]> {
    let mut c = Cursor::from_slice(response);
    let tag = c.int()? as u32;
    ensure!(
        tag == 0x096a18d5,
        "unsupported download response {}",
        name_for_id(tag)
    );
    ensure!(
        name_for_id(c.int()? as u32).starts_with("storage.file"),
        "invalid file type"
    );
    c.int()?; // mtime
    let data = c.blob()?;
    ensure!(
        data.len() <= 2 * PART && c.rest().is_empty(),
        "invalid file part"
    );
    Ok(data)
}
type Reply = tokio::sync::oneshot::Receiver<Result<Vec<u8>>>;

// A single burst may produce several FLOOD_WAIT replies. Collect the entire
// outstanding window before waiting, keeping successful responses in order.
enum Chunk {
    Pending(Reply),
    Ready(Result<Vec<u8>>),
    Retry,
}
impl Chunk {
    async fn receive(self) -> Result<Vec<u8>> {
        match self {
            Self::Pending(reply) => reply.await.context("download interrupted")?,
            Self::Ready(result) => result,
            Self::Retry => unreachable!("retry must be submitted before reading"),
        }
    }
}
pub(crate) fn flood_wait_seconds(e: &anyhow::Error) -> Option<u64> {
    // Transport-level rate limits carry no retry interval.
    if matches!(
        e.downcast_ref::<crate::TelegramError>(),
        Some(crate::TelegramError::Transport(-429))
    ) {
        return Some(30);
    }
    let (420, text) = crate::wire::rpc(e)? else {
        return None;
    };
    text.strip_prefix("FLOOD_WAIT_")?
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
}
fn flood_wait(e: &anyhow::Error) -> Option<u64> {
    flood_wait_seconds(e).filter(|n| *n <= 30)
}
fn part_delay(error: &anyhow::Error, attempts: u8) -> Option<u64> {
    flood_wait(error).or_else(|| crate::wire::transient(error).then(|| 1 << attempts.min(2)))
}
fn uploaded(reply: Result<Vec<u8>>) -> Result<()> {
    ensure!(reply? == 0x997275b5u32.to_le_bytes(), "file part rejected");
    Ok(())
}
struct Upload {
    part: usize,
    attempts: u8,
    lane: usize,
    reply: Reply,
}
// Refill the first socket that finishes. A slow connection opening or a
// delayed acknowledgement must not hold back all other uploads.
async fn completed(pending: &mut VecDeque<Upload>) -> (Upload, Result<()>) {
    use std::{future::poll_fn, pin::Pin, task::Poll};
    poll_fn(|cx| {
        for (index, request) in pending.iter_mut().enumerate() {
            if let Poll::Ready(reply) = Pin::new(&mut request.reply).poll(cx) {
                let result = reply.context("upload interrupted").and_then(uploaded);
                return Poll::Ready((pending.remove(index).unwrap(), result));
            }
        }
        Poll::Pending
    })
    .await
}
impl Client {
    /// Upload a file in 512 KiB parts and send it as a document or photo.
    /// Files over 10 MiB use Telegram's large-file upload method.
    pub async fn send_file(
        &self,
        chat: &str,
        path: &Path,
        caption: &str,
        photo: bool,
    ) -> Result<Message> {
        let peer = self.resolve_peer(chat).await?;
        let file = self.save_file(path).await?;
        let media = if photo {
            json!({"_":"inputMediaUploadedPhoto","file":file})
        } else {
            json!({"_":"inputMediaUploadedDocument","file":file,"mime_type":"application/octet-stream","attributes":[{"_":"documentAttributeFilename","file_name":file["name"]}]})
        };
        self.send(peer, InputMessage::new().text(caption).media(media))
            .await
    }
    /// Upload without sending a message. Returns an InputFile or InputFileBig.
    pub async fn save_file(&self, path: &Path) -> Result<serde_json::Value> {
        let (_permit, mut window) = self.transfer().await?;
        let mut f = File::open(path).await?;
        let size = usize::try_from(f.metadata().await?.len())?;
        let parts = size.div_ceil(PART);
        ensure!((1..=8000).contains(&parts), "empty or oversized file");
        let big = size > 10 * 1024 * 1024;
        let id = random_id();
        let mut hash = Md5::new();
        let mut pending = VecDeque::with_capacity(window);
        let links = self.media_links(self.home(), size as u64, window)?;
        let mut next = 0;
        let mut available = None;
        let mut retry = VecDeque::new();
        let mut position = 0;
        while next < parts || !retry.is_empty() || !pending.is_empty() {
            while pending.len() < window && (!retry.is_empty() || next < parts) {
                let (part, attempts) = retry.pop_front().unwrap_or_else(|| {
                    next += 1;
                    (next - 1, 0)
                });
                let offset = part * PART;
                if position != offset {
                    f.seek(SeekFrom::Start(offset as u64)).await?;
                }
                let len = PART.min(size - offset);
                let (mut buf, start) = upload_request(id, part, parts, big, len);
                let data = &mut buf[start..start + len];
                f.read_exact(data).await?;
                position = offset + len;
                if !big && attempts == 0 {
                    hash.update(&*data);
                }
                let lane = available.take().unwrap_or(part % window.min(links.len()));
                let reply = links[lane].enqueue(buf).await?;
                pending.push_back(Upload {
                    part,
                    attempts,
                    lane,
                    reply,
                });
            }
            let mut wait = 0;
            // On a rate limit, finish collecting this burst before resubmitting
            // missing file parts. Never automatically repeat messages.sendMedia.
            while !pending.is_empty() {
                let (request, result) = completed(&mut pending).await;
                if let Err(err) = result {
                    let delay = part_delay(&err, request.attempts)
                        .filter(|_| request.attempts < 3)
                        .ok_or(err)?;
                    wait = wait.max(delay);
                    retry.push_back((request.part, request.attempts + 1));
                } else if wait == 0 {
                    available = Some(request.lane);
                    break;
                }
            }
            if wait > 0 {
                window = (window / 2).max(1);
                self.wait_for_transfer(wait).await?;
            }
        }
        let name = path
            .file_name()
            .context("missing file name")?
            .to_string_lossy();
        Ok(if big {
            json!({"_":"inputFileBig","id":id,"parts":parts,"name":name})
        } else {
            json!({"_":"inputFile","id":id,"parts":parts,"name":name,"md5_checksum":format!("{:x}",hash.finalize())})
        })
    }
    /// Read one aligned MiB directly from the origin datacenter.
    pub async fn stream_part(
        &self,
        dc: i32,
        location: serde_json::Value,
        index: u32,
    ) -> Result<Vec<u8>> {
        ensure!((1..=5).contains(&dc) && index < 4096, "invalid file range");
        ensure!(
            matches!(
                kind(&location),
                "inputDocumentFileLocation" | "inputPhotoFileLocation"
            ),
            "invalid file location"
        );
        let (_permit, _) = self.transfer().await?;
        let location = request(&location)?;
        let response = self
            .remote_part(dc, &location, u64::from(index) << 20, 1 << 20, false)
            .await?;
        let data = payload(&response)?;
        ensure!(data.len() <= 1 << 20, "oversized file part");
        Ok(data.to_vec())
    }
    async fn remote_part(
        &self,
        dc: i32,
        location: &[u8],
        offset: u64,
        limit: usize,
        cdn: bool,
    ) -> Result<Vec<u8>> {
        let link = self.link(dc)?;
        match link
            .invoke(download_request(location, offset, limit, cdn))
            .await
        {
            Err(e)
                if dc != self.home()
                    && crate::wire::rpc(&e) == Some((401, "AUTH_KEY_UNREGISTERED")) =>
            {
                let auth = self
                    .invoke(&json!({"_":"auth.exportAuthorization","dc_id":dc}))
                    .await?;
                self.rpc_at(
                    dc,
                    &json!({"_":"auth.importAuthorization","id":auth["id"],"bytes":auth["bytes"]}),
                )
                .await?;
                link.invoke(download_request(location, offset, limit, cdn))
                    .await
            }
            result => result,
        }
    }
}
impl Message {
    /// Download a photo or document, returning `false` for unsupported media.
    /// The destination is replaced only after the transfer completes.
    pub async fn download_media(&self, path: impl AsRef<Path>) -> Result<bool> {
        self.download_with_window(path, None).await
    }
    /// Override download concurrency (1–16) independently of uploads for this file.
    /// `None` uses the client window. Unknown-size files use one request at a time.
    pub async fn download_with_window(
        &self,
        path: impl AsRef<Path>,
        download_window: Option<usize>,
    ) -> Result<bool> {
        tokio::time::timeout(
            std::time::Duration::from_secs(86400),
            self.download_inner(path.as_ref(), download_window),
        )
        .await
        .context("download deadline exceeded")?
    }
    async fn download_inner(&self, path: &Path, download_window: Option<usize>) -> Result<bool> {
        ensure!(
            download_window.is_none_or(|n| (1..=16).contains(&n)),
            "download_window must be between 1 and 16"
        );
        let Some(media) = self.media() else {
            return Ok(false);
        };
        let (item, location, thumb, expected) = if kind(&media["document"]) == "document" {
            (
                &media["document"],
                "inputDocumentFileLocation",
                "",
                media["document"]["size"].as_u64(),
            )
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
                size["size"]
                    .as_u64()
                    .or_else(|| list(&size["sizes"]).last()?.as_u64()),
            )
        } else {
            return Ok(false);
        };
        ensure!(
            expected.is_none_or(|size| size <= MAX_DOWNLOAD),
            "download exceeds 4 GiB"
        );
        let dc = i32::try_from(num(&item["dc_id"])?)?;
        let location = json!({"_":location,"id":item["id"],"access_hash":item["access_hash"],"file_reference":item["file_reference"],"thumb_size":thumb});
        let location = encode(&location)?;
        let (_permit, window) = self.client.transfer().await?;
        let path = std::path::absolute(path)?;
        let (f, temp) =
            tempfile::NamedTempFile::new_in(path.parent().context("missing parent directory")?)?
                .into_parts();
        let mut file = File::from_std(f);
        // Establish authorization on a secondary DC before queuing more work.
        let limit = if expected.is_some_and(|size| size >= 2 * PART as u64) {
            2 * PART
        } else {
            PART
        };
        let mut next = 0;
        let mut cdn = expected.is_some();
        #[cfg(all(test, target_os = "linux"))]
        if crate::staging::ORIGIN_ONLY.load(std::sync::atomic::Ordering::Relaxed) {
            cdn = false;
        }
        let mut window = if expected.is_some() {
            download_window.unwrap_or(window)
        } else {
            1
        };
        let mut pending = VecDeque::with_capacity(window);
        if dc != self.client.home() {
            pending.push_back(Chunk::Ready(
                self.client.remote_part(dc, &location, 0, limit, cdn).await,
            ));
            next = limit as u64;
        }
        let links = self.client.media_links(dc, expected.unwrap_or(0), window)?;
        let lane =
            |offset: u64, width: usize| (offset / limit as u64) as usize % width.min(links.len());
        let mut attempts = 0;
        let mut written = 0u64;
        while expected != Some(written) {
            if matches!(pending.front(), Some(Chunk::Retry)) {
                pending[0] = if written == 0 && dc != self.client.home() {
                    Chunk::Ready(self.client.remote_part(dc, &location, 0, limit, cdn).await)
                } else {
                    Chunk::Pending(
                        links[lane(written, window)]
                            .enqueue(download_request(&location, written, limit, cdn))
                            .await?,
                    )
                };
            }
            while pending.len() < window
                && expected.is_none_or(|n| next < n)
                && !matches!(pending.front(), Some(Chunk::Ready(Err(_))))
            {
                pending.push_back(Chunk::Pending(
                    links[lane(next, window)]
                        .enqueue(download_request(&location, next, limit, cdn))
                        .await?,
                ));
                next = next
                    .checked_add(limit as u64)
                    .context("download offset overflow")?;
            }
            // Correlation happens in the transport. Consume receivers in file order.
            let response = match pending
                .pop_front()
                .context("missing file part")?
                .receive()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    let Some(mut wait) = part_delay(&e, attempts).filter(|_| attempts < 3) else {
                        return Err(e);
                    };
                    for slot in &mut pending {
                        let old = std::mem::replace(slot, Chunk::Retry);
                        if matches!(old, Chunk::Retry) {
                            continue;
                        }
                        match old.receive().await {
                            Ok(data) => *slot = Chunk::Ready(Ok(data)),
                            Err(err) => wait = wait.max(part_delay(&err, attempts).ok_or(err)?),
                        }
                    }
                    pending.push_front(Chunk::Retry);
                    attempts += 1;
                    window = (window / 2).max(1);
                    self.client.wait_for_transfer(wait).await?;
                    continue;
                }
            };
            attempts = 0;
            if cdn && response.starts_with(&0xf18cda44u32.to_le_bytes()) {
                #[cfg(all(test, target_os = "linux"))]
                crate::staging::REDIRECTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                pending.clear();
                let size = expected.context("missing CDN file size")?;
                let mut stop = self.client.stop_signal();
                let result = tokio::select! {
                    _=stop.wait_for(|v|*v)=>anyhow::bail!("client closed"),
                    r=crate::cdn::download(&self.client,dc,decode(&response)?,written,size,&mut file)=>r,
                };
                match result {
                    Ok(()) => {
                        #[cfg(all(test, target_os = "linux"))]
                        crate::staging::VERIFIED
                            .fetch_add(size - written, std::sync::atomic::Ordering::Relaxed);
                        break;
                    }
                    Err(err)
                        if matches!(
                            crate::wire::rpc(&err),
                            Some((400, "FILE_TOKEN_INVALID" | "REQUEST_TOKEN_INVALID"))
                        ) =>
                    {
                        file.seek(SeekFrom::Start(written)).await?;
                        next = written;
                        cdn = false;
                        continue;
                    }
                    Err(err) => return Err(err),
                }
            }
            let chunk = payload(&response)?;
            ensure!(chunk.len() <= limit, "oversized download");
            if let Some(size) = expected {
                ensure!(
                    chunk.len() as u64 == (size - written).min(limit as u64),
                    "incomplete download"
                );
            }
            ensure!(
                chunk.len() as u64 <= MAX_DOWNLOAD - written,
                "download exceeds 4 GiB"
            );
            file.write_all(chunk).await?;
            written += chunk.len() as u64;
            if chunk.len() < limit {
                break;
            }
        }
        file.flush().await?;
        drop(file);
        temp.persist(path)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{hint::black_box, time::Instant};
    #[tokio::test]
    async fn upload_refills_without_waiting_for_earlier_parts() {
        let (slow, first) = tokio::sync::oneshot::channel();
        let (fast, second) = tokio::sync::oneshot::channel();
        let mut pending = VecDeque::from([
            Upload {
                part: 0,
                attempts: 0,
                lane: 0,
                reply: first,
            },
            Upload {
                part: 1,
                attempts: 0,
                lane: 1,
                reply: second,
            },
        ]);
        fast.send(Ok(0x997275b5u32.to_le_bytes().to_vec())).unwrap();
        let (request, result) = completed(&mut pending).await;
        result.unwrap();
        assert_eq!((request.part, request.lane), (1, 1));
        drop(slow);
        assert!(completed(&mut pending).await.1.is_err());
    }
    #[test]
    fn rate_limit_backoff_is_bounded() {
        use crate::TelegramError::{Rpc, Transport};
        let long =
            anyhow::anyhow!(Rpc(420, "FLOOD_WAIT_215".into())).context("public channel history");
        assert_eq!(flood_wait_seconds(&long), Some(215));
        assert_eq!(part_delay(&long, 0), None);
        for (error, delay) in [
            (Transport(-429), Some(30)),
            (Rpc(420, "FLOOD_WAIT_1".into()), Some(1)),
            (Rpc(420, "FLOOD_WAIT_30".into()), Some(30)),
            (Rpc(420, "FLOOD_WAIT_31".into()), None),
            (Rpc(420, "FLOOD_WAIT_0".into()), None),
            (Transport(-404), None),
            (Rpc(400, "FLOOD_WAIT_1".into()), None),
        ] {
            assert_eq!(flood_wait(&anyhow::anyhow!(error)), delay);
        }
        assert_eq!(
            part_delay(&anyhow::anyhow!("Telegram disconnected"), 0),
            None
        );
    }
    fn dynamic(data: &[u8], big: bool) -> Result<Vec<u8>> {
        encode(
            &json!({"_":if big{"upload.saveBigFilePart"}else{"upload.saveFilePart"},
            "file_id":123,"file_part":2,"file_total_parts":33,"bytes":binary(data)}),
        )
    }
    fn direct(data: &[u8], big: bool) -> Vec<u8> {
        let (mut body, start) = upload_request(123, 2, 33, big, data.len());
        body[start..start + data.len()].copy_from_slice(data);
        body
    }
    #[test]
    fn binary_requests_match_layer_schema() -> Result<()> {
        for len in [1, 2, 3, 4, 253, 254, 255, 256, PART] {
            let data = vec![0xa3; len];
            for big in [true, false] {
                assert_eq!(direct(&data, big), dynamic(&data, big)?)
            }
            let response = encode(
                &json!({"_":"upload.file","mtime":1,"type":{"_":"storage.fileMp4"},"bytes":binary(&data)}),
            )?;
            assert_eq!(payload(&response)?, data);
            assert!(payload(&response[..response.len() - 1]).is_err());
        }
        let location = json!({"_":"inputDocumentFileLocation","id":1,"access_hash":2,"file_reference":"AA==","thumb_size":""});
        let query = json!({"_":"upload.getFile","location":location,"offset":PART,"limit":PART});
        assert_eq!(
            download_request(&encode(&location)?, PART as u64, PART, false),
            encode(&query)?
        );
        let mut query = query;
        query["cdn_supported"] = json!(true);
        assert_eq!(
            download_request(&encode(&location)?, PART as u64, PART, true),
            encode(&query)?
        );
        Ok(())
    }
    #[test]
    #[ignore = "manual encoding benchmark"]
    fn bench_encoding() -> Result<()> {
        let data = vec![0x35; PART];
        assert_eq!(dynamic(&data, true)?, direct(&data, true));
        for binary in [false, true] {
            let start = Instant::now();
            for _ in 0..256 {
                black_box(if binary {
                    direct(black_box(&data), true)
                } else {
                    dynamic(black_box(&data), true)?
                });
            }
            println!(
                "binary={binary}: {:.2} MiB/s",
                128.0 / start.elapsed().as_secs_f64()
            );
        }
        Ok(())
    }
}
