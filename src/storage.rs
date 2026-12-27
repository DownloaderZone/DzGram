use crate::crypto::AuthKey;
use crate::{Result, tl};
use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap, fs::File, io::ErrorKind, net::SocketAddrV4, path::PathBuf, sync::Mutex,
};

#[derive(Default, Serialize, Deserialize)]
pub struct State {
    version: u8,
    pub home: i32,
    keys: HashMap<i32, (String, i64)>,
    pub peers: HashMap<i64, Value>,
    pub me: Option<i64>,
    pub updates: Option<Value>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub channel_pts: HashMap<i64, i32>,
}
impl State {
    pub fn keys_present(&self, dc: i32) -> bool {
        self.keys.contains_key(&dc)
    }
}
pub struct Store {
    pub missed_updates: std::sync::atomic::AtomicBool,
    pub data: Mutex<State>,
    pub media_routes: Mutex<HashMap<i32, SocketAddrV4>>,
    file: Mutex<Option<(PathBuf, File)>>,
}
impl Store {
    pub fn open(path: Option<PathBuf>) -> Result<Self> {
        let mut data = State {
            version: 1,
            home: 2,
            ..State::default()
        };
        let mut file = None;
        if let Some(path) = path {
            ensure!(
                path.extension().is_some_and(|ext| ext == "dzsession"),
                "expected a .dzsession path"
            );
            let path = std::path::absolute(path)?;
            let lock = File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path.with_extension("dzsession.lock"))?;
            lock.try_lock()
                .context("session already in use or unavailable")?;
            match File::open(&path) {
                Ok(f) => {
                    data = serde_json::from_reader(f)
                        .context("invalid or incompatible session; use a new .dzsession path")?;
                    ensure!(
                        data.version == 1 && (1..=5).contains(&data.home),
                        "unsupported session"
                    );
                    for (&dc, (key, _)) in &data.keys {
                        ensure!(
                            (1..=5).contains(&dc)
                                && tl::bytes(&Value::String(key.clone()))?.len() == 256,
                            "invalid session key"
                        )
                    }
                    ensure!(
                        data.channel_pts
                            .iter()
                            .all(|(&id, &pts)| id > 0 && pts >= 0),
                        "invalid channel checkpoint"
                    );
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            file = Some((path, lock))
        }
        Ok(Self {
            missed_updates: false.into(),
            data: Mutex::new(data),
            media_routes: Mutex::default(),
            file: Mutex::new(file),
        })
    }
    pub fn key(&self, dc: i32) -> Option<(AuthKey, i64)> {
        let (key, salt) = self.data.lock().unwrap().keys.get(&dc)?.clone();
        Some((
            AuthKey::from_bytes(tl::bytes(&Value::String(key)).ok()?.try_into().ok()?),
            salt,
        ))
    }
    pub fn set_key(&self, dc: i32, key: &AuthKey, salt: i64) -> Result<()> {
        self.data
            .lock()
            .unwrap()
            .keys
            .insert(dc, (tl::binary(key.as_bytes()), salt));
        self.save(false)
    }
    pub fn save(&self, release: bool) -> Result<()> {
        let mut guard = self.file.lock().unwrap();
        if let Some((path, _)) = &*guard {
            let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            serde_json::to_writer(&mut tmp, &*self.data.lock().unwrap())?;
            tmp.as_file().sync_all()?;
            tmp.persist(path)?;
            #[cfg(unix)]
            File::open(path.parent().context("missing session parent")?)?.sync_all()?;
            if release {
                guard.take();
            }
        }
        Ok(())
    }
}
