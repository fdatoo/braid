use rustix::{
    fd::{AsFd, OwnedFd},
    fs::{
        self, AtFlags, CWD, Dir, FileType, FlockOperation, Mode, OFlags, RenameFlags, Stat, flock,
        fstat, fsync, mkdirat, openat, renameat_with, unlinkat,
    },
    io::Errno,
    process::geteuid,
};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
    path::{Component, Path},
    sync::atomic::{AtomicU64, Ordering},
};

#[cfg(test)]
mod tests;

const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const DIRECTORY_MODE: Mode = Mode::RWXU;
const SECRET_MODE: Mode = Mode::RUSR.union(Mode::WUSR);
static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);

/// A directory owned by the current effective user with mode 0700. Operations
/// are relative to the open directory rather than to a re-resolved pathname.
/// This blocking adapter is for startup, outside async executor workers.
pub struct PrivateDir {
    fd: OwnedFd,
}

/// Exclusive advisory ownership of the directory, released on drop.
pub struct DirectoryLock {
    dir: PrivateDir,
}

impl DirectoryLock {
    /// The same directory on which this guard holds the lock.
    pub fn root(&self) -> &PrivateDir {
        &self.dir
    }
}

impl PrivateDir {
    /// Opens an existing private directory without following a final symlink.
    /// The path must name a directory, and its parent is operator-trusted.
    pub fn open(path: &Path) -> io::Result<Self> {
        let (parent, name) = open_parent(path)?;
        open_dir(&parent, name)
    }

    /// Opens or creates a private directory in an existing, operator-trusted
    /// parent. Syncs the parent even if another startup made the directory.
    pub fn open_or_create(path: &Path) -> io::Result<Self> {
        let (parent, name) = open_parent(path)?;
        ensure_dir(&parent, name)
    }

    /// Opens or creates a direct, private subdirectory and syncs its parent.
    pub fn ensure_dir(&self, name: &str) -> io::Result<Self> {
        ensure_dir(&self.fd, child_name(name)?)
    }

    /// Opens an existing direct, private subdirectory. Refuses symlinks.
    pub fn open_dir(&self, name: &str) -> io::Result<Self> {
        open_dir(&self.fd, child_name(name)?)
    }

    /// Checks for any entries, including symlinks, without opening them.
    pub fn has_entries(&self) -> io::Result<bool> {
        for entry in Dir::read_from(&self.fd)? {
            if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Waits for exclusive advisory ownership of this directory.
    pub fn lock_exclusive(self) -> io::Result<DirectoryLock> {
        self.lock(FlockOperation::LockExclusive)
    }

    /// Takes exclusive advisory ownership without waiting. Another owner
    /// produces `WouldBlock`. These locks are not reentrant.
    pub fn try_lock_exclusive(self) -> io::Result<DirectoryLock> {
        self.lock(FlockOperation::NonBlockingLockExclusive)
    }

    fn lock(self, operation: FlockOperation) -> io::Result<DirectoryLock> {
        loop {
            match flock(&self.fd, operation) {
                Ok(()) => return Ok(DirectoryLock { dir: self }),
                Err(Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn checked(fd: OwnedFd) -> io::Result<Self> {
        let stat = fstat(&fd)?;
        if !owned_with_mode(&stat, DIRECTORY_MODE) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "directory must be owned by the service user with mode 0700",
            ));
        }
        #[cfg(target_os = "macos")]
        reject_extended_acl(&fd)?;
        Ok(Self { fd })
    }

    /// Reads up to `limit` bytes from a regular child file, without following
    /// a symlink. Absent files return `None`, including on first boot.
    pub fn read_file(&self, name: &str, limit: usize) -> io::Result<Option<Vec<u8>>> {
        match open_regular(&self.fd, Path::new(child_name(name)?)) {
            Ok((file, _)) => read_bounded(file, limit).map(Some),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Reads an exact-length, owner-only secret from a regular file owned by
    /// the service user. Refuses symlinks and hard links. On success with a
    /// file present, ensures that a concurrent publication is durable.
    /// Discard the buffer on error. `false` means the name is absent.
    pub fn read_secret(&self, name: &str, bytes: &mut [u8]) -> io::Result<bool> {
        let (mut file, stat) = match open_regular(&self.fd, Path::new(child_name(name)?)) {
            Ok(opened) => opened,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if stat.st_nlink != 1
            || !(owned_with_mode(&stat, SECRET_MODE) || owned_with_mode(&stat, Mode::RUSR))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "secret must have one link, be owned by the service user and have mode 0600 or 0400",
            ));
        }
        if Some(stat.st_size) != bytes.len().try_into().ok() {
            return Err(invalid_length());
        }
        #[cfg(target_os = "macos")]
        reject_extended_acl(&file)?;
        file.read_exact(bytes)?;
        // A restored key may have been copied into place instead of published
        // through this adapter. Sync both the file and its directory.
        file.sync_all()?;
        fsync(&self.fd)?;
        Ok(true)
    }

    /// Publishes a complete, synced owner-only file without replacing any
    /// entry. Returns false if the name is occupied; the caller must read
    /// and validate the existing file. An error after rename leaves the
    /// complete file in place for the next startup. The `.publish-` prefix
    /// is reserved for staging.
    pub fn publish(&self, name: &str, bytes: &[u8]) -> io::Result<bool> {
        self.publish_with(name, |file| file.write_all(bytes))
    }

    fn publish_with(
        &self,
        name: &str,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<bool> {
        if name.starts_with(".publish-") {
            return Err(invalid_name());
        }
        let name = child_name(name)?;
        let (mut stage, mut file) = loop {
            let sequence = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
            let stage = format!(".publish-{}-{sequence}", std::process::id());
            let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
            match openat(&self.fd, stage.as_str(), flags, SECRET_MODE) {
                Ok(fd) => {
                    break (
                        Staged {
                            dir: &self.fd,
                            name: stage,
                            pending: true,
                        },
                        File::from(fd),
                    );
                }
                Err(Errno::EXIST) => continue,
                Err(error) => return Err(error.into()),
            }
        };
        fs::fchmod(&file, SECRET_MODE)?;
        #[cfg(target_os = "macos")]
        reject_extended_acl(&file)?;
        write(&mut file)?;
        file.sync_all()?;
        match renameat_with(
            &self.fd,
            stage.name.as_str(),
            &self.fd,
            name,
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => {
                stage.pending = false;
                fsync(&self.fd)?;
                Ok(true)
            }
            Err(Errno::EXIST) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }
}

struct Staged<'a> {
    dir: &'a OwnedFd,
    name: String,
    pending: bool,
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        if self.pending {
            let _ = unlinkat(self.dir, self.name.as_str(), AtFlags::empty());
        }
    }
}

/// Reads a bounded, regular file at an operator-selected path without
/// following a final symlink. Intended for startup, not async workers.
pub fn read_regular_file(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    read_bounded(open_regular(CWD, path)?.0, limit)
}

fn child_name(name: &str) -> io::Result<&OsStr> {
    let component = OsStr::new(name);
    if matches!(Path::new(name).components().next(), Some(Component::Normal(part)) if part == component)
    {
        Ok(component)
    } else {
        Err(invalid_name())
    }
}

fn invalid_name() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "expected a named directory or file",
    )
}

fn open_parent(path: &Path) -> io::Result<(OwnedFd, &OsStr)> {
    let name = path.file_name().ok_or_else(invalid_name)?;
    let parent = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok((openat(CWD, parent, DIR_FLAGS, Mode::empty())?, name))
}

fn ensure_dir(parent: &OwnedFd, name: &OsStr) -> io::Result<PrivateDir> {
    match mkdirat(parent, name, DIRECTORY_MODE) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(error) => return Err(error.into()),
    }
    let dir = open_dir(parent, name)?;
    fsync(parent)?;
    Ok(dir)
}

fn open_dir(parent: &OwnedFd, name: &OsStr) -> io::Result<PrivateDir> {
    PrivateDir::checked(openat(
        parent,
        name,
        DIR_FLAGS | OFlags::NOFOLLOW,
        Mode::empty(),
    )?)
}

fn owned_with_mode(stat: &Stat, mode: Mode) -> bool {
    stat.st_uid == geteuid().as_raw() && Mode::from_raw_mode(stat.st_mode) == mode
}

fn open_regular(dir: impl AsFd, path: &Path) -> io::Result<(File, Stat)> {
    // A FIFO must not be allowed to stall startup before fstat can reject it.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = openat(dir, path, flags, Mode::empty())?;
    let stat = fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular file",
        ));
    }
    Ok((File::from(fd), stat))
}

fn read_bounded(file: File, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds the size limit",
        ));
    }
    Ok(bytes)
}

fn invalid_length() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "unexpected secret length")
}

#[cfg(target_os = "macos")]
fn reject_extended_acl(fd: &impl AsFd) -> io::Result<()> {
    use std::{ffi::c_void, os::fd::AsRawFd};

    // macOS extended ACLs can grant rights even when mode bits are private.
    const ACL_TYPE_EXTENDED: libc::c_uint = 0x100;
    unsafe extern "C" {
        fn acl_get_fd_np(fd: libc::c_int, acl_type: libc::c_uint) -> *mut c_void;
        fn acl_free(acl: *mut c_void) -> libc::c_int;
    }

    // SAFETY: The borrowed descriptor is open for the duration of the call.
    let acl = unsafe { acl_get_fd_np(fd.as_fd().as_raw_fd(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            // Darwin reports ENOENT for no ACL.
            Some(libc::ENOENT | libc::EOPNOTSUPP) => Ok(()),
            _ => Err(error),
        };
    }
    // SAFETY: The non-null ACL returned by acl_get_fd_np is owned here.
    unsafe { acl_free(acl) };
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "private entries must not have extended ACLs",
    ))
}
