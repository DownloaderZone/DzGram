use crate::{Client, Result, User, tl::kind};
use anyhow::{Context, ensure};
use serde_json::{Value, json};

pub struct PhoneContact {
    pub client_id: i64,
    pub phone: String,
    pub first_name: String,
    pub last_name: String,
}

impl Client {
    fn contact_user(&self, user: Value) -> Result<User> {
        ensure!(kind(&user) == "user", "expected contact user");
        let response = json!({"users":[user]});
        self.remember(&response);
        Self::peers(&response["users"])?
            .pop()
            .context("missing contact user")
    }
    pub async fn add_contact(
        &self,
        id: &str,
        first: &str,
        last: &str,
        phone: &str,
        share: bool,
    ) -> Result<User> {
        ensure!(!first.trim().is_empty(), "first name required");
        let input = self.input_user(id).await?;
        let uid = input["user_id"].as_i64().context("expected another user")?;
        let r=self.invoke(&json!({"_":"contacts.addContact","id":input,"first_name":first,"last_name":last,"phone":phone,"add_phone_privacy_exception":share.then_some(true)})).await?;
        Self::peers(&r["users"])?
            .into_iter()
            .find(|p| p.id().0 == uid)
            .context("missing added contact")
    }
    pub async fn delete_contacts(&self, ids: &[String]) -> Result<Option<Vec<User>>> {
        ensure!((1..=500).contains(&ids.len()), "expected 1 to 500 contacts");
        let mut inputs = Vec::with_capacity(ids.len());
        for id in ids {
            inputs.push(self.input_user(id).await?)
        }
        let r = self
            .invoke(&json!({"_":"contacts.deleteContacts","id":inputs}))
            .await?;
        if r["updates"].as_array().is_some_and(Vec::is_empty) {
            return Ok(None);
        }
        Ok(Some(Self::peers(&r["users"])?))
    }
    pub async fn import_card(&self, card: &[i32]) -> Result<User> {
        ensure!(
            !card.is_empty() && card.len() <= 1024,
            "invalid contact card"
        );
        self.contact_user(
            self.invoke(&json!({"_":"contacts.importCard","export_card":card}))
                .await?,
        )
    }
    pub async fn import_contacts(&self, contacts: &[PhoneContact]) -> Result<Value> {
        ensure!(
            (1..=500).contains(&contacts.len()),
            "expected 1 to 500 contacts"
        );
        let mut seen = std::collections::HashSet::new();
        let mut items = Vec::with_capacity(contacts.len());
        for c in contacts {
            ensure!(seen.insert(c.client_id), "duplicate client ID");
            ensure!(
                !c.first_name.trim().is_empty() && !c.phone.trim_matches('+').trim().is_empty(),
                "missing contact details"
            );
            items.push(json!({"_":"inputPhoneContact","client_id":c.client_id,"phone":c.phone,"first_name":c.first_name,"last_name":c.last_name}));
        }
        let r = self
            .invoke(&json!({"_":"contacts.importContacts","contacts":items}))
            .await?;
        ensure!(
            kind(&r) == "contacts.importedContacts",
            "unexpected import response"
        );
        Ok(r)
    }
    pub async fn export_no_paid_messages_token(
        &self,
        revoke: bool,
        temporary: bool,
    ) -> Result<Value> {
        let r=self.invoke(&json!({"_":"contacts.exportNoPaidMessagesToken","revoke":revoke.then_some(true),"temporary":temporary.then_some(true)})).await?;
        ensure!(
            kind(&r) == "exportedNoPaidMessagesToken",
            "unexpected token response"
        );
        Ok(r)
    }
    pub async fn import_no_paid_messages_token(&self, id: &str, token: &str) -> Result<User> {
        ensure!(!token.is_empty(), "token is required");
        let input = self.input_user(id).await?;
        self.contact_user(
            self.invoke(
                &json!({"_":"contacts.importNoPaidMessagesToken","user_id":input,"token":token}),
            )
            .await?,
        )
    }
}
