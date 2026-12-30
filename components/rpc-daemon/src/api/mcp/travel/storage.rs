//! Small, independent per-user files. Never write over a file we cannot validate.

use super::{ApiError, conflict};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const MAX_BYTES: u64 = 1024 * 1024;

pub(super) trait Document:
    Default + Clone + Serialize + DeserializeOwned + Send + 'static
{
    const FILE: &'static str;
    const ERROR: &'static str;
    fn valid(&self) -> bool;
}

fn unavailable<T: Document>(pid: u32) -> ApiError {
    conflict(
        pid,
        T::ERROR,
        &format!("Check {} and its directory", T::FILE),
    )
}

fn read<T: Document>(path: &Path) -> io::Result<T> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let data: T = serde_json::from_slice(&bytes)?;
    if !data.valid() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data)
}

// The exclusive sibling file prevents two daemons from overwriting the same
// previous document. Re-read the latest contents only after acquiring it.
fn persist<T: Document, R>(
    pid: u32,
    path: &Path,
    edit: impl FnOnce(&mut T) -> Result<R, ApiError>,
) -> Result<R, ApiError> {
    let failed = |_| unavailable::<T>(pid);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(failed)?;
    }
    let tmp = path.with_extension("tmp");
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)
        .map_err(failed)?;
    let result = (|| {
        let mut data: T = read(path).map_err(failed)?;
        let value = edit(&mut data)?;
        let bytes = serde_json::to_vec(&data).map_err(|_| unavailable::<T>(pid))?;
        if bytes.len() as u64 > MAX_BYTES || !data.valid() {
            return Err(unavailable::<T>(pid));
        }
        file.write_all(&bytes).map_err(failed)?;
        file.sync_all().map_err(failed)?;
        drop(file);
        fs::rename(&tmp, path).map_err(failed)?;
        Ok(value)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[derive(Clone)]
pub(super) struct Store<T> {
    path: Option<PathBuf>,
    // Also serializes access to the file within a single daemon.
    local: Arc<Mutex<T>>,
}

impl<T: Document> Default for Store<T> {
    fn default() -> Self {
        Self {
            path: std::env::var_os("LOCALAPPDATA")
                .filter(|_| !cfg!(test))
                .map(|root| PathBuf::from(root).join("daRPC").join(T::FILE)),
            local: Arc::default(),
        }
    }
}

impl<T: Document> Store<T> {
    #[cfg(test)]
    pub(super) fn at(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            local: Arc::default(),
        }
    }

    // Tests default to an isolated in-memory document even on Windows.
    async fn run<R: Send + 'static>(
        &self,
        pid: u32,
        action: impl FnOnce(Option<&Path>, &mut T) -> Result<R, ApiError> + Send + 'static,
    ) -> Result<R, ApiError> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut local = store.local.lock().map_err(|_| unavailable::<T>(pid))?;
            if !cfg!(test) && store.path.is_none() {
                return Err(unavailable::<T>(pid));
            }
            action(store.path.as_deref(), &mut local)
        })
        .await
        .map_err(|_| unavailable::<T>(pid))?
    }

    pub(super) async fn read(&self, pid: u32) -> Result<T, ApiError> {
        self.run(pid, move |path, local| match path {
            Some(path) => read(path).map_err(|_| unavailable::<T>(pid)),
            None => Ok(local.clone()),
        })
        .await
    }

    pub(super) async fn update<R: Send + 'static>(
        &self,
        pid: u32,
        edit: impl FnOnce(&mut T) -> Result<R, ApiError> + Send + 'static,
    ) -> Result<R, ApiError> {
        self.run(pid, move |path, local| match path {
            Some(path) => persist(pid, path, edit),
            None => edit(local),
        })
        .await
    }
}
