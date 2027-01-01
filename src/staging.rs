//! Opt-in, single-test Linux staging run. These hooks never ship in the library.
use crate::{Client, Result};
use anyhow::{Context, ensure};
use sha2::{Digest, Sha256};
use std::{
    os::fd::AsFd,
    path::Path,
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};

pub static ORIGIN_ONLY: AtomicBool = AtomicBool::new(false);
pub static VERIFIED: AtomicU64 = AtomicU64::new(0);
pub static REDIRECTS: AtomicU64 = AtomicU64::new(0);
static CUT: AtomicU64 = AtomicU64::new(0);

const GET_USERS: u64 = 0x0d91a548;
const GET_STATE: u64 = 0xedd4882a;
// Close only the socket carrying the selected in-flight request.
pub fn interrupt(stream: &tokio::net::TcpStream, body: &[u8]) -> Result<()> {
    if CUT.load(Relaxed) == 0 || body.len() < 4 {
        return Ok(());
    }
    let tag = u32::from_le_bytes(body[..4].try_into()?);
    let selected = match u64::from(tag) {
        GET_USERS | GET_STATE => true,
        0xde7b673d if body.len() >= 20 => u32::from_le_bytes(body[12..16].try_into()?) == 12,
        0xbe5335be if body.len() >= 20 => {
            u64::from_le_bytes(body[body.len() - 12..body.len() - 4].try_into()?) / (1 << 20) == 12
        }
        _ => return Ok(()),
    };
    if selected
        && CUT
            .compare_exchange(tag.into(), 0, Relaxed, Relaxed)
            .is_ok()
    {
        let socket = std::net::TcpStream::from(stream.as_fd().try_clone_to_owned()?);
        socket.shutdown(std::net::Shutdown::Both)?;
        println!("Interrupted TCP after submitting selected request ({tag:x})");
    }
    Ok(())
}
fn digest(path: &Path) -> Result<Vec<u8>> {
    let mut h = Sha256::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut h)?;
    Ok(h.finalize().to_vec())
}
async fn transfer(app: &Client, root: &Path) -> Result<()> {
    let path = root.join("dz-interruption.bin");
    let mut data = vec![0; 32 * 1024 * 1024 + 37];
    getrandom::fill(&mut data).map_err(|e| anyhow::anyhow!("{e}"))?;
    let hash = Sha256::digest(&data).to_vec();
    std::fs::write(&path, data)?;
    CUT.store(0xde7b673d, Relaxed);
    let msg = app.send_file("me", &path, "", false).await?;
    let outcome: Result<()> = async {
        ensure!(CUT.load(Relaxed) == 0, "upload interruption missed");
        std::fs::remove_file(&path)?;
        CUT.store(0xbe5335be, Relaxed);
        ensure!(msg.download_media(&path).await?, "missing document");
        ensure!(CUT.load(Relaxed) == 0, "download interruption missed");
        ensure!(digest(&path)? == hash, "download mismatch");
        println!("Interrupted upload and download SHA-256 verified");
        Ok(())
    }
    .await;
    CUT.store(0, Relaxed);
    msg.delete().await?;
    let history = app
        .get_messages_by_id(app.resolve_peer("me").await?, &[msg.id()])
        .await?;
    ensure!(
        history.len() == 1 && history[0].is_none(),
        "check Saved Messages"
    );
    println!("Test message deletion verified");
    outcome
}
// Read-only staging requests share a single wait budget for the entire run.
// Never shorten a server-specified delay to fit the remaining budget.
struct Cooldown {
    remaining: u64,
    retries: u8,
}
impl Cooldown {
    async fn read<T, F: std::future::Future<Output = Result<T>>>(
        &mut self,
        app: &Client,
        mut request: impl FnMut() -> F,
    ) -> Result<T> {
        loop {
            let error = match request().await {
                Ok(value) => return Ok(value),
                Err(error) => error,
            };
            let Some(delay) = crate::media::flood_wait_seconds(&error)
                .and_then(|n| n.checked_add(1))
                .filter(|&n| n <= self.remaining && self.retries > 0)
            else {
                return Err(error);
            };
            self.remaining -= delay;
            self.retries -= 1;
            println!("Respecting Telegram cooldown: {delay}s");
            app.wait_for_transfer(delay).await?;
        }
    }
}
#[tokio::test(start_paused = true)]
async fn staging_wait_budget() -> Result<()> {
    let app = Client::open(1, "test".into(), None).await?;
    let mut budget = Cooldown {
        remaining: 300,
        retries: 2,
    };
    let start = tokio::time::Instant::now();
    let mut calls = 0;
    let result: Result<()> = budget
        .read(&app, || {
            calls += 1;
            std::future::ready(Err(
                crate::TelegramError::Rpc(420, "FLOOD_WAIT_215".into()).into()
            ))
        })
        .await;
    assert!(result.is_err());
    assert_eq!(calls, 2);
    assert_eq!(start.elapsed().as_secs(), 216);
    app.close().await
}
async fn cdn(app: &Client, root: &Path) -> Result<()> {
    let mut budget = Cooldown {
        remaining: 600,
        retries: 2,
    };
    let path = root.join("public.bin");
    let mut total = 0;
    let mut tested = 0;
    let target = std::env::var("DZ_CDN_POST").ok();
    let channels = if let Some(post) = target.as_deref() {
        let (name, id) = post
            .strip_prefix("https://t.me/")
            .and_then(|s| s.split_once('/'))
            .context("expected https://t.me/username/message_id")?;
        ensure!(
            (5..=32).contains(&name.len())
                && name.as_bytes()[0].is_ascii_alphabetic()
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "expected public username"
        );
        let id = id.parse::<i32>()?;
        ensure!(id > 0, "expected positive message ID");
        vec![(name, Some(id))]
    } else {
        vec![("durov", None), ("TelegramTips", None), ("telegram", None)]
    };
    for (name, post) in channels {
        let history = if let Some(id) = post {
            let peer = budget.read(app, || app.resolve_peer(name)).await?;
            ensure!(
                peer.id
                    .bot_api_dialog_id()
                    .is_some_and(|id| id < -crate::CHANNEL),
                "expected a public channel"
            );
            let ids = [id];
            let messages = budget
                .read(app, || app.get_messages_by_id(peer, &ids))
                .await?;
            vec![
                messages
                    .into_iter()
                    .next()
                    .flatten()
                    .context("public post unavailable")?,
            ]
        } else {
            budget
                .read(app, || app.history(name, 60))
                .await
                .context("public channel history")?
        };
        println!("Checking public documents in @{name}");
        let mut sampled = 0;
        let mut channel_bytes = 0;
        for msg in history {
            let Some(size) = msg.media().and_then(|m| m["document"]["size"].as_u64()) else {
                continue;
            };
            if sampled >= 12 {
                break;
            }
            if !(65536..=64 << 20).contains(&size) || channel_bytes + size > 170 << 20 {
                continue;
            }
            sampled += 1;
            channel_bytes += size;
            total += size;
            tested += 1;
            ensure!(
                budget
                    .read(app, || msg.download_with_window(&path, Some(1)))
                    .await?,
                "missing public file"
            );
            ensure!(path.metadata()?.len() == size, "unexpected length");
            let verified = VERIFIED.load(Relaxed);
            if verified > 0 {
                let hash = digest(&path)?;
                std::fs::remove_file(&path)?;
                ORIGIN_ONLY.store(true, Relaxed);
                ensure!(
                    budget
                        .read(app, || msg.download_with_window(&path, Some(1)))
                        .await?,
                    "missing origin file"
                );
                ensure!(digest(&path)? == hash, "origin comparison failed");
                println!("CDN verified {verified} bytes; origin SHA-256 matched");
                return Ok(());
            }
            std::fs::remove_file(&path)?;
            app.wait_for_transfer(1).await?;
        }
    }
    let redirects = REDIRECTS.load(Relaxed);
    anyhow::bail!(
        "CDN unverified: {tested} documents ({total} bytes), {redirects} redirects, no verified CDN bytes"
    )
}
#[tokio::test]
#[ignore = "live Telegram; sends and deletes a Saved Messages file; run alone"]
async fn live_interruption() -> Result<()> {
    live(false).await
}
#[tokio::test]
#[ignore = "live public media; run alone"]
async fn live_cdn() -> Result<()> {
    live(true).await
}
async fn live(public: bool) -> Result<()> {
    let path = std::path::PathBuf::from(std::env::var("DZ_STAGING_SESSION")?);
    ensure!(path.is_file(), "existing session required");
    let app = Client::open(
        std::env::var("TG_ID")?.parse()?,
        "existing-session".into(),
        Some(path),
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let result = async {
        ensure!(
            app.get_me().await?.id().bot_api_dialog_id()
                == Some(std::env::var("DZ_EXPECT_USER")?.parse()?),
            "wrong user"
        );
        if public {
            cdn(&app, dir.path()).await
        } else {
            CUT.store(GET_USERS, Relaxed);
            ensure!(
                app.get_me().await?.id().bot_api_dialog_id()
                    == Some(std::env::var("DZ_EXPECT_USER")?.parse()?)
                    && CUT.load(Relaxed) == 0,
                "get_me interruption failed"
            );
            CUT.store(GET_STATE, Relaxed);
            ensure!(
                app.is_authorized().await? && CUT.load(Relaxed) == 0,
                "authorization interruption failed"
            );
            println!("Health checks recovered");
            transfer(&app, dir.path()).await
        }
    }
    .await;
    app.close().await?;
    result
}
