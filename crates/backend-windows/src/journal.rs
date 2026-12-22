//! Write-ahead undo records. A live backend holds an exclusive Windows file
//! handle; recovery skips its directory. Records are immutable and flushed
//! before any setting changes. Failed or deferred restoration keeps the record.
use crate::{platform::*, policy::Policy};
use audio_types::*;
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::Write,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Serialize, Deserialize)]
pub(crate) enum Undo {
    Endpoint {
        app: String,
        pid: u32,
        role: i32,
        original: String,
    },
    Mute {
        app: String,
        session: String,
        endpoint: String,
        original: bool,
    },
    Volume {
        app: String,
        session: String,
        endpoint: String,
        original: f32,
    },
}
pub(crate) struct Journal {
    root: PathBuf,
    dir: PathBuf,
    owner: Option<File>,
    next: u64,
    reported: RefCell<BTreeSet<PathBuf>>,
    notices: RefCell<Vec<BackendError>>,
}
fn io_error(e: impl std::fmt::Display) -> BackendError {
    BackendError::Os(format!("Could not save or recover Windows app audio settings: {e}. No unjournaled setting will be changed."))
}
fn lock(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(path)
}
impl Journal {
    pub fn new() -> Result<Self, BackendError> {
        let root = PathBuf::from(
            std::env::var_os("APPDATA").ok_or_else(|| io_error("APPDATA is missing"))?,
        )
        .join("any-app-any-speaker");
        Self::at_root(root)
    }
    fn at_root(root: PathBuf) -> Result<Self, BackendError> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io_error)?
            .as_nanos();
        let dir = root.join(format!("windows-undo-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&dir).map_err(io_error)?;
        let owner = lock(&dir.join("owner.lock")).map_err(io_error)?;
        Ok(Self {
            root,
            dir,
            owner: Some(owner),
            next: 0,
            reported: RefCell::new(BTreeSet::new()),
            notices: RefCell::new(Vec::new()),
        })
    }
    pub fn save(&mut self, undo: &Undo) -> Result<PathBuf, BackendError> {
        self.next += 1;
        let path = self.dir.join(format!("{}.json", self.next));
        let bytes = serde_json::to_vec(undo).map_err(io_error)?;
        let staging = path.with_extension("pending");
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)
            .map_err(io_error)?;
        file.write_all(&bytes)
            .and_then(|_| file.sync_all())
            .map_err(io_error)?;
        drop(file);
        fs::rename(staging, &path).map_err(io_error)?;
        Ok(path)
    }
    /// Returns the number of undo records waiting for an app to run/open audio.
    pub fn recover(&self) -> Result<usize, BackendError> {
        let mut pending = 0;
        for item in fs::read_dir(&self.root).map_err(io_error)? {
            let item = item.map_err(io_error)?;
            if !item.file_type().map_err(io_error)?.is_dir()
                || !item
                    .file_name()
                    .to_string_lossy()
                    .starts_with("windows-undo-")
                || item.path() == self.dir
            {
                continue;
            }
            let owner = match lock(&item.path().join("owner.lock")) {
                Ok(lock) => lock,
                Err(e) if e.raw_os_error() == Some(32) => continue, // another live backend
                Err(e) => return Err(io_error(e)),
            };
            for record in fs::read_dir(item.path()).map_err(io_error)? {
                let path = record.map_err(io_error)?.path();
                if path.extension().is_none_or(|x| x != "json") {
                    continue;
                }
                let undo: Undo = serde_json::from_slice(&fs::read(&path).map_err(io_error)?)
                    .map_err(io_error)?;
                let result = restore(&undo);
                if matches!(result, Ok(true)) {
                    complete(&path)?;
                    self.reported.borrow_mut().remove(&path);
                } else {
                    pending += 1;
                    if self.reported.borrow_mut().insert(path) {
                        let reason = match result {
                            Err(e) => e.to_string(),
                            _ => "the app needs to run or open its original audio session again"
                                .into(),
                        };
                        self.notices.borrow_mut().push(BackendError::Notice(format!(
                            "Earlier Windows audio settings for {} are still waiting to be restored: {reason}.", undo.app()
                        )));
                    }
                }
            }
            drop(owner);
            remove_empty(&item.path())?;
        }
        Ok(pending)
    }
    pub fn take_notices(&self) -> Vec<BackendError> {
        std::mem::take(&mut *self.notices.borrow_mut())
    }
}
impl Undo {
    fn app(&self) -> &str {
        match self {
            Self::Endpoint { app, .. } | Self::Mute { app, .. } | Self::Volume { app, .. } => app,
        }
    }
}
impl Drop for Journal {
    fn drop(&mut self) {
        drop(self.owner.take());
        let _ = remove_empty(&self.dir);
    }
}
fn remove_empty(dir: &Path) -> Result<(), BackendError> {
    let mut empty = true;
    for item in fs::read_dir(dir).map_err(io_error)? {
        let path = item.map_err(io_error)?.path();
        if path.extension().is_some_and(|x| x == "pending") {
            // Mutation happens only after staging rename; these have no undo.
            fs::remove_file(path).map_err(io_error)?;
        } else if path.file_name().is_none_or(|x| x != "owner.lock") {
            empty = false;
        }
    }
    if empty {
        fs::remove_file(dir.join("owner.lock")).map_err(io_error)?;
        fs::remove_dir(dir).map_err(io_error)?;
    }
    Ok(())
}
// An expired session may still expose its persisted value while refusing writes.
// Already-original values finish their record without requiring a setter.
pub(crate) fn restore_value<T: PartialEq>(
    original: T,
    current: T,
    write: impl FnOnce(T) -> Result<(), BackendError>,
) -> Result<(), BackendError> {
    if current != original {
        write(original)?;
    }
    Ok(())
}

pub(crate) fn complete(path: &Path) -> Result<(), BackendError> {
    fs::remove_file(path).map_err(io_error)
}
fn restore(undo: &Undo) -> Result<bool, BackendError> {
    match undo {
        Undo::Endpoint {
            app,
            pid,
            role,
            original,
        } => {
            let mut pids: Vec<_> = process_tree()
                .keys()
                .copied()
                .filter(|p| exe(*p).is_some_and(|a| a == normalize_app(app)))
                .collect();
            if exe(*pid).is_some_and(|a| a == normalize_app(app)) && !pids.contains(pid) {
                pids.push(*pid);
            }
            if pids.is_empty() {
                return Ok(false);
            }
            let policy = Policy::new()?;
            for p in pids {
                restore_value(original.clone(), policy.get(p, *role)?, |value| {
                    policy.set(p, *role, &value)
                })?;
            }
        }
        Undo::Mute {
            app,
            session,
            endpoint,
            original,
        } => {
            let matches: Vec<_> = sessions()?
                .into_iter()
                .filter(|s| {
                    s.app == normalize_app(app)
                        && normalize_app(&s.key) == normalize_app(session)
                        && s.endpoint == *endpoint
                })
                .collect();
            if matches.is_empty() {
                return Ok(false);
            }
            for s in matches {
                let current = unsafe { s.volume.GetMute() }
                    .map_err(|e| error("read the persisted app mute", e))?
                    .as_bool();
                restore_value(*original, current, |value| {
                    unsafe { s.volume.SetMute(value, std::ptr::null()) }
                        .map_err(|e| error("recover the app mute", e))
                })?;
            }
        }
        Undo::Volume {
            app,
            session,
            endpoint,
            original,
        } => {
            let matches: Vec<_> = sessions()?
                .into_iter()
                .filter(|s| {
                    s.app == normalize_app(app)
                        && normalize_app(&s.key) == normalize_app(session)
                        && s.endpoint == *endpoint
                })
                .collect();
            if matches.is_empty() {
                return Ok(false);
            }
            for s in matches {
                let current = unsafe { s.volume.GetMasterVolume() }
                    .map_err(|e| error("read the persisted app volume", e))?;
                restore_value(*original, current, |value| {
                    unsafe { s.volume.SetMasterVolume(value, std::ptr::null()) }
                        .map_err(|e| error("recover the app volume", e))
                })?;
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flushed_records_skip_live_owners_and_defer_missing_apps() {
        let root = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target"))
            .join("journal-tests")
            .join(format!(
                "{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        let mut live = Journal::at_root(root.clone()).unwrap();
        let path = live
            .save(&Undo::Endpoint {
                app: "nonexistent-backend-windows-journal-test.exe".into(),
                pid: u32::MAX,
                role: 0,
                original: String::new(),
            })
            .unwrap();
        assert!(matches!(
            serde_json::from_slice::<Undo>(&fs::read(&path).unwrap()).unwrap(),
            Undo::Endpoint { role: 0, .. }
        ));
        assert!(!path.with_extension("pending").exists());
        // A crash before staging rename has not changed Windows; ignore partial data.
        fs::write(live.dir.join("interrupted.pending"), b"{").unwrap();
        let abandoned_dir = live.dir.clone();
        let other = Journal::at_root(root).unwrap();
        assert_eq!(other.recover().unwrap(), 0);
        drop(live);
        assert_eq!(other.recover().unwrap(), 1);
        assert_eq!(other.take_notices().len(), 1);
        assert_eq!(other.recover().unwrap(), 1);
        assert!(other.take_notices().is_empty());
        assert!(path.exists()); // no live process: retain the original for later
        complete(&path).unwrap();
        assert_eq!(other.recover().unwrap(), 0);
        assert!(!abandoned_dir.exists());
        let empty_dir = other.dir.clone();
        drop(other);
        assert!(!empty_dir.exists());
    }
    #[test]
    fn original_persisted_values_need_no_live_setter() {
        restore_value(false, false, |_| {
            panic!("closed session must not be written")
        })
        .unwrap();
        restore_value(0.25, 0.25, |_| panic!("closed session must not be written")).unwrap();
        assert!(
            restore_value(0.25, 0.5, |_| Err(BackendError::Os("session gone".into()))).is_err()
        );
    }
    #[test]
    fn old_versioned_journal_records_keep_their_stable_identity() {
        let record = r#"{"Mute":{"app":"c:\\discord\\app-1.0.9248\\discord.exe","session":"session","endpoint":"endpoint","original":false}}"#;
        let undo: Undo = serde_json::from_str(record).unwrap();
        assert_eq!(
            normalize_app(undo.app()),
            normalize_app(r"C:\discord\app-1.0.9999\discord.exe")
        );
    }
}
