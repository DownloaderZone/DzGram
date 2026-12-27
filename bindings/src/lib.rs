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
}

impl From<dzgram::User> for User {
    fn from(user: dzgram::User) -> Self {
        Self {
            id: user.id().bare_id_unchecked(),
            username: user.username().map(String::from),
            first_name: user.first_name().map(String::from),
            last_name: user.last_name().map(String::from),
            is_bot: user.is_bot(),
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
        run(py, async move { c.check_password(&password).await })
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
