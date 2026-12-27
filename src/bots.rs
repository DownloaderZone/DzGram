use crate::{Client, Result, tl::kind};
use anyhow::{Context, ensure};
use serde_json::{Value, json};

pub struct BotInfo {
    pub name: String,
    pub description: String,
    pub about: String,
}

pub enum BotInfoField {
    Name,
    Description,
    About,
}

impl Client {
    async fn owned_bot(&self, bot: Option<&str>) -> Result<Value> {
        match bot {
            Some(id) => self.input_user(id).await,
            None => Ok(Value::Null),
        }
    }

    pub async fn get_bot_info(&self, language: &str, bot: Option<&str>) -> Result<BotInfo> {
        let bot = self.owned_bot(bot).await?;
        let r = self
            .invoke(&json!({"_":"bots.getBotInfo","lang_code":language,"bot":bot}))
            .await?;
        ensure!(kind(&r) == "bots.botInfo", "expected bot profile");
        let field = |key: &str| {
            r[key]
                .as_str()
                .map(str::to_owned)
                .context("missing bot profile field")
        };
        Ok(BotInfo {
            name: field("name")?,
            description: field("description")?,
            about: field("about")?,
        })
    }

    pub async fn set_bot_info(
        &self,
        field: BotInfoField,
        value: &str,
        language: &str,
        bot: Option<&str>,
    ) -> Result<bool> {
        let key = match field {
            BotInfoField::Name => "name",
            BotInfoField::Description => "description",
            BotInfoField::About => "about",
        };
        let bot = self.owned_bot(bot).await?;
        let mut query = json!({"_":"bots.setBotInfo","lang_code":language,"bot":bot});
        query[key] = Value::from(value);
        self.invoke(&query)
            .await?
            .as_bool()
            .context("expected Telegram Bool")
    }

    pub async fn answer_callback_query(
        &self,
        id: &str,
        text: Option<&str>,
        alert: bool,
        url: Option<&str>,
        cache_time: i32,
    ) -> Result<bool> {
        let id = id.parse::<i64>().context("invalid callback query ID")?;
        ensure!(cache_time >= 0, "negative cache time");
        ensure!(
            text.is_none_or(|v| v.chars().count() <= 200),
            "callback text exceeds 200 characters"
        );
        self.invoke(&json!({"_":"messages.setBotCallbackAnswer","query_id":id,"message":text,"alert":alert.then_some(true),"url":url,"cache_time":cache_time})).await?.as_bool().context("expected Telegram Bool")
    }
}
