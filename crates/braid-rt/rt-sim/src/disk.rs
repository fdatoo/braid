use crate::SimRuntime;
use braid_rt::{AsyncRead, AsyncSeek, AsyncWrite, File};
use std::{
    collections::{BTreeMap, btree_map},
    ffi::{OsStr, OsString},
    io::{self, ErrorKind, SeekFrom},
    path::{Component, Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};

#[derive(Default)]
struct Inode {
    bytes: Vec<u8>,
    synced: Vec<u8>,
}

type Node = Arc<Mutex<Inode>>;

#[derive(Clone)]
enum Entry {
    Directory,
    File(Node),
}

#[derive(Default)]
struct Directory {
    entries: BTreeMap<OsString, Entry>,
    synced: BTreeMap<OsString, Entry>,
}

pub(crate) struct Disk {
    directories: BTreeMap<PathBuf, Directory>,
    pub tear: Option<usize>,
    pub fail_sync: bool,
}

impl Default for Disk {
    fn default() -> Self {
        Self {
            directories: BTreeMap::from([(PathBuf::new(), Directory::default())]),
            tear: None,
            fail_sync: false,
        }
    }
}

impl Disk {
    pub fn recover(mut self) -> Self {
        let mut recovered = Self::default();
        let mut reachable = vec![PathBuf::new()];
        while let Some(path) = reachable.pop() {
            let mut dir = self
                .directories
                .remove(&path)
                .expect("synced directory has an inode");
            dir.entries = dir.synced.clone();
            for (name, entry) in &dir.entries {
                match entry {
                    Entry::Directory => reachable.push(path.join(name)),
                    Entry::File(node) => {
                        let mut inode = node.lock().unwrap();
                        inode.bytes = inode.synced.clone();
                    }
                }
            }
            recovered.directories.insert(path, dir);
        }
        recovered
    }

    pub fn mkdir(&mut self, path: &Path) -> io::Result<()> {
        let path = normalize(path)?;
        let mut parent = PathBuf::new();
        for name in &path {
            let dir = self
                .directories
                .get_mut(&parent)
                .expect("parent directory exists");
            let new = match dir.entries.entry(name.to_owned()) {
                btree_map::Entry::Vacant(slot) => {
                    slot.insert(Entry::Directory);
                    true
                }
                btree_map::Entry::Occupied(slot) => match slot.get() {
                    Entry::Directory => false,
                    Entry::File(_) => return Err(ErrorKind::NotADirectory.into()),
                },
            };
            parent.push(name);
            if new {
                self.directories
                    .insert(parent.clone(), Directory::default());
            }
        }
        Ok(())
    }

    fn require_dir(&self, path: &Path) -> io::Result<()> {
        // Check ancestors to distinguish a missing path from traversal
        // through a file. The empty path is the implicit root.
        let mut prefix = PathBuf::new();
        for name in path {
            let dir = &self.directories[&prefix];
            match dir.entries.get(name) {
                Some(Entry::Directory) => prefix.push(name),
                Some(Entry::File(_)) => return Err(ErrorKind::NotADirectory.into()),
                None => return Err(ErrorKind::NotFound.into()),
            }
        }
        Ok(())
    }

    fn file_parent<'a>(&self, path: &'a Path) -> io::Result<(&'a Path, &'a OsStr)> {
        let name = path.file_name().ok_or(ErrorKind::IsADirectory)?;
        let parent = path.parent().expect("a normalized file name has a parent");
        self.require_dir(parent)?;
        Ok((parent, name))
    }

    fn lookup(&self, path: &Path) -> io::Result<&Node> {
        let (parent, name) = self.file_parent(path)?;
        match self.directories[parent].entries.get(name) {
            Some(Entry::File(node)) => Ok(node),
            Some(Entry::Directory) => Err(ErrorKind::IsADirectory.into()),
            None => Err(ErrorKind::NotFound.into()),
        }
    }

    pub fn open(&self, rt: SimRuntime, path: &Path) -> io::Result<SimFile> {
        let node = self.lookup(&normalize(path)?)?.clone();
        Ok(SimFile {
            rt,
            node,
            position: 0,
            access: Access::Read,
        })
    }

    pub fn create(&mut self, rt: SimRuntime, path: &Path) -> io::Result<SimFile> {
        let path = normalize(path)?;
        let (parent, name) = self.file_parent(&path)?;
        let dir = self.directories.get_mut(parent).expect("validated parent");
        let btree_map::Entry::Vacant(slot) = dir.entries.entry(name.to_owned()) else {
            return Err(ErrorKind::AlreadyExists.into());
        };
        let node = Node::default();
        slot.insert(Entry::File(node.clone()));
        Ok(SimFile {
            rt,
            node,
            position: 0,
            access: Access::Write,
        })
    }

    pub fn len(&self, path: &Path) -> io::Result<u64> {
        Ok(self.lookup(&normalize(path)?)?.lock().unwrap().bytes.len() as u64)
    }

    pub fn remove(&mut self, path: &Path) -> io::Result<()> {
        let path = normalize(path)?;
        self.lookup(&path)?;
        let (parent, name) = self.file_parent(&path)?;
        self.directories
            .get_mut(parent)
            .expect("validated parent")
            .entries
            .remove(name);
        Ok(())
    }

    pub fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        let (from, to) = (normalize(from)?, normalize(to)?);
        self.lookup(&from)?;
        let (to_parent, to_name) = self.file_parent(&to)?;
        if matches!(
            self.directories[to_parent].entries.get(to_name),
            Some(Entry::Directory)
        ) {
            return Err(ErrorKind::IsADirectory.into());
        }
        let (from_parent, from_name) = self.file_parent(&from)?;
        let entry = self
            .directories
            .get_mut(from_parent)
            .unwrap()
            .entries
            .remove(from_name)
            .unwrap();
        self.directories
            .get_mut(to_parent)
            .unwrap()
            .entries
            .insert(to_name.to_owned(), entry);
        Ok(())
    }

    fn check_sync(&mut self) -> io::Result<()> {
        if std::mem::take(&mut self.fail_sync) {
            Err(io::Error::other("injected sync failure"))
        } else {
            Ok(())
        }
    }

    pub fn sync_dir(&mut self, path: &Path) -> io::Result<()> {
        let path = normalize(path)?;
        self.require_dir(&path)?;
        self.check_sync()?;
        let dir = self
            .directories
            .get_mut(&path)
            .expect("validated directory");
        dir.synced.clone_from(&dir.entries);
        Ok(())
    }
}

// All paths are lexical, relative to the simulator's root. There are no
// symlinks, working-directory changes, mount points or platform prefixes.
fn normalize(path: &Path) -> io::Result<PathBuf> {
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => clean.push(name),
            Component::ParentDir => {
                clean.pop();
            }
            Component::RootDir | Component::CurDir => {}
            Component::Prefix(_) => return Err(ErrorKind::InvalidInput.into()),
        }
    }
    Ok(clean)
}

#[derive(PartialEq)]
enum Access {
    Read,
    Write,
    Closed,
}

/// An open inode in the simulated filesystem. Rename and unlink change name
/// lookup, not the identity or position of an existing handle.
pub struct SimFile {
    rt: SimRuntime,
    node: Node,
    position: u64,
    access: Access,
}

impl File for SimFile {
    async fn sync_all(&mut self) -> io::Result<()> {
        crate::yield_once().await;
        self.rt.io(|state| {
            state.process.disk.check_sync()?;
            let mut inode = self.node.lock().unwrap();
            inode.synced = inode.bytes.clone();
            Ok(())
        })
    }
}

impl AsyncRead for SimFile {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let Self {
            rt,
            node,
            position,
            access,
        } = self.get_mut();
        Poll::Ready(rt.io(|_| {
            if *access != Access::Read {
                return Err(ErrorKind::PermissionDenied.into());
            }
            let inode = node.lock().unwrap();
            let start = usize::try_from(*position)
                .unwrap_or(usize::MAX)
                .min(inode.bytes.len());
            let n = buf.len().min(inode.bytes.len() - start);
            buf[..n].copy_from_slice(&inode.bytes[start..start + n]);
            *position += n as u64;
            Ok(n)
        }))
    }
}

impl AsyncWrite for SimFile {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let Self {
            rt,
            node,
            position,
            access,
        } = self.get_mut();
        Poll::Ready(rt.io(|state| {
            if *access != Access::Write {
                return Err(ErrorKind::PermissionDenied.into());
            }
            if buf.is_empty() {
                return Ok(0);
            }
            let tear = state.process.disk.tear.take();
            let n = tear.map_or(buf.len(), |limit| limit.min(buf.len()));
            if n != 0 {
                let start = usize::try_from(*position).map_err(|_| ErrorKind::FileTooLarge)?;
                let end = start.checked_add(n).ok_or(ErrorKind::FileTooLarge)?;
                let mut inode = node.lock().unwrap();
                let extra = end.saturating_sub(inode.bytes.len());
                inode
                    .bytes
                    .try_reserve(extra)
                    .map_err(|_| ErrorKind::FileTooLarge)?;
                if extra != 0 {
                    inode.bytes.resize(end, 0);
                }
                inode.bytes[start..end].copy_from_slice(&buf[..n]);
                *position = end as u64;
            }
            if tear.is_some() {
                Err(io::Error::other("injected torn write"))
            } else {
                Ok(n)
            }
        }))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(self.rt.io(|_| Ok(())))
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        Poll::Ready(this.rt.io(|_| {
            if this.access == Access::Write {
                this.access = Access::Closed;
            }
            Ok(())
        }))
    }
}

impl AsyncSeek for SimFile {
    fn poll_seek(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        position: SeekFrom,
    ) -> Poll<io::Result<u64>> {
        let this = self.get_mut();
        Poll::Ready(this.rt.io(|_| {
            let target = match position {
                SeekFrom::Start(n) => Some(n),
                SeekFrom::Current(n) => this.position.checked_add_signed(n),
                SeekFrom::End(n) => {
                    (this.node.lock().unwrap().bytes.len() as u64).checked_add_signed(n)
                }
            }
            .ok_or(ErrorKind::InvalidInput)?;
            this.position = target;
            Ok(target)
        }))
    }
}
