use std::{
    fs::{File, OpenOptions, TryLockError},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use redb::{
    BackendError, Database, DatabaseError, ReadOnlyDatabase, StorageBackend, backends::FileBackend,
};
use same_file::Handle;

use super::{ProjectDatabase, ProjectDb, ProjectOpenError};

/// Exclusive ownership of the actual project file, independent of a rendering
/// surface or redb session. No lockfile or process/profile identity is needed.
#[derive(Debug)]
pub struct LockedProjectFile {
    path: PathBuf,
    backend: Arc<FileBackend>,
    identity: Handle,
}

// redb closes each database session; the file lock must instead survive until
// both the window and its last durable writer release the same file handle.
#[derive(Debug)]
struct SessionBackend(Arc<FileBackend>);

#[cfg(feature = "diagnostic")]
pub mod project_io {
    use std::sync::atomic::{AtomicU64, Ordering};

    pub(super) static BYTES: AtomicU64 = AtomicU64::new(0);
    pub(super) static WRITES: AtomicU64 = AtomicU64::new(0);
    pub(super) static SYNCS: AtomicU64 = AtomicU64::new(0);
    pub(super) static SYNC_NS: AtomicU64 = AtomicU64::new(0);
    pub(crate) static COMMITS: AtomicU64 = AtomicU64::new(0);

    /// File backend totals for an isolated scratch process, excluding allocator resizing.
    #[must_use]
    pub fn counts() -> [u64; 5] {
        [&BYTES, &WRITES, &SYNCS, &SYNC_NS, &COMMITS].map(|n| n.load(Ordering::Relaxed))
    }
}

impl StorageBackend for SessionBackend {
    fn len(&self) -> Result<u64, BackendError> {
        self.0.len()
    }
    fn read(&self, offset: u64, out: &mut [u8]) -> Result<(), BackendError> {
        self.0.read(offset, out)
    }
    fn set_len(&self, len: u64) -> Result<(), BackendError> {
        self.0.set_len(len)
    }
    fn sync_data(&self) -> Result<(), BackendError> {
        #[cfg(feature = "diagnostic")]
        let start = std::time::Instant::now();
        self.0.sync_data()?;
        #[cfg(feature = "diagnostic")]
        {
            use std::sync::atomic::Ordering::Relaxed;
            project_io::SYNC_NS.fetch_add(
                u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX),
                Relaxed,
            );
            project_io::SYNCS.fetch_add(1, Relaxed);
        }
        Ok(())
    }
    fn write(&self, offset: u64, data: &[u8]) -> Result<(), BackendError> {
        self.0.write(offset, data)?;
        #[cfg(feature = "diagnostic")]
        {
            use std::sync::atomic::Ordering::Relaxed;
            project_io::BYTES.fetch_add(data.len() as u64, Relaxed);
            project_io::WRITES.fetch_add(1, Relaxed);
        }
        Ok(())
    }
}

pub(super) fn io_error(path: &Path, error: &io::Error) -> ProjectOpenError {
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(32 | 33)) {
        return ProjectOpenError::Locked { path: path.into() };
    }
    ProjectOpenError::Io {
        path: path.into(),
        message: error.to_string(),
    }
}

pub(super) fn lock_error(path: &Path, error: &TryLockError) -> ProjectOpenError {
    match error {
        TryLockError::WouldBlock => ProjectOpenError::Locked { path: path.into() },
        TryLockError::Error(error) => io_error(path, error),
    }
}

#[derive(Clone, Copy)]
enum ProjectAccess {
    Reader,
    Writer,
}

fn lock_backend(file: File, access: ProjectAccess) -> Result<Arc<FileBackend>, TryLockError> {
    // Take the same nonblocking lock as older editors before redb can wait on
    // a Windows query byte inside another editor's whole-file lock. Apple's
    // flock and open file description locks share one conflict namespace, so
    // taking std's lock would block redb's own range lock on the same file.
    #[cfg(not(target_vendor = "apple"))]
    match access {
        ProjectAccess::Reader => file.try_lock_shared()?,
        ProjectAccess::Writer => file.try_lock()?,
    }
    let backend = FileBackend::new(file);
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    {
        use std::ops::Bound::Unbounded;
        // Linux keeps flock and open file description locks independent;
        // taking redb's range lock covers both there and on Apple.
        let acquired = match access {
            ProjectAccess::Reader => backend.try_lock_shared_range(Unbounded, Unbounded),
            ProjectAccess::Writer => backend.try_lock_range(Unbounded, Unbounded),
        }
        .map_err(|error| TryLockError::Error(error.into()))?;
        if !acquired {
            return Err(TryLockError::WouldBlock);
        }
    }
    Ok(Arc::new(backend))
}

pub(super) fn open_read_only(path: &Path) -> Result<ReadOnlyDatabase, DatabaseError> {
    let backend =
        lock_backend(File::open(path)?, ProjectAccess::Reader).map_err(|error| match error {
            TryLockError::WouldBlock => DatabaseError::DatabaseAlreadyOpen,
            TryLockError::Error(error) => error.into(),
        })?;
    Database::builder().open_read_only_with_backend(SessionBackend(backend))
}

impl LockedProjectFile {
    pub(super) fn acquire(
        path: &Path,
        create: bool,
        validated: Option<&Handle>,
    ) -> Result<Option<Self>, ProjectOpenError> {
        let io = |error| io_error(path, &error);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .open(path)
            .map_err(io)?;
        let identity = Handle::from_file(file.try_clone().map_err(io)?).map_err(io)?;
        let backend =
            lock_backend(file, ProjectAccess::Writer).map_err(|error| lock_error(path, &error))?;
        let current = Handle::from_file(File::open(path).map_err(io)?).map_err(io)?;
        if current != identity || validated.is_some_and(|handle| *handle != identity) {
            return Ok(None); // A migration published a different inode during open.
        }
        // An independent handle must actually be excluded before any writer starts.
        match current.as_file().try_lock_shared() {
            Err(TryLockError::WouldBlock) => (),
            Err(TryLockError::Error(error)) => return Err(io(error)),
            Ok(()) => {
                return Err(io(io::Error::other(
                    "exclusive project locking is not enforced on this filesystem",
                )));
            }
        }
        Ok(Some(Self {
            path: path.into(),
            backend,
            identity,
        }))
    }

    /// Reserves a placeholder without initializing it before the first save.
    /// # Errors
    /// Rejects a changed, nonempty or locked destination.
    pub fn reserve_empty(path: &Path) -> Result<Self, ProjectOpenError> {
        if let Some(owner) = Self::acquire(path, false, None)?
            && owner.empty()?
        {
            return Ok(owner);
        }
        Err(io_error(
            path,
            &io::Error::other("placeholder changed before import"),
        ))
    }

    pub(super) fn empty(&self) -> Result<bool, ProjectOpenError> {
        self.backend
            .len()
            .map(|length| length == 0)
            .map_err(|error| io_error(&self.path, &error.into()))
    }

    fn require_closed(&self) -> io::Result<()> {
        if Arc::strong_count(&self.backend) == 1 {
            Ok(())
        } else {
            Err(io::Error::other("project writer is still active"))
        }
    }

    pub(super) fn database(&mut self) -> Result<ProjectDb, ProjectOpenError> {
        self.require_closed()
            .map_err(|error| io_error(&self.path, &error))?;
        let db = Database::builder()
            .create_with_backend(SessionBackend(self.backend.clone()))
            .map_err(|error| ProjectOpenError::Io {
                path: self.path.clone(),
                message: error.to_string(),
            })?;
        Ok(ProjectDb {
            db: ProjectDatabase::Writable(db),
            path: self.path.clone(),
        })
    }

    /// Reopens the same initialized file without releasing its ownership.
    /// # Errors
    /// Fails if the previous writer has not closed or the project is invalid.
    pub fn reopen(&mut self) -> Result<ProjectDb, ProjectOpenError> {
        let db = self.database()?;
        db.validate_existing()?;
        Ok(db)
    }

    /// Publishes a validated sibling while retaining its lock across the rename.
    /// # Errors
    /// Refuses a live writer, changed target or unexpected existing file.
    pub fn publish_closed(&mut self, target: &Path, previous: Option<&Self>) -> io::Result<()> {
        self.require_closed()?;
        if let Some(old) = previous {
            old.require_closed()?;
            if old.path != target || Handle::from_file(File::open(target)?)? != old.identity {
                return Err(io::Error::other("project path changed during editing"));
            }
            std::fs::rename(&self.path, target)?;
        } else {
            std::fs::hard_link(&self.path, target)?;
            let _ = std::fs::remove_file(&self.path);
        }
        target.clone_into(&mut self.path);
        Ok(())
    }

    /// Streams a fully closed redb image through the original locked handle.
    /// # Errors
    /// Refuses live database copies and propagates all source/destination errors.
    pub fn copy_closed_to(&self, destination: &mut impl Write) -> io::Result<()> {
        self.require_closed()?;
        let length = self.backend.len()?;
        let mut buffer = [0; 16 * 1024];
        let mut offset = 0;
        while offset < length {
            let size = usize::try_from(length - offset)
                .unwrap_or(usize::MAX)
                .min(buffer.len());
            self.backend.read(offset, &mut buffer[..size])?;
            destination.write_all(&buffer[..size])?;
            offset += size as u64;
        }
        Ok(())
    }
}
