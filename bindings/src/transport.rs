//! Adapter for named Python clients. SQLite remains the sole persistent store;
//! the pool owns a single in-memory datacenter and performs no Python callbacks.
use crate::Awaitable;
use dzgram::telegram::{
    InvocationError, SenderPool,
    sender::{ConnectionParams, NoRetries, SenderPoolHandle},
    session::{SessionData, storages::MemorySession, updates::UpdatesLike},
    tl::{self, Serializable},
};
use pyo3::{
    exceptions::{PyConnectionError, PyValueError},
    prelude::*,
    types::PyBytes,
};
use pyo3_async_runtimes::tokio::future_into_py;
use std::{net::SocketAddr, sync::Arc};
use tokio::{
    sync::{Mutex, mpsc},
    task::JoinHandle,
};

#[pyclass(frozen, module = "dzgram._native")]
pub struct Transport {
    dc: i32,
    sender: SenderPoolHandle,
    updates: Arc<Mutex<mpsc::Receiver<UpdatesLike>>>,
    runner: JoinHandle<()>,
}

fn binary(data: &[u8]) -> Py<PyBytes> {
    Python::attach(|py| PyBytes::new(py, data).unbind())
}

#[pymethods]
impl Transport {
    #[staticmethod]
    fn open(
        py: Python<'_>,
        api_id: i32,
        dc: i32,
        key: Vec<u8>,
        device: (String, String, String, String, String),
        ipv6: bool,
        endpoint: Option<(String, u16)>,
    ) -> Awaitable<'_> {
        let mut data = SessionData {
            home_dc: dc,
            ..Default::default()
        };
        let option = data
            .dc_options
            .get_mut(&dc)
            .ok_or_else(|| PyValueError::new_err("unknown Telegram datacenter"))?;
        option.auth_key = Some(
            key.try_into()
                .map_err(|_| PyValueError::new_err("invalid authorization length"))?,
        );
        if let Some((address, port)) = endpoint {
            let ip = address
                .parse()
                .map_err(|_| PyValueError::new_err("invalid datacenter address"))?;
            match SocketAddr::new(ip, port) {
                SocketAddr::V4(addr) if !ipv6 => option.ipv4 = addr,
                SocketAddr::V6(addr) if ipv6 => option.ipv6 = addr,
                _ => return Err(PyValueError::new_err("datacenter address family mismatch")),
            }
        }
        future_into_py(py, async move {
            let (device_model, system_version, app_version, system_lang_code, lang_code) = device;
            let params = ConnectionParams {
                device_model,
                system_version,
                app_version,
                system_lang_code,
                lang_code,
                use_ipv6: ipv6,
                replace_expired_key: false,
                retry_policy: Box::new(NoRetries),
                ..Default::default()
            };
            let SenderPool {
                runner,
                handle,
                updates,
            } = SenderPool::with_configuration(Arc::new(MemorySession::from(data)), api_id, params);
            Ok(Self {
                dc,
                sender: handle.thin,
                updates: Arc::new(Mutex::new(updates)),
                runner: tokio::spawn(runner.run()),
            })
        })
    }

    fn request<'a>(&self, py: Python<'a>, body: Vec<u8>) -> Awaitable<'a> {
        let sender = self.sender.clone();
        let dc = self.dc;
        future_into_py(py, async move {
            let bytes = match sender.raw_invoke_in_dc(dc, body).await {
                Ok(bytes) => bytes,
                Err(InvocationError::Rpc(error)) => {
                    let mut message = error.name;
                    if let Some(value) = error.value {
                        message.push_str(&format!("_{value}"));
                    }
                    tl::enums::RpcError::Error(tl::types::RpcError {
                        error_code: error.code,
                        error_message: message,
                    })
                    .to_bytes()
                }
                Err(error) => return Err(PyConnectionError::new_err(error.to_string())),
            };
            Ok(binary(&bytes))
        })
    }

    fn next_updates<'a>(&self, py: Python<'a>) -> Awaitable<'a> {
        let updates = self.updates.clone();
        future_into_py(py, async move {
            let mut rx = updates.lock().await;
            while let Some(item) = rx.recv().await {
                let batch = match item {
                    UpdatesLike::Updates(batch) => batch,
                    UpdatesLike::InvitedUsers(result) => result.updates,
                    UpdatesLike::ChatInviteJoinResult(result) => result.updates,
                    UpdatesLike::ConnectionClosed | UpdatesLike::MalformedUpdates => {
                        tl::enums::Updates::TooLong
                    }
                    _ => continue,
                };
                return Ok(Some(binary(&batch.to_bytes())));
            }
            Ok(None)
        })
    }

    fn close(&self) {
        self.sender.quit();
        self.runner.abort();
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        self.close();
    }
}
