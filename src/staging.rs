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
static CUT: AtomicU64 = AtomicU64::new(0);

// Close only the socket carrying the selected in-flight file part.
pub fn interrupt(stream: &tokio::net::TcpStream, body: &[u8]) -> Result<()> {
    if CUT.load(Relaxed) == 0 || body.len() < 20 {
        return Ok(());
    }
    let tag = u32::from_le_bytes(body[..4].try_into()?);
    let part = match tag {
        0xde7b673d => u32::from_le_bytes(body[12..16].try_into()?) as u64,
        0xbe5335be => {
            u64::from_le_bytes(body[body.len() - 12..body.len() - 4].try_into()?) / (1 << 20)
        }
        _ => return Ok(()),
    };
    if part == 12
        && CUT
            .compare_exchange(tag.into(), 0, Relaxed, Relaxed)
            .is_ok()
    {
        let socket = std::net::TcpStream::from(stream.as_fd().try_clone_to_owned()?);
        socket.shutdown(std::net::Shutdown::Both)?;
        println!("Interrupted TCP after submitting part 12 ({tag:x})");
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
async fn cdn(app: &Client, root: &Path) -> Result<()> {
    let path = root.join("public.bin");
    let mut total = 0;
    let mut tested = 0;
    for name in ["telegram", "durov", "TelegramTips"] {
        if tested >= 36 {
            break;
        }
        let mut retries = 0;
        let history = loop {
            match app.history(name, 60).await {
                Err(e) if retries < 2 && crate::media::flood_wait(&e).is_some() => {
                    let wait = crate::media::flood_wait(&e).unwrap();
                    println!("Respecting {wait}s Telegram wait for @{name}");
                    app.wait_for_transfer(wait + 1).await?;
                    retries += 1;
                }
                result => break result.context("public channel history")?,
            }
        };
        println!("Checking public documents in @{name}");
        for msg in history {
            let Some(size) = msg.media().and_then(|m| m["document"]["size"].as_u64()) else {
                continue;
            };
            if !(65536..=64 << 20).contains(&size) || total + size > 512 << 20 || tested >= 36 {
                continue;
            }
            total += size;
            tested += 1;
            ensure!(
                msg.download_with_window(&path, Some(1)).await?,
                "missing public file"
            );
            ensure!(path.metadata()?.len() == size, "unexpected length");
            let verified = VERIFIED.load(Relaxed);
            if verified > 0 {
                let hash = digest(&path)?;
                std::fs::remove_file(&path)?;
                ORIGIN_ONLY.store(true, Relaxed);
                ensure!(
                    msg.download_with_window(&path, Some(1)).await?,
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
    anyhow::bail!("no CDN redirect for {tested} documents ({total} bytes); CDN unverified")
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
            transfer(&app, dir.path()).await
        }
    }
    .await;
    app.close().await?;
    result
}
