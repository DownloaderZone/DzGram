use std::{
    collections::HashMap,
    fs::File,
    io::{self, ErrorKind},
    path::PathBuf,
    sync::{Mutex, MutexGuard},
};

use grammers_session::{BoxFuture, Session, SessionData, types::*};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Snapshot {
    home: i32,
    dcs: HashMap<i32, DcOption>,
    peers: HashMap<PeerId, PeerInfo>,
    updates: UpdatesState,
}

impl Default for Snapshot {
    fn default() -> Self {
        let data = SessionData::default();
        Self {
            home: data.home_dc,
            dcs: data.dc_options,
            peers: data.peer_infos,
            updates: data.updates_state,
        }
    }
}

pub(crate) struct Store {
    data: Mutex<Snapshot>,
    file: Mutex<Option<(PathBuf, File)>>,
}

impl Store {
    pub fn open(path: Option<PathBuf>) -> io::Result<Self> {
        let Some(path) = path else {
            return Ok(Self {
                data: Mutex::default(),
                file: Mutex::new(None),
            });
        };
        if path.extension().is_none_or(|ext| ext != "dzsession") {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "expected a .dzsession path",
            ));
        }
        let path = std::path::absolute(path)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("dzsession.lock"))?;
        lock.try_lock().map_err(|err| match err {
            std::fs::TryLockError::WouldBlock => io::Error::other("session already in use"),
            std::fs::TryLockError::Error(err) => err,
        })?;
        let data = match File::open(&path) {
            Ok(file) => serde_json::from_reader(file)?,
            Err(e) if e.kind() == ErrorKind::NotFound => Snapshot::default(),
            Err(e) => return Err(e),
        };
        Ok(Self {
            data: Mutex::new(data),
            file: Mutex::new(Some((path, lock))),
        })
    }

    fn read(&self) -> io::Result<MutexGuard<'_, Snapshot>> {
        self.data
            .lock()
            .map_err(|_| io::Error::other("session lock poisoned"))
    }

    // Persist authorization changes immediately. Batch peer and update writes until shutdown.
    pub fn save(&self) -> io::Result<()> {
        self.flush(false)
    }

    pub fn finish(&self) -> io::Result<()> {
        self.flush(true)
    }

    fn flush(&self, release: bool) -> io::Result<()> {
        let mut file = self
            .file
            .lock()
            .map_err(|_| io::Error::other("file lock poisoned"))?;
        if let Some((path, _)) = file.as_ref() {
            let data = self.read()?;
            let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            let bytes = serde_json::to_vec(&*data)?;
            drop(data);
            io::Write::write_all(&mut tmp, &bytes)?;
            tmp.as_file().sync_all()?;
            tmp.persist(path)?;
            if release {
                file.take();
            }
        }
        Ok(())
    }
}

impl Session for Store {
    type Error = io::Error;
    fn home_dc_id(&self) -> io::Result<i32> {
        Ok(self.read()?.home)
    }
    fn set_home_dc_id(&self, id: i32) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            self.read()?.home = id;
            self.save()
        })
    }
    fn dc_option(&self, id: i32) -> io::Result<Option<DcOption>> {
        Ok(self.read()?.dcs.get(&id).cloned())
    }
    fn set_dc_option(&self, dc: &DcOption) -> BoxFuture<'_, io::Result<()>> {
        let dc = dc.clone();
        Box::pin(async move {
            self.read()?.dcs.insert(dc.id, dc);
            self.save()
        })
    }
    fn peer(&self, id: PeerId) -> BoxFuture<'_, io::Result<Option<PeerInfo>>> {
        Box::pin(async move { Ok(self.read()?.peers.get(&id).cloned()) })
    }
    fn cache_peer(&self, info: PeerInfo) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            let own = matches!(
                info,
                PeerInfo::User {
                    is_self: Some(true),
                    ..
                }
            );
            let mut data = self.read()?;
            if own {
                data.peers.insert(PeerId::self_user(), info.clone());
            }
            data.peers
                .entry(info.id())
                .and_modify(|old| {
                    old.extend_info(&info);
                })
                .or_insert(info);
            Ok(())
        })
    }
    fn updates_state(&self) -> BoxFuture<'_, io::Result<UpdatesState>> {
        Box::pin(async { Ok(self.read()?.updates.clone()) })
    }
    fn set_update_state(&self, change: UpdateState) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            let state = &mut self.read()?.updates;
            match change {
                UpdateState::All(new) => *state = new,
                UpdateState::Primary { pts, date, seq } => {
                    (state.pts, state.date, state.seq) = (pts, date, seq)
                }
                UpdateState::Secondary { qts } => state.qts = qts,
                UpdateState::Channel { id, pts } => {
                    state.channels.retain(|c| c.id != id);
                    state.channels.push(ChannelState { id, pts });
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn persists_state_and_releases_exclusive_lock() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("account.dzsession");
        let open = || Store::open(Some(path.clone()));
        let store = open()?;
        assert!(open().is_err());
        store.set_home_dc_id(3).await?;
        store
            .cache_peer(PeerInfo::User {
                id: 42,
                auth: None,
                bot: Some(false),
                is_self: Some(true),
            })
            .await?;
        for pts in [3, 7] {
            store
                .set_update_state(UpdateState::Channel { id: 42, pts })
                .await?;
        }
        store.finish()?;
        let next = open()?;
        assert_eq!(next.home_dc_id()?, 3);
        assert!(next.dc_option(3)?.is_some());
        assert_eq!(
            next.peer(PeerId::self_user()).await?.unwrap().id(),
            PeerId::user(42).unwrap()
        );
        let channels = next.updates_state().await?.channels;
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].pts, 7);
        Ok(())
    }
}
