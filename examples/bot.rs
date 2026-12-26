use dzgram::{Client, Result};
use std::env;

#[tokio::main]
async fn main() -> Result<()> {
    let client = Client::open(
        env::var("TG_ID")?.parse()?,
        env::var("TG_HASH")?,
        Some("rust-bot.dzsession".into()),
    )
    .await?;
    let result = async {
        client.start_bot(&env::var("TG_TOKEN")?).await?;
        loop {
            let message = client.next_message().await?;
            if message.text() == "/ping" {
                message.reply("pong").await?;
            }
        }
    }
    .await;
    client.close().await?;
    result
}
