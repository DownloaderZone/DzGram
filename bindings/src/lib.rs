use dzgram::{InputMessage, Result};
use pyo3::{
    exceptions::{PyRuntimeError, PyValueError},
    prelude::*,
};
use pyo3_async_runtimes::tokio::future_into_py;
use std::{path::PathBuf, sync::Arc};

type Awaitable<'py> = PyResult<Bound<'py, PyAny>>;
#[pyfunction]
fn _tl_schema() -> &'static str {
    dzgram::tl::api_schema()
}
fn tl_input(data: &str) -> PyResult<serde_json::Value> {
    if data.len() > 8 << 20 {
        return Err(PyValueError::new_err("oversized TL representation"));
    }
    serde_json::from_str(data).map_err(|_| PyValueError::new_err("invalid TL representation"))
}
#[pyfunction]
fn _tl_write<'a>(py: Python<'a>, data: &str) -> PyResult<Bound<'a, pyo3::types::PyBytes>> {
    let bytes =
        dzgram::tl::request(&tl_input(data)?).map_err(|e| PyValueError::new_err(e.to_string()))?;
    Ok(pyo3::types::PyBytes::new(py, &bytes))
}
fn raw_result(value: serde_json::Value) -> Result<Py<PyAny>> {
    let data = zeroize::Zeroizing::new(serde_json::to_string(&value)?);
    Ok(Python::attach(|py| -> PyResult<_> {
        Ok(py
            .import("dzgram.raw")?
            .getattr("_decode")?
            .call1((data.as_str(),))?
            .unbind())
    })?)
}
fn record(value: serde_json::Value, client: Option<Py<Client>>) -> Result<Py<PyAny>> {
    let data = zeroize::Zeroizing::new(serde_json::to_string(&value)?);
    Ok(Python::attach(|py| -> PyResult<_> {
        Ok(py
            .import("dzgram.types")?
            .getattr("_decode")?
            .call1((data.as_str(), client))?
            .unbind())
    })?)
}

#[derive(FromPyObject)]
struct PhoneContact {
    client_id: i64,
    phone: String,
    first_name: String,
    last_name: String,
}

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
#[derive(FromPyObject)]
enum MessageIds {
    One(i32),
    Many(Vec<i32>),
}
impl MessageIds {
    fn ids(self) -> Vec<i32> {
        match self {
            Self::One(id) => vec![id],
            Self::Many(ids) => ids,
        }
    }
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

#[pyclass(frozen, dict, module = "dzgram")]
struct Message(dzgram::Message);

#[pymethods]
impl Message {
    #[getter]
    fn _media(&self) -> PyResult<Option<Py<PyAny>>> {
        self.0
            .media()
            .cloned()
            .map(raw_result)
            .transpose()
            .map_err(|e| PyValueError::new_err(e.to_string()))
    }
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

#[pyclass(frozen, dict, module = "dzgram")]
struct Client(Arc<dzgram::Client>);

#[pymethods]
impl Client {
    fn _stream_part<'a>(
        &self,
        py: Python<'a>,
        dc: i32,
        location: &str,
        index: u32,
    ) -> Awaitable<'a> {
        let client = self.0.clone();
        let location = tl_input(location)?;
        run(py, async move {
            let bytes = client.stream_part(dc, location, index).await?;
            Ok(Python::attach(|py| {
                pyo3::types::PyBytes::new(py, &bytes).unbind()
            }))
        })
    }
    fn _upload<'a>(&self, py: Python<'a>, path: PathBuf) -> Awaitable<'a> {
        let client = self.0.clone();
        run(
            py,
            async move { raw_result(client.save_file(&path).await?) },
        )
    }
    fn _message(&self, data: &str) -> PyResult<Option<Message>> {
        Ok(dzgram::Message::from_value(&self.0, tl_input(data)?).map(Message))
    }
    fn _dialogs(&self, data: &str) -> PyResult<Vec<Dialog>> {
        Ok(dzgram::Client::peers(&tl_input(data)?)
            .map_err(|e| PyValueError::new_err(e.to_string()))?
            .iter()
            .map(Dialog::from)
            .collect())
    }
    fn _users(&self, data: &str) -> PyResult<Vec<User>> {
        Ok(dzgram::Client::peers(&tl_input(data)?)
            .map_err(|e| PyValueError::new_err(e.to_string()))?
            .into_iter()
            .map(User::from)
            .collect())
    }
    fn _formatted(&self, text: &str, mode: &str) -> PyResult<Py<PyAny>> {
        if text.len() > 1 << 20 {
            return Err(PyValueError::new_err("text exceeds TL limits"));
        }
        let input = dzgram::InputMessage::new();
        let value = match mode {
            "html" => input.html(text),
            "markdown" => input.markdown(text),
            _ => return Err(PyValueError::new_err("unsupported parse mode")),
        };
        raw_result(value.into_formatted_text()).map_err(|e| PyValueError::new_err(e.to_string()))
    }
    #[classattr]
    fn get_bot_commands(py: Python<'_>) -> PyResult<Py<PyAny>> {
        bot_method(py, "get_bot_commands")
    }
    #[classattr]
    fn set_bot_commands(py: Python<'_>) -> PyResult<Py<PyAny>> {
        bot_method(py, "set_bot_commands")
    }
    #[classattr]
    fn delete_bot_commands(py: Python<'_>) -> PyResult<Py<PyAny>> {
        bot_method(py, "delete_bot_commands")
    }
    #[classattr]
    fn get_chat_menu_button(py: Python<'_>) -> PyResult<Py<PyAny>> {
        bot_method(py, "get_chat_menu_button")
    }
    #[classattr]
    fn set_chat_menu_button(py: Python<'_>) -> PyResult<Py<PyAny>> {
        bot_method(py, "set_chat_menu_button")
    }
    #[classattr]
    fn ask(py: Python<'_>) -> PyResult<Py<PyAny>> {
        listener(py, "ask")
    }
    #[classattr]
    fn listen(py: Python<'_>) -> PyResult<Py<PyAny>> {
        listener(py, "listen")
    }
    #[classattr]
    fn wait_for_message(py: Python<'_>) -> PyResult<Py<PyAny>> {
        listener(py, "wait_for_message")
    }
    #[classattr]
    fn wait_for_callback_query(py: Python<'_>) -> PyResult<Py<PyAny>> {
        listener(py, "wait_for_callback_query")
    }
    #[classattr]
    fn get_many_listeners_matching_with_data(py: Python<'_>) -> PyResult<Py<PyAny>> {
        listener(py, "get_many_listeners_matching_with_data")
    }
    #[classattr]
    fn get_many_listeners_matching_with_identifier_pattern(py: Python<'_>) -> PyResult<Py<PyAny>> {
        listener(py, "get_many_listeners_matching_with_identifier_pattern")
    }
    #[classattr]
    fn get_listener_matching_with_data(py: Python<'_>) -> PyResult<Py<PyAny>> {
        listener(py, "get_listener_matching_with_data")
    }
    #[classattr]
    fn get_listener_matching_with_identifier_pattern(py: Python<'_>) -> PyResult<Py<PyAny>> {
        listener(py, "get_listener_matching_with_identifier_pattern")
    }
    #[classattr]
    fn register_next_step_handler(py: Python<'_>) -> PyResult<Py<PyAny>> {
        listener(py, "register_next_step_handler")
    }
    #[classattr]
    fn remove_listener(py: Python<'_>) -> PyResult<Py<PyAny>> {
        listener(py, "remove_listener")
    }
    #[classattr]
    fn stop_listener(py: Python<'_>) -> PyResult<Py<PyAny>> {
        listener(py, "stop_listener")
    }
    #[classattr]
    fn stop_listening(py: Python<'_>) -> PyResult<Py<PyAny>> {
        listener(py, "stop_listening")
    }
    #[classattr]
    fn add_handler(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "add_handler")
    }
    #[classattr]
    fn remove_handler(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "remove_handler")
    }
    #[classattr]
    fn initialize(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "initialize")
    }
    #[classattr]
    fn terminate(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "terminate")
    }
    #[classattr]
    fn start(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "start")
    }
    #[classattr]
    fn stop(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "stop")
    }
    #[classattr]
    fn run(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "run")
    }
    #[classattr]
    fn connect(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "connect")
    }
    #[classattr]
    fn disconnect(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "disconnect")
    }
    #[classattr]
    fn on_message(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_message")
    }
    #[classattr]
    fn on_raw_update(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_raw_update")
    }
    #[classattr]
    fn on_disconnect(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_disconnect")
    }
    #[classattr]
    fn on_edited_message(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_edited_message")
    }
    #[classattr]
    fn on_deleted_messages(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_deleted_messages")
    }
    #[classattr]
    fn on_callback_query(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_callback_query")
    }
    #[classattr]
    fn on_chat_join_request(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_chat_join_request")
    }
    #[classattr]
    fn on_chat_member_updated(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_chat_member_updated")
    }
    #[classattr]
    fn on_chosen_inline_result(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_chosen_inline_result")
    }
    #[classattr]
    fn on_inline_query(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_inline_query")
    }
    #[classattr]
    fn on_bot_business_connection(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_bot_business_connection")
    }
    #[classattr]
    fn on_bot_purchased_paid_media(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_bot_purchased_paid_media")
    }
    #[classattr]
    fn on_managed_bot(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_managed_bot")
    }
    #[classattr]
    fn on_message_reaction_count_updated(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_message_reaction_count_updated")
    }
    #[classattr]
    fn on_message_reaction_updated(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_message_reaction_updated")
    }
    #[classattr]
    fn on_poll(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_poll")
    }
    #[classattr]
    fn on_pre_checkout_query(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_pre_checkout_query")
    }
    #[classattr]
    fn on_shipping_query(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_shipping_query")
    }
    #[classattr]
    fn on_story(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_story")
    }
    #[classattr]
    fn on_user_status(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_user_status")
    }
    #[classattr]
    fn on_widget_query(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "on_widget_query")
    }
    #[getter]
    fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
    fn _next_event<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            let update = c.next_update().await?;
            let (users, chats) = c.update_peers(&update);
            let raw = raw_result(serde_json::json!([update, users, chats]))?;
            Ok((raw, c.update_message(update).map(Message)))
        })
    }
    fn __aenter__<'a>(slf: Py<Self>, py: Python<'a>) -> Awaitable<'a> {
        run(py, async move { Ok(slf) })
    }
    fn __aexit__<'a>(
        slf: &Bound<'a, Self>,
        py: Python<'a>,
        exc_type: &Bound<'a, PyAny>,
        exc: &Bound<'a, PyAny>,
        tb: &Bound<'a, PyAny>,
    ) -> Awaitable<'a> {
        let _ = (exc_type, exc, tb);
        handler(py, "close")?.bind(py).call1((slf,))
    }
    #[staticmethod]
    #[pyo3(signature=(api_id, api_hash, session=None, *, transfer_window=16, media_connections=8, session_key=None))]
    fn open<'a>(
        py: Python<'a>,
        api_id: i32,
        api_hash: String,
        session: Option<PathBuf>,
        transfer_window: usize,
        media_connections: usize,
        session_key: Option<&[u8]>,
    ) -> Awaitable<'a> {
        let session_key = session_key
            .map(|key| {
                <[u8; 32]>::try_from(key)
                    .map(zeroize::Zeroizing::new)
                    .map_err(|_| {
                        PyValueError::new_err("session_key must contain exactly 32 random bytes")
                    })
            })
            .transpose()?;
        run(py, async move {
            Ok(Self(Arc::new(
                dzgram::Client::open_with_session_key(
                    api_id,
                    api_hash,
                    session,
                    transfer_window,
                    media_connections,
                    session_key,
                )
                .await?,
            )))
        })
    }

    fn flush_session<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.flush_session().await })
    }
    #[classattr]
    fn close(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "close")
    }
    fn _close<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.close().await })
    }
    fn is_authorized<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.is_authorized().await })
    }
    fn _start_bot<'a>(&self, py: Python<'a>, token: String) -> Awaitable<'a> {
        let token = zeroize::Zeroizing::new(token);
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
    #[pyo3(signature=(phone, previous=None))]
    fn _login_code<'a>(
        &self,
        py: Python<'a>,
        phone: String,
        previous: Option<String>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        let phone = zeroize::Zeroizing::new(phone);
        let previous = previous.map(zeroize::Zeroizing::new);
        run(py, async move {
            raw_result(
                c.login_code(&phone, previous.as_ref().map(|s| s.as_str()))
                    .await?,
            )
        })
    }
    fn _finish_registration<'a>(&self, py: Python<'a>, data: &str) -> Awaitable<'a> {
        let c = self.0.clone();
        let request = tl_input(data)?;
        run(py, async move {
            Ok(User::from(c.finish_registration(request).await?))
        })
    }
    fn _log_out<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.log_out().await })
    }
    fn export_session_string<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.export_session_string().await })
    }
    fn _proof<'a>(&self, py: Python<'a>, password: String) -> Awaitable<'a> {
        let c = self.0.clone();
        let p = zeroize::Zeroizing::new(password);
        run(py, async move { raw_result(c.password_proof(&p).await?) })
    }
    #[pyo3(signature=(current,new,hint,email))]
    fn _password_settings<'a>(
        &self,
        py: Python<'a>,
        current: Option<String>,
        new: Option<String>,
        hint: String,
        email: Option<String>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        let current = current.map(zeroize::Zeroizing::new);
        let new = new.map(zeroize::Zeroizing::new);
        run(py, async move {
            c.update_cloud_password(
                current.as_ref().map(|s| s.as_str()),
                new.as_ref().map(|s| s.as_str()),
                &hint,
                email.as_deref(),
            )
            .await
        })
    }
    fn send_code_info<'a>(&self, py: Python<'a>, phone: String) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.send_code_info(&phone).await })
    }
    #[pyo3(signature=(code,challenge=None))]
    fn _sign_in<'a>(
        &self,
        py: Python<'a>,
        code: String,
        challenge: Option<(String, String)>,
    ) -> Awaitable<'a> {
        let code = zeroize::Zeroizing::new(code);
        let c = self.0.clone();
        let challenge =
            challenge.map(|(p, h)| (zeroize::Zeroizing::new(p), zeroize::Zeroizing::new(h)));
        run(py, async move {
            c.sign_in_code(
                &code,
                challenge.as_ref().map(|(p, h)| (p.as_str(), h.as_str())),
            )
            .await
        })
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
    fn get_active_sessions<'a>(slf: Py<Self>, py: Python<'a>) -> Awaitable<'a> {
        let c = slf.borrow(py).0.clone();
        run(py, async move {
            record(c.get_active_sessions().await?, Some(slf))
        })
    }
    fn accept_terms_of_service<'a>(
        &self,
        py: Python<'a>,
        terms_of_service_id: String,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.accept_terms_of_service(&terms_of_service_id).await
        })
    }
    fn send_recovery_code<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.send_recovery_code().await })
    }
    #[pyo3(signature=(user_id,first_name,last_name="",phone_number="",share_phone_number=false))]
    fn add_contact<'a>(
        &self,
        py: Python<'a>,
        user_id: Chat,
        first_name: String,
        last_name: &str,
        phone_number: &str,
        share_phone_number: bool,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        let (last, phone) = (last_name.to_owned(), phone_number.to_owned());
        run(py, async move {
            Ok(User::from(
                c.add_contact(
                    &user_id.key(),
                    &first_name,
                    &last,
                    &phone,
                    share_phone_number,
                )
                .await?,
            ))
        })
    }
    fn delete_contacts<'a>(&self, py: Python<'a>, user_ids: Users) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            let single = matches!(user_ids, Users::One(_));
            let Some(users) = c.delete_contacts(&user_ids.keys()).await? else {
                return Ok(None);
            };
            let mut users = users.into_iter().map(User::from);
            if single {
                Ok(users
                    .next()
                    .map(|u| Python::attach(|py| Py::new(py, u).map(Py::into_any)))
                    .transpose()?)
            } else {
                Ok(Some(Python::attach(|py| {
                    pyo3::types::PyList::new(py, users).map(|list| list.into_any().unbind())
                })?))
            }
        })
    }
    fn import_contacts<'a>(&self, py: Python<'a>, contacts: Vec<PhoneContact>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            let contacts = contacts
                .into_iter()
                .map(|p| dzgram::PhoneContact {
                    client_id: p.client_id,
                    phone: p.phone,
                    first_name: p.first_name,
                    last_name: p.last_name,
                })
                .collect::<Vec<_>>();
            record(c.import_contacts(&contacts).await?, None)
        })
    }
    fn import_card<'a>(&self, py: Python<'a>, export_card: Vec<i32>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(User::from(c.import_card(&export_card).await?))
        })
    }
    #[pyo3(signature=(revoke=false,temporary=false))]
    fn export_no_paid_messages_token<'a>(
        &self,
        py: Python<'a>,
        revoke: bool,
        temporary: bool,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            record(
                c.export_no_paid_messages_token(revoke, temporary).await?,
                None,
            )
        })
    }
    fn import_no_paid_messages_token<'a>(
        &self,
        py: Python<'a>,
        user_id: Chat,
        token: String,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        let token = zeroize::Zeroizing::new(token);
        run(py, async move {
            Ok(User::from(
                c.import_no_paid_messages_token(&user_id.key(), &token)
                    .await?,
            ))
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
    #[pyo3(signature=(user_id,my_stories_from=None))]
    fn block_user<'a>(
        &self,
        py: Python<'a>,
        user_id: Chat,
        my_stories_from: Option<bool>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.set_blocked_scope(&user_id.key(), true, my_stories_from.unwrap_or(false))
                .await
        })
    }
    #[pyo3(signature=(user_id,my_stories_from=None))]
    fn unblock_user<'a>(
        &self,
        py: Python<'a>,
        user_id: Chat,
        my_stories_from: Option<bool>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.set_blocked_scope(&user_id.key(), false, my_stories_from.unwrap_or(false))
                .await
        })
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
        self._start_bot(py, bot_token)
    }
    fn get_me<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { Ok(User::from(c.raw().get_me().await?)) })
    }
    #[pyo3(signature=(query,limit=10,personalize_result=false))]
    fn search_chats<'a>(
        &self,
        py: Python<'a>,
        query: String,
        limit: i32,
        personalize_result: bool,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.search_chats(&query, limit, personalize_result)
                .await?
                .iter()
                .map(Dialog::from)
                .collect::<Vec<_>>())
        })
    }
    #[pyo3(signature=(chat_id,for_paid_reactions=None,for_live_stories=None))]
    fn get_send_as_chats<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        for_paid_reactions: Option<bool>,
        for_live_stories: Option<bool>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.get_send_as_chats(
                &chat_id.key(),
                for_paid_reactions.unwrap_or(false),
                for_live_stories.unwrap_or(false),
            )
            .await?
            .iter()
            .map(Dialog::from)
            .collect::<Vec<_>>())
        })
    }
    #[pyo3(signature=(is_inactive_chat=false,is_my_public_has_username=true,is_my_public_location_based=false,check_created_my_public_chat_limit=false,is_suitable_for_my_personal_chat=false))]
    fn get_created_chats<'a>(
        &self,
        py: Python<'a>,
        is_inactive_chat: bool,
        is_my_public_has_username: bool,
        is_my_public_location_based: bool,
        check_created_my_public_chat_limit: bool,
        is_suitable_for_my_personal_chat: bool,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            let mut peers = c
                .get_created_chats(
                    is_inactive_chat,
                    is_my_public_location_based,
                    check_created_my_public_chat_limit,
                    is_suitable_for_my_personal_chat,
                )
                .await?;
            if !is_inactive_chat && !is_my_public_has_username {
                peers.retain(|p| p.username().is_none())
            }
            Ok(peers.iter().map(Dialog::from).collect::<Vec<_>>())
        })
    }
    fn get_chat_members_count<'a>(&self, py: Python<'a>, chat_id: Chat) -> Awaitable<'a> {
        let c = self.0.clone();
        run(
            py,
            async move { c.get_chat_members_count(&chat_id.key()).await },
        )
    }
    #[pyo3(signature=(chat_id=None))]
    fn set_personal_chat<'a>(&self, py: Python<'a>, chat_id: Option<Chat>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.set_personal_chat(chat_id.map(Chat::key).as_deref()).await
        })
    }
    #[pyo3(signature=(title,description="",message_auto_delete_time=0))]
    fn create_channel<'a>(
        &self,
        py: Python<'a>,
        title: String,
        description: &str,
        message_auto_delete_time: i32,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        let description = description.to_owned();
        run(py, async move {
            Ok(Dialog::from(
                &c.create_channel(
                    &title,
                    &description,
                    message_auto_delete_time,
                    false,
                    false,
                    false,
                )
                .await?,
            ))
        })
    }
    #[pyo3(signature=(title,description="",message_auto_delete_time=0,is_forum=false,for_import=false))]
    fn create_supergroup<'a>(
        &self,
        py: Python<'a>,
        title: String,
        description: &str,
        message_auto_delete_time: i32,
        is_forum: bool,
        for_import: bool,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        let description = description.to_owned();
        run(py, async move {
            Ok(Dialog::from(
                &c.create_channel(
                    &title,
                    &description,
                    message_auto_delete_time,
                    true,
                    is_forum,
                    for_import,
                )
                .await?,
            ))
        })
    }
    fn join_chat<'a>(&self, py: Python<'a>, chat_id: Chat) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(Dialog::from(&c.join_chat(&chat_id.key()).await?))
        })
    }
    #[pyo3(signature=(chat_id,delete=false))]
    fn leave_chat<'a>(&self, py: Python<'a>, chat_id: Chat, delete: bool) -> Awaitable<'a> {
        let c = self.0.clone();
        run(
            py,
            async move { c.leave_chat(&chat_id.key(), delete).await },
        )
    }
    fn delete_channel<'a>(&self, py: Python<'a>, chat_id: Chat) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { c.delete_channel(&chat_id.key()).await })
    }
    fn delete_supergroup<'a>(&self, py: Python<'a>, chat_id: Chat) -> Awaitable<'a> {
        self.delete_channel(py, chat_id)
    }
    fn delete_user_history<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        user_id: Chat,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.delete_user_history(&chat_id.key(), &user_id.key()).await
        })
    }
    fn set_chat_member_tag<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        user_id: Chat,
        tag: String,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.set_chat_member_tag(&chat_id.key(), &user_id.key(), &tag)
                .await
        })
    }
    fn delete_forum_topic<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_thread_id: i32,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.delete_forum_topic(&chat_id.key(), message_thread_id)
                .await
        })
    }
    #[pyo3(signature=(chat_id,title,icon_color=None,icon_emoji_id=None,send_as=None))]
    fn create_forum_topic<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        title: String,
        icon_color: Option<i32>,
        icon_emoji_id: Option<i64>,
        send_as: Option<Chat>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.create_forum_topic(
                &chat_id.key(),
                &title,
                icon_color,
                icon_emoji_id,
                send_as.map(Chat::key).as_deref(),
            )
            .await?
            .map(Message))
        })
    }
    #[pyo3(signature=(chat_id,message_thread_id,name=None,icon_custom_emoji_id=None))]
    fn edit_forum_topic<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_thread_id: i32,
        name: Option<String>,
        icon_custom_emoji_id: Option<String>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.edit_forum_topic(
                &chat_id.key(),
                message_thread_id,
                name.as_deref(),
                icon_custom_emoji_id.map(|s| s.parse()).transpose()?,
                None,
                None,
            )
            .await?
            .map(Message))
        })
    }
    fn close_forum_topic<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_thread_id: i32,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.edit_forum_topic(
                &chat_id.key(),
                message_thread_id,
                None,
                None,
                Some(true),
                None,
            )
            .await?
            .map(Message))
        })
    }
    fn reopen_forum_topic<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_thread_id: i32,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.edit_forum_topic(
                &chat_id.key(),
                message_thread_id,
                None,
                None,
                Some(false),
                None,
            )
            .await?
            .map(Message))
        })
    }
    fn hide_forum_topic<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_thread_id: i32,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.edit_forum_topic(
                &chat_id.key(),
                message_thread_id,
                None,
                None,
                None,
                Some(true),
            )
            .await?
            .map(Message))
        })
    }
    fn unhide_forum_topic<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_thread_id: i32,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.edit_forum_topic(
                &chat_id.key(),
                message_thread_id,
                None,
                None,
                None,
                Some(false),
            )
            .await?
            .map(Message))
        })
    }
    fn get_media_group<'a>(&self, py: Python<'a>, chat_id: Chat, message_id: i32) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.get_media_group(&chat_id.key(), message_id)
                .await?
                .into_iter()
                .map(Message)
                .collect::<Vec<_>>())
        })
    }
    fn get_discussion_message<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_id: i32,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(Message(
                c.get_discussion_message(&chat_id.key(), message_id).await?,
            ))
        })
    }
    fn get_discussion_replies_count<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_id: i32,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.get_discussion_replies_count(&chat_id.key(), message_id)
                .await
        })
    }
    fn get_chat_pinned_message<'a>(&self, py: Python<'a>, chat_id: Chat) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(c.get_chat_pinned_message(&chat_id.key())
                .await?
                .map(Message))
        })
    }
    fn get_callback_query_message<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_id: i32,
        callback_query_id: i64,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            Ok(
                c.get_callback_query_message(&chat_id.key(), message_id, callback_query_id)
                    .await?
                    .map(Message),
            )
        })
    }
    #[pyo3(signature=(chat_id,message_ids,force_read=true))]
    fn view_messages<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_ids: MessageIds,
        force_read: bool,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.view_messages(&chat_id.key(), &message_ids.ids(), force_read)
                .await
        })
    }
    #[pyo3(signature=(chat_id,action,progress=0,message_thread_id=None))]
    fn send_chat_action<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        action: String,
        progress: i32,
        message_thread_id: Option<i32>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            c.send_chat_action(&chat_id.key(), &action, progress, message_thread_id)
                .await
        })
    }
    #[pyo3(signature=(chat_id,limit=0))]
    fn get_forum_topics<'a>(
        slf: Py<Self>,
        py: Python<'a>,
        chat_id: Chat,
        limit: usize,
    ) -> PyResult<Bound<'a, PyAny>> {
        py.import("dzgram.types")?
            .getattr("_topics")?
            .call1((slf, chat_id.key(), limit))
    }
    #[pyo3(signature=(chat,offset,limit,query=String::new()))]
    fn _topic_page<'a>(
        &self,
        py: Python<'a>,
        chat: Chat,
        offset: (i32, i32, i32),
        limit: usize,
        query: String,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            record(
                c.forum_page(&chat.key(), None, &query, offset, limit)
                    .await?,
                None,
            )
        })
    }
    fn get_forum_topics_by_id<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        topic_ids: MessageIds,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            let single = matches!(topic_ids, MessageIds::One(_));
            let mut topics = c
                .forum_page(&chat_id.key(), Some(&topic_ids.ids()), "", (0, 0, 0), 100)
                .await?;
            if single {
                topics = topics
                    .get_mut(0)
                    .map(serde_json::Value::take)
                    .unwrap_or_default()
            }
            record(topics, None)
        })
    }
    fn get_forum_topic<'a>(
        &self,
        py: Python<'a>,
        chat_id: Chat,
        message_thread_ids: MessageIds,
    ) -> Awaitable<'a> {
        self.get_forum_topics_by_id(py, chat_id, message_thread_ids)
    }
    fn get_forum_topic_icon_stickers<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { record(c.get_stickers(None).await?, None) })
    }
    fn get_stickers<'a>(&self, py: Python<'a>, short_name: String) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            record(c.get_stickers(Some(&short_name)).await?, None)
        })
    }
    fn get_custom_emoji_stickers<'a>(
        &self,
        py: Python<'a>,
        custom_emoji_ids: Vec<String>,
    ) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            let ids = custom_emoji_ids
                .iter()
                .map(|s| s.parse::<i64>())
                .collect::<std::result::Result<Vec<_>, _>>()?;
            record(c.get_custom_emoji_stickers(&ids).await?, None)
        })
    }
    fn get_message_effects<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(
            py,
            async move { record(c.get_message_effects().await?, None) },
        )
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
    fn resolve_peer<'a>(&self, py: Python<'a>, peer_id: Chat) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move {
            raw_result(c.resolve_peer(&peer_id.key()).await?.input())
        })
    }
    fn invoke<'a>(&self, py: Python<'a>, query: &Bound<'a, PyAny>) -> Awaitable<'a> {
        let data = py
            .import("dzgram.raw")?
            .getattr("_encode")?
            .call1((query, true))?;
        let q = tl_input(data.extract::<&str>()?)?;
        let c = self.0.clone();
        run(py, async move { raw_result(c.invoke(&q).await?) })
    }
    fn invoke_raw<'a>(&self, py: Python<'a>, request: &[u8]) -> Awaitable<'a> {
        if request.len() > 1 << 20 {
            return Err(PyRuntimeError::new_err("TL request exceeds 1 MiB"));
        }
        let request = zeroize::Zeroizing::new(request.to_vec());
        let c = self.0.clone();
        run(py, async move {
            let bytes = c.invoke_raw(&request).await?;
            Ok(Python::attach(|py| {
                pyo3::types::PyBytes::new(py, &bytes).unbind()
            }))
        })
    }
    #[classattr]
    fn next_message(py: Python<'_>) -> PyResult<Py<PyAny>> {
        handler(py, "next_message")
    }
    fn _next_message<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let c = self.0.clone();
        run(py, async move { Ok(Message(c.next_message().await?)) })
    }
}

fn bot_method(py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
    Ok(py.import("dzgram.bots")?.getattr(name)?.unbind())
}
fn handler(py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
    Ok(py.import("dzgram.handlers")?.getattr(name)?.unbind())
}
fn listener(py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
    Ok(py.import("dzgram.listeners")?.getattr(name)?.unbind())
}

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_function(wrap_pyfunction!(_tl_schema, module)?)?;
    module.add_function(wrap_pyfunction!(_tl_write, module)?)?;
    module.add("LAYER", dzgram::telegram::tl::LAYER)?;
    module.add_class::<FileId>()?;
    module.add_class::<FileUniqueId>()?;
    module.add_class::<Client>()?;
    module.add_class::<User>()?;
    module.add_class::<Dialog>()?;
    module.add_class::<Message>()
}
