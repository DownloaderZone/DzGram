use dzgram::{Client, Result};
use std::sync::Arc;

#[test]
fn native_schema_covers_dzgram_layer() {
    use dzgram::telegram::tl;
    let schema = include_str!("../vendor/grammers-tl-types/tl/api.tl");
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
            assert_ne!(tl::name_for_id(id), "(unknown)", "missing {name}");
        }
    }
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
