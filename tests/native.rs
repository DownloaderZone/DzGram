use dzgram::{Client, Result};
use std::sync::Arc;

#[test]
fn native_schema_covers_dzgram_layer() {
    use dzgram::telegram::tl;
    let schema = include_str!("../src/api.tl");
    assert!(
        schema
            .lines()
            .any(|line| line.trim() == format!("// LAYER {}", tl::LAYER))
    );
    for line in schema
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("//"))
    {
        if let Some((name, rest)) = line.split_once('#') {
            let id = u32::from_str_radix(rest.split_whitespace().next().unwrap(), 16).unwrap();
            assert_eq!(tl::name_for_id(id), name, "missing or conflicting {name}");
        }
    }
}

#[test]
fn layer_238_channel_gap_with_embedded_message() -> Result<()> {
    use dzgram::tl;
    assert_eq!(tl::LAYER, 238);
    let bytes: Vec<u8> = [0x97926e24_u32, 7, 11, 0, 42, 8, 100, 0x90a6ca84, 0, 8]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let update = tl::decode(&bytes)?;
    assert_eq!(update["_"], "updateChannelTooLong");
    assert_eq!(update["last_message"]["id"], 8);
    assert_eq!(update["pts"], 42);
    assert_eq!(tl::encode(&update)?, bytes);
    assert_eq!(tl::name_for_id(0x57af76ca), "(unknown)");
    assert_eq!(tl::name_for_id(0x0330e77f), "messages.sendMedia");
    Ok(())
}

#[tokio::test]
async fn validates_local_inputs_before_rpc() -> Result<()> {
    assert!(Client::open(0, "hash".into(), None).await.is_err());
    assert!(Client::open(1, "".into(), None).await.is_err());
    let c = Client::open(1, "hash".into(), None).await?;
    assert!(c.start_bot("invalid").await.is_err());
    assert!(c.sign_in("12345").await.is_err());
    assert!(c.check_password("test").await.is_err());
    assert!(c.resolve_peer("@").await.is_err());
    assert!(c.resolve_peer("0").await.is_err());
    for id in [1_i64, -21, -1000000000021] {
        assert_eq!(
            c.resolve_peer(&id.to_string())
                .await?
                .id
                .bot_api_dialog_id(),
            Some(id)
        );
    }
    assert_eq!(
        c.resolve_peer("me").await?.id,
        c.resolve_peer("self").await?.id
    );
    c.close().await
}

#[tokio::test]
async fn closing_interrupts_update_waiters() -> Result<()> {
    let client = Arc::new(Client::open(1, "hash".into(), None).await?);
    let other = client.clone();
    let waiter = tokio::spawn(async move { other.next_message().await });
    tokio::task::yield_now().await;
    client.close().await?;
    assert!(waiter.await?.is_err());
    assert!(client.next_update().await.is_err());
    client.close().await
}
