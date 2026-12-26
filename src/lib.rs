//! Native asynchronous DzGram client. All network operations run on Tokio.
pub mod file_id;
mod storage;
mod wire;

use anyhow::{Context, bail, ensure};
use grammers_session::{
    Session,
    types::{PeerId, PeerRef},
    updates::UpdatesLike,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use storage::Store;
use tokio::{
    sync::{Mutex, mpsc, watch},
    task::JoinHandle,
};

pub use anyhow::Result;
pub use grammers_client as telegram;
use telegram::{
    SenderPool, SignInError,
    client::{LoginToken, PasswordToken, UpdateStream},
    sender::{SenderPoolHandle, UpdatesConfiguration},
};
pub use telegram::{
    message::{InputMessage, Message},
    peer::{Peer, User},
    update::Update,
};

enum Login {
    Idle,
    Code(LoginToken),
    Password(PasswordToken),
}

struct Updates {
    receiver: Option<mpsc::Receiver<UpdatesLike>>,
    stream: Option<UpdateStream>,
}

pub struct Client {
    raw: telegram::Client,
    session: Arc<Store>,
    api_hash: String,
    login: Mutex<Login>,
    updates: Mutex<Updates>,
    handle: SenderPoolHandle,
    runner: Mutex<Option<JoinHandle<()>>>,
    stopped: watch::Sender<bool>,
}

impl Client {
    /// Open a local session. Telegram connections are created on the first RPC.
    pub async fn open(api_id: i32, api_hash: String, path: Option<PathBuf>) -> Result<Self> {
        ensure!(api_id > 0, "api_id must be positive");
        ensure!(!api_hash.trim().is_empty(), "api_hash is required");
        let session = Arc::new(tokio::task::spawn_blocking(move || Store::open(path)).await??);
        let SenderPool {
            runner,
            handle,
            updates,
        } = SenderPool::new(session.clone(), api_id);
        Ok(Self {
            raw: telegram::Client::new(handle.clone()),
            session,
            api_hash,
            login: Mutex::new(Login::Idle),
            updates: Mutex::new(Updates {
                receiver: Some(updates),
                stream: None,
            }),
            handle: handle.thin,
            runner: Mutex::new(Some(tokio::spawn(runner.run()))),
            stopped: watch::channel(false).0,
        })
    }

    /// Access the underlying high-level API and typed Telegram RPCs.
    pub fn raw(&self) -> &telegram::Client {
        &self.raw
    }

    pub async fn is_authorized(&self) -> Result<bool> {
        Ok(self.raw.is_authorized().await?)
    }

    pub async fn start_bot(&self, token: &str) -> Result<User> {
        let mut state = self.login.lock().await;
        let id = token
            .split_once(':')
            .filter(|(_, key)| !key.is_empty())
            .and_then(|(id, _)| id.parse::<i64>().ok())
            .filter(|id| *id > 0)
            .context("invalid bot token")?;
        let user = if self.is_authorized().await? {
            self.raw.get_me().await?
        } else {
            self.raw.bot_sign_in(token, &self.api_hash).await?
        };
        ensure!(
            user.is_bot() && user.id().bare_id() == Some(id),
            "session belongs to another account"
        );
        *state = Login::Idle;
        self.save().await?;
        Ok(user)
    }

    pub async fn send_code(&self, phone: &str) -> Result<()> {
        ensure!(!phone.trim().is_empty(), "phone is required");
        let mut state = self.login.lock().await;
        ensure!(!self.is_authorized().await?, "already signed in");
        *state = Login::Code(self.raw.request_login_code(phone, &self.api_hash).await?);
        Ok(())
    }

    /// Returns false if a second factor is needed.
    pub async fn sign_in(&self, code: &str) -> Result<bool> {
        let mut state = self.login.lock().await;
        let Login::Code(token) = &*state else {
            bail!("call send_code first")
        };
        match self.raw.sign_in(token, code).await {
            Ok(_) => {
                *state = Login::Idle;
                self.save().await?;
                Ok(true)
            }
            Err(SignInError::PasswordRequired(token)) => {
                *state = Login::Password(token);
                Ok(false)
            }
            Err(e) => Err(e.into()),
        }
    }

    pub async fn check_password(&self, password: &str) -> Result<()> {
        let mut state = self.login.lock().await;
        ensure!(
            matches!(*state, Login::Password(_)),
            "no pending password challenge"
        );
        let Login::Password(token) = std::mem::replace(&mut *state, Login::Idle) else {
            unreachable!()
        };
        match self.raw.check_password(token, password).await {
            Ok(_) => self.save().await,
            Err(SignInError::InvalidPassword(token)) => {
                *state = Login::Password(token);
                bail!("invalid password")
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Accepts @username, me, self, or a signed Bot API dialog ID.
    pub async fn resolve_peer(&self, chat: &str) -> Result<PeerRef> {
        let chat = chat.trim();
        if matches!(chat, "me" | "self") {
            return Ok(PeerId::self_user().to_ambient_ref());
        }
        if let Ok(id) = chat.parse::<i64>() {
            let peer = PeerId::from_bot_api_dialog_id(id).context("invalid chat ID")?;
            return Ok(self
                .session
                .peer_ref(peer)
                .await?
                .unwrap_or_else(|| peer.to_ambient_ref()));
        }
        let username = chat.strip_prefix('@').unwrap_or(chat);
        ensure!(
            !username.is_empty()
                && username
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "invalid username"
        );
        let peer = self
            .raw
            .resolve_username(username)
            .await?
            .context("unknown username")?;
        peer.to_ref()
            .await
            .map_err(anyhow::Error::from_boxed)?
            .context("missing peer access hash")
    }

    pub async fn send_message(
        &self,
        chat: &str,
        message: impl Into<InputMessage>,
    ) -> Result<Message> {
        Ok(self
            .raw
            .send_message(self.resolve_peer(chat).await?, message)
            .await?)
    }

    pub async fn send_file(
        &self,
        chat: &str,
        path: &Path,
        caption: &str,
        photo: bool,
    ) -> Result<Message> {
        let peer = self.resolve_peer(chat).await?;
        let file = self.raw.upload_file(path).await?;
        let message = InputMessage::new().text(caption);
        Ok(self
            .raw
            .send_message(
                peer,
                if photo {
                    message.photo(file)
                } else {
                    message.document(file)
                },
            )
            .await?)
    }

    pub async fn history(&self, chat: &str, limit: usize) -> Result<Vec<Message>> {
        let mut iter = self
            .raw
            .iter_messages(self.resolve_peer(chat).await?)
            .limit(limit);
        let mut result = Vec::new();
        while let Some(message) = iter.next().await? {
            result.push(message);
        }
        Ok(result)
    }

    pub async fn next_update(&self) -> Result<Update> {
        let mut stopped = self.stopped.subscribe();
        let mut updates = self.updates.lock().await;
        ensure!(!*stopped.borrow(), "client closed");
        if let Some(rx) = updates.receiver.take() {
            updates.stream = Some(
                self.raw
                    .stream_updates(rx, UpdatesConfiguration { catch_up: true })
                    .await
                    .map_err(anyhow::Error::from_boxed)?,
            );
        }
        let stream = updates
            .stream
            .as_mut()
            .context("update stream unavailable")?;
        tokio::select! {
            _ = stopped.changed() => bail!("client closed"),
            result = stream.next() => Ok(result?),
        }
    }

    pub async fn next_message(&self) -> Result<Message> {
        loop {
            if let Update::NewMessage(message) = self.next_update().await?
                && !message.outgoing()
            {
                return Ok(message.into_inner());
            }
        }
    }

    async fn save(&self) -> Result<()> {
        let store = self.session.clone();
        tokio::task::spawn_blocking(move || store.save()).await??;
        Ok(())
    }

    pub async fn close(&self) -> Result<()> {
        let mut runner = self.runner.lock().await;
        self.stopped.send_replace(true);
        self.handle.quit();
        if let Some(task) = runner.take() {
            task.await?;
        }
        if let Some(stream) = &self.updates.lock().await.stream {
            stream
                .sync_update_state()
                .await
                .map_err(anyhow::Error::from_boxed)?;
        }
        let store = self.session.clone();
        tokio::task::spawn_blocking(move || store.finish()).await??;
        Ok(())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.handle.quit();
    }
}
