use crate::crypto::AuthKey;
use crate::{PeerId, Result, tl};
use anyhow::{Context, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use chacha20poly1305::{AeadInPlace, KeyInit, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Read, Write};
use zeroize::Zeroizing;
const MAX_SESSION: u64 = 64 << 20;
const MAGIC: &[u8] = b"DZSESSION\x02";
const NONCE: usize = 24;
const TAG: usize = 16;
type SessionKey = Zeroizing<[u8; 32]>;
// Count first so the plaintext buffer never reallocates and leaves copies behind.
#[derive(Default)]
struct SessionSize(usize);
impl Write for SessionSize {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_SESSION as usize - self.0 {
            return Err(std::io::Error::other("session exceeds 64 MiB"));
        }
        self.0 += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
enum Backing {
    Memory,
    Disk {
        path: PathBuf,
        _lock: File,
        key: Option<SessionKey>,
    },
    Closed,
}

fn read_state(file: File, key: Option<&SessionKey>) -> Result<State> {
    let limit = MAX_SESSION
        + if key.is_some() {
            (MAGIC.len() + NONCE + TAG) as u64
        } else {
            0
        };
    let len = file.metadata()?.len();
    ensure!(len <= limit, "session exceeds 64 MiB");
    let mut data = Zeroizing::new(Vec::with_capacity(len as usize + 1));
    file.take(limit + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= limit, "session exceeds 64 MiB");
    let json = if let Some(key) = key {
        ensure!(
            data.starts_with(MAGIC) && data.len() >= MAGIC.len() + NONCE + TAG,
            "expected encrypted session"
        );
        let (header, body) = data.split_at_mut(MAGIC.len() + NONCE);
        let (body, tag) = body.split_at_mut(body.len() - TAG);
        XChaCha20Poly1305::new((&**key).into())
            .decrypt_in_place_detached(
                XNonce::from_slice(&header[MAGIC.len()..]),
                MAGIC,
                body,
                (&*tag).into(),
            )
            .map_err(|_| anyhow::anyhow!("session authentication failed"))?;
        &*body
    } else {
        ensure!(
            !data.starts_with(MAGIC),
            "encrypted session requires session_key"
        );
        data.as_slice()
    };
    serde_json::from_slice(json).map_err(|_| anyhow::anyhow!("invalid or incompatible session"))
}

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
    ensure!(!lock || meta.len() == 0, "session lock must be empty");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.nlink() == 1,
            "session and lock must not have hard links"
        );
        ensure!(
            meta.mode() & 0o077 == 0,
            "session and lock must be private (chmod 600)"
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
    file: Mutex<Backing>,
}
impl Store {
    #[cfg(test)]
    pub fn open(path: Option<PathBuf>) -> Result<Self> {
        Self::open_with_key(path, None)
    }
    pub fn open_with_key(path: Option<PathBuf>, key: Option<SessionKey>) -> Result<Self> {
        ensure!(
            path.is_some() || key.is_none(),
            "session_key requires a session path"
        );
        let mut data = State {
            version: 1,
            home: 2,
            ..State::default()
        };
        let mut file = Backing::Memory;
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
                    data = read_state(f, key.as_ref())?;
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
                            .all(|(&id, &pts)| (1..=i64::MAX - crate::CHANNEL).contains(&id)
                                && pts >= 0),
                        "invalid channel checkpoint"
                    );
                }
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|io| io.kind() == ErrorKind::NotFound) => {}
                Err(e) => return Err(e),
            }
            file = Backing::Disk {
                path,
                _lock: lock,
                key,
            }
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
        let mut guard = self.file.lock().unwrap();
        ensure!(!matches!(*guard, Backing::Closed), "session closed");
        self.data
            .lock()
            .unwrap()
            .keys
            .insert(dc, (Zeroizing::new(tl::binary(key.as_bytes())), salt));
        self.persist(&mut guard, false)
    }
    pub fn save(&self, release: bool) -> Result<()> {
        let mut guard = self.file.lock().unwrap();
        self.persist(&mut guard, release)
    }
    pub(crate) fn discard(&self) -> Result<()> {
        let mut guard = self.file.lock().unwrap();
        if let Backing::Disk { path, .. } = &*guard
            && let Err(e) = std::fs::remove_file(path)
            && e.kind() != ErrorKind::NotFound
        {
            return Err(e.into());
        }
        *self.data.lock().unwrap() = State::default();
        *guard = Backing::Closed;
        Ok(())
    }
    fn persist(&self, guard: &mut Backing, release: bool) -> Result<()> {
        if matches!(*guard, Backing::Closed) {
            ensure!(release, "session closed");
            return Ok(());
        }
        if let Backing::Disk { path, key, .. } = &*guard {
            let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            let mut bytes = {
                let state = self.data.lock().unwrap();
                let mut size = SessionSize::default();
                serde_json::to_writer(&mut size, &*state)?;
                let mut bytes = Zeroizing::new(Vec::with_capacity(size.0));
                serde_json::to_writer(&mut *bytes, &*state)?;
                bytes
            };
            if let Some(key) = key {
                let mut nonce = [0u8; NONCE];
                getrandom::fill(&mut nonce)
                    .map_err(|_| anyhow::anyhow!("session nonce unavailable"))?;
                let tag = XChaCha20Poly1305::new((&**key).into())
                    .encrypt_in_place_detached(
                        XNonce::from_slice(&nonce),
                        MAGIC,
                        bytes.as_mut_slice(),
                    )
                    .map_err(|_| anyhow::anyhow!("session encryption failed"))?;
                tmp.write_all(MAGIC)?;
                tmp.write_all(&nonce)?;
                tmp.write_all(&bytes)?;
                tmp.write_all(&tag)?;
            } else {
                tmp.write_all(&bytes)?;
            }
            tmp.as_file().sync_all()?;
            tmp.persist(path)?;
            #[cfg(unix)]
            File::open(path.parent().context("missing session parent")?)?.sync_all()?;
        }
        if release {
            self.data.lock().unwrap().keys.clear();
            *guard = Backing::Closed;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn oversized_session_stops_during_size_pass() {
        let mut counter = SessionSize(MAX_SESSION as usize - 2);
        counter.write_all(b"ab").unwrap();
        assert!(counter.write_all(b"c").is_err());
    }
    #[test]
    fn encrypted_round_trip_fails_closed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("keyed.dzsession");
        let open =
            |byte| Store::open_with_key(Some(path.clone()), Some(Zeroizing::new([byte; 32])));
        let store = open(8)?;
        let key = AuthKey::from_bytes([17; 256]);
        store.set_key(2, &key, 91)?;
        let first = std::fs::read(&path)?;
        assert!(
            !first
                .windows(32)
                .any(|s| s == &tl::binary(key.as_bytes()).as_bytes()[..32])
        );
        store.save(true)?;
        assert!(store.key(2).is_none());
        assert!(store.save(false).is_err());
        assert!(store.set_key(2, &key, 2).is_err());
        store.save(true)?;
        let mut second = std::fs::read(&path)?;
        assert_ne!(first, second);
        assert!(Store::open(Some(path.clone())).is_err());
        assert!(open(9).is_err());
        let reopened = open(8)?;
        let (loaded, salt) = reopened.key(2).unwrap();
        assert_eq!(loaded.as_bytes(), key.as_bytes());
        assert_eq!(salt, 91);
        drop(reopened);
        second[MAGIC.len() + NONCE] ^= 1;
        std::fs::write(&path, &second)?;
        assert!(open(8).is_err());
        assert_eq!(std::fs::read(&path)?, second);
        std::fs::write(&path, MAGIC)?;
        assert!(open(8).is_err());
        Ok(())
    }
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
    #[test]
    fn reject_nonempty_lock_without_overwriting_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.dzsession");
        let lock = path.with_extension("dzsession.lock");
        drop(Store::open(Some(path.clone()))?);
        std::fs::write(&lock, b"unexpected data")?;
        assert!(Store::open(Some(path)).is_err());
        assert_eq!(std::fs::read(lock)?, b"unexpected data");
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
        let lock = path.with_extension("dzsession.lock");
        std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o644))?;
        assert!(Store::open(Some(path.clone())).is_err());
        std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o600))?;
        drop(Store::open(Some(path.clone()))?);
        let alias = dir.path().join("alias.dzsession");
        std::fs::hard_link(&path, &alias)?;
        assert!(Store::open(Some(alias.clone())).is_err());
        std::fs::remove_file(&alias)?;
        symlink(&path, &alias)?;
        assert!(Store::open(Some(alias)).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))?;
        assert!(Store::open(Some(path)).is_err());
        Ok(())
    }
}
