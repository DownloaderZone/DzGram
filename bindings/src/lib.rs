use dzgram::{InputMessage, Result};
use pyo3::{
    exceptions::{PyRuntimeError, PyValueError},
    prelude::*,
};
use pyo3_async_runtimes::tokio::future_into_py;
use std::{path::PathBuf, sync::Arc};

type Awaitable<'py> = PyResult<Bound<'py, PyAny>>;

#[pyclass(frozen, module = "dzgram")]
struct FileId(dzgram::file_id::FileId);

#[pymethods]
impl FileId {
    #[staticmethod]
    fn decode(value: &str) -> PyResult<Self> {
        dzgram::file_id::FileId::decode(value)
            .map(Self)
            .map_err(|e| PyValueError::new_err(e.to_string()))
    }
    fn encode(&self) -> String {
        self.0.encode()
    }
    #[getter]
    fn file_type(&self) -> i32 {
        self.0.file_type
    }
    #[getter]
    fn major(&self) -> u8 {
        self.0.major
    }
    #[getter]
    fn minor(&self) -> u8 {
        self.0.minor
    }
    #[getter]
    fn dc_id(&self) -> i32 {
        self.0.dc_id
    }
    #[getter]
    fn media_id(&self) -> Option<i64> {
        self.0.media_id
    }
    #[getter]
    fn access_hash(&self) -> i64 {
        self.0.access_hash
    }
    #[getter]
    fn file_reference<'a>(&self, py: Python<'a>) -> Bound<'a, pyo3::types::PyBytes> {
        pyo3::types::PyBytes::new(py, &self.0.file_reference)
    }
    #[getter]
    fn url(&self) -> Option<&str> {
        self.0.url.as_deref()
    }
}

#[pyclass(frozen, module = "dzgram")]
struct FileUniqueId(dzgram::file_id::FileUniqueId);

#[pymethods]
impl FileUniqueId {
    #[staticmethod]
    fn decode(value: &str) -> PyResult<Self> {
        dzgram::file_id::FileUniqueId::decode(value)
            .map(Self)
            .map_err(|e| PyValueError::new_err(e.to_string()))
    }
    fn encode(&self) -> String {
        self.0.encode()
    }
    #[getter]
    fn file_unique_type(&self) -> i32 {
        use dzgram::file_id::FileUniqueId::*;
        match self.0 {
            Web(_) => 0,
            Photo { .. } => 1,
            Document(_) => 2,
        }
    }
    #[getter]
    fn media_id(&self) -> Option<i64> {
        if let dzgram::file_id::FileUniqueId::Document(id) = self.0 {
            Some(id)
        } else {
            None
        }
    }
    #[getter]
    fn volume_id(&self) -> Option<i64> {
        if let dzgram::file_id::FileUniqueId::Photo { volume_id, .. } = self.0 {
            Some(volume_id)
        } else {
            None
        }
    }
    #[getter]
    fn local_id(&self) -> Option<i32> {
        if let dzgram::file_id::FileUniqueId::Photo { local_id, .. } = self.0 {
            Some(local_id)
        } else {
            None
        }
    }
    #[getter]
    fn url(&self) -> Option<&str> {
        if let dzgram::file_id::FileUniqueId::Web(url) = &self.0 {
            Some(url)
        } else {
            None
        }
    }
}

fn run<T>(py: Python<'_>, task: impl Future<Output = Result<T>> + Send + 'static) -> Awaitable<'_>
where
    T: for<'a> IntoPyObject<'a> + Send + 'static,
{
    future_into_py(py, async move {
        task.await
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))
    })
}

#[derive(FromPyObject)]
enum Chat {
    Id(i64),
    Name(String),
}
#[derive(FromPyObject)]
enum Users {
    One(Chat),
    Many(Vec<Chat>),
}
impl Users {
    fn keys(self) -> Vec<String> {
        match self {
            Self::One(chat) => vec![chat.key()],
            Self::Many(chats) => chats.into_iter().map(Chat::key).collect(),
        }
    }
}

impl Chat {
    fn key(self) -> String {
        match self {
            Self::Id(id) => id.to_string(),
            Self::Name(name) => name,
        }
    }
}

#[pyclass(frozen, module = "dzgram", get_all)]
struct User {
    id: i64,
    username: Option<String>,
    first_name: Option<String>,
    last_name: Option<String>,
    is_bot: bool,
    is_premium: bool,
}

impl From<dzgram::User> for User {
    fn from(user: dzgram::User) -> Self {
        Self {
            id: user.id().bare_id_unchecked(),
            username: user.username().map(String::from),
            first_name: user.first_name().map(String::from),
            last_name: user.last_name().map(String::from),
            is_bot: user.is_bot(),
            is_premium: user.is_premium(),
        }
    }
}

#[pyclass(frozen, module = "dzgram", get_all)]
struct Dialog {
    id: i64,
    name: Option<String>,
    username: Option<String>,
}

impl From<&dzgram::Peer> for Dialog {
    fn from(peer: &dzgram::Peer) -> Self {
        Self {
            id: peer.id().bot_api_dialog_id_unchecked(),
            name: peer.name().map(String::from),
            username: peer.username().map(String::from),
        }
    }
}

#[pyclass(frozen, module = "dzgram")]
struct Message(dzgram::Message);

#[pymethods]
impl Message {
    #[getter]
    fn id(&self) -> i32 {
        self.0.id()
    }
    #[getter]
    fn chat_id(&self) -> Option<i64> {
        self.0.peer_id().bot_api_dialog_id()
    }
    #[getter]
    fn sender_id(&self) -> Option<i64> {
        self.0.sender_id()?.bot_api_dialog_id()
    }
    #[getter]
    fn text(&self) -> &str {
        self.0.text()
    }
    #[getter]
    fn outgoing(&self) -> bool {
        self.0.outgoing()
    }
    #[getter]
    fn has_media(&self) -> bool {
        self.0.media().is_some()
    }
    #[getter]
    fn date(&self) -> i64 {
        self.0.date()
    }
    #[getter]
    fn reply_to_message_id(&self) -> Option<i32> {
        self.0.reply_to_message_id()
    }

    fn reply<'a>(&self, py: Python<'a>, text: String) -> Awaitable<'a> {
        let message = self.0.clone();
        run(py, async move { Ok(Message(message.reply(text).await?)) })
    }
    fn edit<'a>(&self, py: Python<'a>, text: String) -> Awaitable<'a> {
        let message = self.0.clone();
        run(py, async move { message.edit(text).await })
    }
    fn delete<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let message = self.0.clone();
        run(py, async move { message.delete().await })
    }
    #[pyo3(signature=(path, *, download_window=None))]
    fn download_media<'a>(
        &self,
        py: Python<'a>,
        path: PathBuf,
        download_window: Option<usize>,
    ) -> Awaitable<'a> {
        let message = self.0.clone();
        run(py, async move {
            message.download_with_window(path, download_window).await
        })
    }
    fn pin<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let message = self.0.clone();
        run(py, async move { message.pin().await })
    }
    fn unpin<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let message = self.0.clone();
        run(py, async move { message.unpin().await })
    }
}

#[pyclass(frozen, module = "dzgram")]
struct Client(Arc<dzgram::Client>);

#[pymethods]
impl Client {
    fn __aenter__<'a>(slf: Py<Self>, py: Python<'a>) -> Awaitable<'a> {
        run(py, async move { Ok(slf) })
    }
    fn __aexit__<'a>(
        &self,
        py: Python<'a>,
        exc_type: &Bound<'a, PyAny>,
        exc: &Bound<'a, PyAny>,
        tb: &Bound<'a, PyAny>,
    ) -> Awaitable<'a> {
        let _ = (exc_type, exc, tb);
        self.close(py)
    }
    #[staticmethod]
    #[pyo3(signature=(api_id, api_hash, session=None, *, transfer_window=16, media_connections=8))]
    fn open(
        py: Python<'_>,
        api_id: i32,
        api_hash: String,
        session: Option<PathBuf>,
        transfer_window: usize,
        media_connections: usize,
    ) -> Awaitable<'_> {
        run(py, async move {
            Ok(Self(Arc::new(
                dzgram::Client::open_with_pool(
                    api_id,
                    api_hash,
                    session,
                    transfer_window,
                    media_connections,
                )
                .await?,
            )))
        })
    }

    fn flush_session<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.flush_session().await })
    }
    fn close<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.close().await })
    }
    fn is_authorized<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.is_authorized().await })
    }
    fn start_bot<'a>(&self, py: Python<'a>, token: String) -> Awaitable<'a> {
        let c = self.0.clone();
        run(
            py,
            async move { Ok(User::from(c.start_bot(&token).await?)) },
        )
    }
    fn qr_login<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.qr_login().await })
    }
    fn wait_qr_login<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.wait_qr_login().await })
    }
    fn send_code<'a>(&self, py: Python<'a>, phone: String) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.send_code(&phone).await })
    }
    fn send_code_info<'a>(&self, py: Python<'a>, phone: String) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.send_code_info(&phone).await })
    }
    fn sign_in<'a>(&self, py: Python<'a>, code: String) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.sign_in(&code).await })
    }
    fn check_password<'a>(&self, py: Python<'a>, password: String) -> Awaitable<'a> {
        let c = self.0.clone();
        let password = zeroize::Zeroizing::new(password);
        run(py, async move { c.check_password(&password).await })
    }
    #[pyo3(signature=(callback_query_id,text=None,show_alert=None,url=None,cache_time=0))]
    fn answer_callback_query<'a>(
        &self,
        py: Python<'a>,
        callback_query_id: String,
        text: Option<String>,
        show_alert: Option<bool>,
        url: Option<String>,
        cache_time: i32,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.answer_callback_query(
                &callback_query_id,
                text.as_deref(),
                show_alert.unwrap_or(false),
                url.as_deref(),
                cache_time,
            )
            .await
        })
    }
    #[pyo3(signature=(language_code="",for_my_bot=None))]
    fn get_bot_name<'a>(
        &self,
        py: Python<'a>,
        language_code: &str,
        for_my_bot: Option<Chat>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        let language = language_code.to_owned();
        run(py, async move {
            Ok(
                c.get_bot_info(&language, for_my_bot.map(Chat::key).as_deref())
                    .await?
                    .name,
            )
        })
    }
    #[pyo3(signature=(language_code="",for_my_bot=None))]
    fn get_bot_info_description<'a>(
        &self,
        py: Python<'a>,
        language_code: &str,
        for_my_bot: Option<Chat>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        let language = language_code.to_owned();
        run(py, async move {
            Ok(
                c.get_bot_info(&language, for_my_bot.map(Chat::key).as_deref())
                    .await?
                    .description,
            )
        })
    }
    #[pyo3(signature=(language_code="",for_my_bot=None))]
    fn get_bot_info_short_description<'a>(
        &self,
        py: Python<'a>,
        language_code: &str,
        for_my_bot: Option<Chat>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        let language = language_code.to_owned();
        run(py, async move {
            Ok(
                c.get_bot_info(&language, for_my_bot.map(Chat::key).as_deref())
                    .await?
                    .about,
            )
        })
    }
    #[pyo3(signature=(name,language_code="",for_my_bot=None))]
    fn set_bot_name<'a>(
        &self,
        py: Python<'a>,
        name: String,
        language_code: &str,
        for_my_bot: Option<Chat>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        let language = language_code.to_owned();
        run(py, async move {
            c.set_bot_info(
                dzgram::BotInfoField::Name,
                &name,
                &language,
                for_my_bot.map(Chat::key).as_deref(),
            )
            .await
        })
    }
    #[pyo3(signature=(description,language_code="",for_my_bot=None))]
    fn set_bot_info_description<'a>(
        &self,
        py: Python<'a>,
        description: String,
        language_code: &str,
        for_my_bot: Option<Chat>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        let language = language_code.to_owned();
        run(py, async move {
            c.set_bot_info(
                dzgram::BotInfoField::Description,
                &description,
                &language,
                for_my_bot.map(Chat::key).as_deref(),
            )
            .await
        })
    }
    #[pyo3(signature=(short_description,language_code="",for_my_bot=None))]
    fn set_bot_info_short_description<'a>(
        &self,
        py: Python<'a>,
        short_description: String,
        language_code: &str,
        for_my_bot: Option<Chat>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        let language = language_code.to_owned();
        run(py, async move {
            c.set_bot_info(
                dzgram::BotInfoField::About,
                &short_description,
                &language,
                for_my_bot.map(Chat::key).as_deref(),
            )
            .await
        })
    }
    fn archive_chats<'a>(&self, py: Python<'a>, chat_ids: Users) -> Awaitable<'a> {
        let c = self.0.clone();
        run(
            py,
            async move { c.set_archived(&chat_ids.keys(), true).await },
        )
    }
    fn unarchive_chats<'a>(&self, py: Python<'a>, chat_ids: Users) -> Awaitable<'a> {
        let c = self.0.clone();
        run(
            py,
            async move { c.set_archived(&chat_ids.keys(), false).await },
        )
    }
    fn get_chat_online_count<'a>(&self, py: Python<'a>, chat_id: Chat) -> Awaitable<'a> {
        let c = self.0.clone();
        run(
            py,
            async move { c.get_chat_online_count(&chat_id.key()).await },
        )
    }
    fn set_chat_title<'a>(&self, py: Python<'a>, chat_id: Chat, title: String) -> Awaitable<'a> {
        let c = self.0.clone();
        run(
            py,
            async move { c.set_chat_title(&chat_id.key(), &title).await },
        )
    }
    fn delete_chat_photo<'a>(&self, py: Python<'a>, chat_id: Chat) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.delete_chat_photo(&chat_id.key()).await })
    }
    fn set_chat_description<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        description: String,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.set_chat_description(&chat_id.key(), &description).await
        })
    }
    fn set_chat_username<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        username: Option<String>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.set_chat_username(&chat_id.key(), username.as_deref())
                .await
        })
    }
    fn set_slow_mode<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        seconds: Option<i32>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(
            py,
            async move { c.set_slow_mode(&chat_id.key(), seconds).await },
        )
    }
    fn set_chat_protected_content<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        enabled: bool,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.set_chat_protected_content(&chat_id.key(), enabled).await
        })
    }
    fn set_chat_message_auto_delete_time<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_auto_delete_time: i32,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.set_chat_message_auto_delete_time(&chat_id.key(), message_auto_delete_time)
                .await
        })
    }
    fn set_send_as_chat<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        send_as_chat_id: Chat,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.set_send_as_chat(&chat_id.key(), &send_as_chat_id.key())
                .await
        })
    }
    #[pyo3(signature=(chat_id,message_thread_id=None))]
    fn unpin_all_chat_messages<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_thread_id: Option<i32>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.unpin_all_chat_messages(&chat_id.key(), message_thread_id)
                .await
        })
    }
    /// Revoke the current primary invite link and return its replacement.
    fn export_chat_invite_link<'a>(&self, py: Python<'a>, chat_id: Chat) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.export_chat_invite_link(&chat_id.key()).await
        })
    }
    fn delete_chat_invite_link<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        invite_link: String,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.delete_chat_invite_link(&chat_id.key(), &invite_link)
                .await
        })
    }
    fn approve_chat_join_request<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        user_id: i64,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.process_join_request(&chat_id.key(), user_id, true).await
        })
    }
    fn decline_chat_join_request<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        user_id: i64,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.process_join_request(&chat_id.key(), user_id, false).await
        })
    }
    #[pyo3(signature=(chat_id,invite_link=None))]
    fn approve_all_chat_join_requests<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        invite_link: Option<String>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.process_all_join_requests(&chat_id.key(), invite_link.as_deref(), true)
                .await
        })
    }
    #[pyo3(signature=(chat_id,invite_link=None))]
    fn decline_all_chat_join_requests<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        invite_link: Option<String>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.process_all_join_requests(&chat_id.key(), invite_link.as_deref(), false)
                .await
        })
    }
    fn toggle_forum_topic_is_pinned<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_thread_id: i32,
        is_pinned: bool,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.toggle_forum_topic_is_pinned(&chat_id.key(), message_thread_id, is_pinned)
                .await
        })
    }
    fn terminate_session<'a>(&self, py: Python<'a>, session_id: i64) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.terminate_session(session_id).await })
    }
    fn terminate_all_other_sessions<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.terminate_all_other_sessions().await })
    }
    fn get_users<'a>(&self, py: Python<'a>, user_ids: Users) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            let (single, ids) = match user_ids {
                Users::One(id) => (true, vec![id.key()]),
                Users::Many(ids) => (false, ids.into_iter().map(Chat::key).collect()),
            };
            let mut users = c
                .get_users(&ids)
                .await?
                .into_iter()
                .map(User::from)
                .collect::<Vec<_>>();
            if single {
                let Some(user) = users.pop() else {
                    return Err(std::io::Error::other("user not found").into());
                };
                Ok(Python::attach(|py| Py::new(py, user).map(Py::into_any))?)
            } else {
                Ok(Python::attach(|py| {
                    pyo3::types::PyList::new(py, users).map(|list| list.into_any().unbind())
                })?)
            }
        })
    }
    fn get_contacts<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.get_contacts()
                .await?
                .into_iter()
                .map(User::from)
                .collect::<Vec<_>>())
        })
    }
    fn get_contacts_count<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.get_contacts_count().await })
    }
    fn get_common_chats<'a>(&self, py: Python<'a>, user_id: Chat) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.get_common_chats(&user_id.key())
                .await?
                .iter()
                .map(Dialog::from)
                .collect::<Vec<_>>())
        })
    }
    fn block_user<'a>(&self, py: Python<'a>, user_id: Chat) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.set_blocked(&user_id.key(), true).await })
    }
    fn unblock_user<'a>(&self, py: Python<'a>, user_id: Chat) -> Awaitable<'a> {
        let c = self.0.clone();
        run(
            py,
            async move { c.set_blocked(&user_id.key(), false).await },
        )
    }
    fn get_password_hint<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.get_password_hint().await })
    }
    #[pyo3(signature=(offline=false))]
    fn update_status<'a>(&self, py: Python<'a>, offline: bool) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.update_status(offline).await })
    }
    #[pyo3(signature=(first_name=None,last_name=None,bio=None))]
    fn update_profile<'a>(
        &self,
        py: Python<'a>,
        first_name: Option<String>,
        last_name: Option<String>,
        bio: Option<String>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.update_profile(first_name.as_deref(), last_name.as_deref(), bio.as_deref())
                .await
        })
    }
    fn check_username<'a>(&self, py: Python<'a>, username: String) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.check_username(&username).await })
    }
    fn set_username<'a>(&self, py: Python<'a>, username: String) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.set_username(&username).await })
    }
    fn sign_in_bot<'a>(&self, py: Python<'a>, bot_token: String) -> Awaitable<'a> {
        self.start_bot(py, bot_token)
    }
    fn get_me<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { Ok(User::from(c.raw().get_me().await?)) })
    }
    fn get_chat<'a>(&self, py: Python<'a>, chat: Chat) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            let peer = c.resolve_peer(&chat.key()).await?;
            Ok(Dialog::from(&c.get_chat(peer).await?))
        })
    }
    #[pyo3(signature=(limit=100))]
    fn get_dialogs<'a>(&self, py: Python<'a>, limit: usize) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.get_dialogs(limit)
                .await?
                .iter()
                .map(Dialog::from)
                .collect::<Vec<_>>())
        })
    }
    fn get_dialogs_count<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.get_dialogs_count().await })
    }
    fn get_chat_history_count<'a>(&self, py: Python<'a>, chat_id: Chat) -> Awaitable<'a> {
        let c = self.0.clone();
        run(
            py,
            async move { c.get_chat_history_count(&chat_id.key()).await },
        )
    }
    #[pyo3(signature=(chat_id, query, limit=100))]
    fn search_messages<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        query: String,
        limit: usize,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.search_messages(&chat_id.key(), &query, limit)
                .await?
                .into_iter()
                .map(Message)
                .collect::<Vec<_>>())
        })
    }
    fn search_messages_count<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        query: String,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.search_messages_count(&chat_id.key(), &query).await
        })
    }
    #[pyo3(signature=(chat_id,max_id=0))]
    fn read_chat_history<'a>(&self, py: Python<'a>, chat_id: Chat, max_id: i32) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.read_chat_history(&chat_id.key(), max_id).await
        })
    }
    fn mark_chat_unread<'a>(&self, py: Python<'a>, chat_id: Chat) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.mark_chat_unread(&chat_id.key()).await })
    }
    fn edit_message_text<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_id: i32,
        text: String,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(Message(
                c.edit_message_text(&chat_id.key(), message_id, &text)
                    .await?,
            ))
        })
    }
    fn edit_message_caption<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_id: i32,
        caption: String,
    ) -> Awaitable<'a> {
        self.edit_message_text(py, chat_id, message_id, caption)
    }
    #[pyo3(signature=(chat_id,message_id,disable_notification=false))]
    fn pin_chat_message<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_id: i32,
        disable_notification: bool,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.pin_chat_message(&chat_id.key(), message_id, disable_notification)
                .await
        })
    }
    fn unpin_chat_message<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_id: i32,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.unpin_chat_message(&chat_id.key(), message_id).await
        })
    }
    #[pyo3(signature=(chat_id,message_id,emoji=None,big=false))]
    fn send_reaction<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_id: i32,
        emoji: Option<String>,
        big: bool,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.send_reaction(&chat_id.key(), message_id, emoji.as_deref(), big)
                .await
        })
    }
    #[pyo3(signature=(chat_id,emoji="🎲"),text_signature="($self, chat_id, emoji='\\U0001f3b2')")]
    fn send_dice<'a>(&self, py: Python<'a>, chat_id: Chat, emoji: &str) -> Awaitable<'a> {
        let c = self.0.clone();
        let emoji = emoji.to_owned();
        run(py, async move {
            Ok(Message(c.send_dice(&chat_id.key(), &emoji).await?))
        })
    }
    #[pyo3(signature=(chat_id,phone_number,first_name,last_name=None,vcard=None))]
    fn send_contact<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        phone_number: String,
        first_name: String,
        last_name: Option<String>,
        vcard: Option<String>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(Message(
                c.send_contact(
                    &chat_id.key(),
                    &phone_number,
                    &first_name,
                    &last_name.unwrap_or_default(),
                    &vcard.unwrap_or_default(),
                )
                .await?,
            ))
        })
    }
    fn send_location<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        latitude: f64,
        longitude: f64,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(Message(
                c.send_location(&chat_id.key(), latitude, longitude).await?,
            ))
        })
    }
    fn send_venue<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        latitude: f64,
        longitude: f64,
        title: String,
        address: String,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(Message(
                c.send_venue(&chat_id.key(), latitude, longitude, &title, &address)
                    .await?,
            ))
        })
    }
    fn forward_message<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        from_chat_id: Chat,
        message_id: i32,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(Message(
                c.forward_message(&chat_id.key(), &from_chat_id.key(), message_id)
                    .await?,
            ))
        })
    }
    fn copy_message<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        from_chat_id: Chat,
        message_id: i32,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(Message(
                c.copy_message(&chat_id.key(), &from_chat_id.key(), message_id)
                    .await?,
            ))
        })
    }
    #[pyo3(signature=(chat_id,document,caption=String::new()))]
    fn send_document<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        document: PathBuf,
        caption: String,
    ) -> Awaitable<'a> {
        self.send_file(py, chat_id, document, caption, false)
    }
    #[pyo3(signature=(chat_id,photo,caption=String::new()))]
    fn send_photo<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        photo: PathBuf,
        caption: String,
    ) -> Awaitable<'a> {
        self.send_file(py, chat_id, photo, caption, true)
    }
    #[pyo3(signature=(message,file_name,*,download_window=None))]
    fn download_media<'a>(
        &self,
        py: Python<'a>,
        message: &Message,
        file_name: PathBuf,
        download_window: Option<usize>,
    ) -> Awaitable<'a> {
        message.download_media(py, file_name, download_window)
    }
    #[pyo3(signature=(chat, text, *, parse_mode=None, reply_to=None))]
    fn send_message<'a>(
        &self,
        py: Python<'a>,
        chat: Chat,
        text: String,
        parse_mode: Option<&str>,
        reply_to: Option<i32>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        let input = InputMessage::new().reply_to(reply_to);
        let input = match parse_mode {
            None => input.text(text),
            Some("markdown") => input.markdown(text),
            Some("html") => input.html(text),
            _ => {
                return Err(PyValueError::new_err(
                    "expected 'markdown', 'html', or None",
                ));
            }
        };
        run(py, async move {
            Ok(Message(c.send_message(&chat.key(), input).await?))
        })
    }
    #[pyo3(signature=(chat, path, caption=String::new(), *, photo=false))]
    fn send_file<'a>(
        &self,
        py: Python<'a>,
        chat: Chat,
        path: PathBuf,
        caption: String,
        photo: bool,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(Message(
                c.send_file(&chat.key(), &path, &caption, photo).await?,
            ))
        })
    }
    #[pyo3(signature=(chat, file_id, caption=String::new(), *, spoiler=false))]
    fn send_cached_media<'a>(
        &self,
        py: Python<'a>,
        chat: Chat,
        file_id: String,
        caption: String,
        spoiler: bool,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(Message(
                c.send_cached_media(&chat.key(), &file_id, &caption, spoiler)
                    .await?,
            ))
        })
    }
    #[pyo3(signature=(chat, limit=100))]
    fn get_chat_history<'a>(&self, py: Python<'a>, chat: Chat, limit: usize) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.history(&chat.key(), limit)
                .await?
                .into_iter()
                .map(Message)
                .collect::<Vec<_>>())
        })
    }
    fn get_messages<'a>(&self, py: Python<'a>, chat: Chat, ids: Vec<i32>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            let peer = c.resolve_peer(&chat.key()).await?;
            Ok(c.raw()
                .get_messages_by_id(peer, &ids)
                .await?
                .into_iter()
                .map(|m| m.map(Message))
                .collect::<Vec<_>>())
        })
    }
    fn forward_messages<'a>(
        &self,
        py: Python<'a>,
        chat: Chat,
        from_chat: Chat,
        ids: Vec<i32>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            let to = c.resolve_peer(&chat.key()).await?;
            let from = c.resolve_peer(&from_chat.key()).await?;
            Ok(c.raw()
                .forward_messages(to, &ids, from)
                .await?
                .into_iter()
                .map(|m| m.map(Message))
                .collect::<Vec<_>>())
        })
    }
    fn delete_messages<'a>(&self, py: Python<'a>, chat: Chat, ids: Vec<i32>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            let peer = c.resolve_peer(&chat.key()).await?;
            c.delete_messages(peer, &ids).await
        })
    }
    fn invoke_raw<'a>(&self, py: Python<'a>, request: Vec<u8>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            let bytes = c.invoke_raw(&request).await?;
            Ok(Python::attach(|py| {
                pyo3::types::PyBytes::new(py, &bytes).unbind()
            }))
        })
    }
    fn next_message<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { Ok(Message(c.next_message().await?)) })
    }
}

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("LAYER", dzgram::telegram::tl::LAYER)?;
    module.add_class::<FileId>()?;
    module.add_class::<FileUniqueId>()?;
    module.add_class::<Client>()?;
    module.add_class::<User>()?;
    module.add_class::<Dialog>()?;
    module.add_class::<Message>()
}
