use crate::crypto::AuthKey;
use crate::{PeerId, Result, tl};
use anyhow::{Context, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Read;
use zeroize::Zeroizing;
const MAX_SESSION: u64 = 64 << 20;

fn open_regular(path: &std::path::Path, lock: bool) -> Result<File> {
    if let Ok(meta) = path.symlink_metadata() {
        ensure!(meta.is_file(), "session and lock must be regular files");
    }
    let mut options = File::options();
    options.read(true).write(lock).create(lock).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "expected regular session file");
    #[cfg(unix)]
    if !lock {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.mode() & 0o077 == 0,
            "session must be private (chmod 600)"
        );
    }
    Ok(file)
}
use std::{
    collections::HashMap, fs::File, io::ErrorKind, net::SocketAddrV4, path::PathBuf, sync::Mutex,
};

#[derive(Default, Serialize, Deserialize)]
pub struct State {
    version: u8,
    pub home: i32,
    keys: HashMap<i32, (Zeroizing<String>, i64)>,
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
            let lock = open_regular(&path.with_extension("dzsession.lock"), true)?;
            lock.try_lock()
                .context("session already in use or unavailable")?;
            match open_regular(&path, false) {
                Ok(f) => {
                    ensure!(f.metadata()?.len() <= MAX_SESSION, "session exceeds 64 MiB");
                    let mut reader = std::io::BufReader::new(f.take(MAX_SESSION + 1));
                    data = serde_json::from_reader(&mut reader)
                        .context("invalid or incompatible session; use a new .dzsession path")?;
                    ensure!(reader.get_ref().limit() > 0, "session exceeds 64 MiB");
                    ensure!(
                        data.version == 1 && (1..=5).contains(&data.home),
                        "unsupported session"
                    );
                    for (&dc, (key, _)) in &data.keys {
                        ensure!(
                            (1..=5).contains(&dc)
                                && key.len() == 344
                                && Zeroizing::new(STANDARD.decode(key.as_bytes())?).len() == 256,
                            "invalid session key"
                        )
                    }
                    ensure!(
                        data.me.is_none_or(|id| id > 0)
                            && data.peers.iter().all(|(&id, peer)| PeerId::parse(peer)
                                == Some(PeerId(id))
                                && (peer["access_hash"].is_null() || peer["access_hash"].is_i64())),
                        "invalid session peer"
                    );
                    if let Some(u) = &data.updates {
                        ensure!(
                            ["pts", "qts", "date"].iter().all(|k| u[*k]
                                .as_i64()
                                .is_some_and(|n| (0..=i32::MAX as i64).contains(&n))),
                            "invalid update checkpoint"
                        );
                    }
                    ensure!(
                        data.channel_pts
                            .iter()
                            .all(|(&id, &pts)| id > 0 && pts >= 0),
                        "invalid channel checkpoint"
                    );
                }
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|io| io.kind() == ErrorKind::NotFound) => {}
                Err(e) => return Err(e),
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
        let data = self.data.lock().unwrap();
        let (key, salt) = data.keys.get(&dc)?;
        let bytes = Zeroizing::new(STANDARD.decode(key.as_bytes()).ok()?);
        Some((
            AuthKey::from_bytes(bytes.as_slice().try_into().ok()?),
            *salt,
        ))
    }
    pub fn set_key(&self, dc: i32, key: &AuthKey, salt: i64) -> Result<()> {
        self.data
            .lock()
            .unwrap()
            .keys
            .insert(dc, (Zeroizing::new(tl::binary(key.as_bytes())), salt));
        self.save(false)
    }
    pub fn save(&self, release: bool) -> Result<()> {
        let mut guard = self.file.lock().unwrap();
        if let Some((path, _)) = &*guard {
            let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            serde_json::to_writer(&mut tmp, &*self.data.lock().unwrap())?;
            ensure!(
                tmp.as_file().metadata()?.len() <= MAX_SESSION,
                "session exceeds 64 MiB"
            );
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_peers_and_checkpoints() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("bad.dzsession");
        let store = Store::open(Some(path.clone()))?;
        store
            .data
            .lock()
            .unwrap()
            .peers
            .insert(1, serde_json::json!({"_":"user","id":2}));
        store.save(false)?;
        // Release the lock without persisting a new copy.
        drop(store);
        assert!(Store::open(Some(path.clone())).is_err());
        std::fs::remove_file(&path)?;
        let store = Store::open(Some(path.clone()))?;
        store.data.lock().unwrap().updates = Some(serde_json::json!({"pts":-1,"qts":0,"date":1}));
        store.save(true)?;
        assert!(Store::open(Some(path)).is_err());
        Ok(())
    }
    #[test]
    fn reject_oversize_and_non_regular() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.dzsession");
        std::fs::create_dir(&path)?;
        assert!(Store::open(Some(path.clone())).is_err());
        std::fs::remove_dir(&path)?;
        Store::open(Some(path.clone()))?.save(true)?;
        File::options()
            .write(true)
            .open(&path)?
            .set_len(MAX_SESSION + 1)?;
        assert!(Store::open(Some(path)).is_err());
        Ok(())
    }
    #[cfg(unix)]
    #[test]
    fn reject_shared_files_and_links() -> Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.dzsession");
        Store::open(Some(path.clone()))?.save(true)?;
        assert_eq!(path.metadata()?.permissions().mode() & 0o077, 0);
        let alias = dir.path().join("alias.dzsession");
        symlink(&path, &alias)?;
        assert!(Store::open(Some(alias)).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))?;
        assert!(Store::open(Some(path)).is_err());
        Ok(())
    }
}
