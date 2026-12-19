//! Test-only shim for the bundled Unix VFS. SQLite still uses the real files
//! and locking. A separate byte image represents what survives power loss.

use rusqlite::ffi as sqlite;
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr, slice,
    sync::{Arc, Mutex, Once},
};

pub(super) const NAME: &CStr = c"braid-test-crash";
const PAGE_SIZE: usize = 4096;
pub(super) type Device = Arc<Mutex<Option<Disk>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum File {
    Main,
    Wal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Call {
    Write { page: bool },
    Sync { dirty_page: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Point {
    pub group: usize,
    pub file: File,
    pub call: Call,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Fault {
    LoseUnsynced,
    TearPage,
    // The call reached disk, but SQLite saw an error instead of success.
    ErrorAfterSync,
    WriteError,
}

#[derive(Default)]
struct Image {
    live: Vec<u8>,
    durable: Vec<u8>,
    last_page: Option<PageTail>,
}

struct PageTail {
    offset: usize,
    bytes: Vec<u8>,
}

impl Image {
    fn write(&mut self, offset: usize, bytes: &[u8]) {
        if bytes.len() == PAGE_SIZE {
            // Keep the first byte of the new page and the old tail.
            let start = offset + 1;
            let end = offset + bytes.len();
            let mut tail = vec![0; bytes.len() - 1];
            if let Some(old) = self.live.get(start..end.min(self.live.len())) {
                tail[..old.len()].copy_from_slice(old);
            }
            self.last_page = Some(PageTail {
                offset: start,
                bytes: tail,
            });
        }
        put(&mut self.live, offset, bytes);
    }

    fn sync(&mut self) {
        self.durable.clone_from(&self.live);
        self.last_page = None;
    }

    fn tear(&mut self) {
        let tail = self.last_page.take().expect("fault targets a page write");
        put(&mut self.live, tail.offset, &tail.bytes);
        self.sync();
    }
}

fn put(image: &mut Vec<u8>, offset: usize, bytes: &[u8]) {
    let end = offset + bytes.len();
    if image.len() < end {
        image.resize(end, 0);
    }
    image[offset..end].copy_from_slice(bytes);
}

pub(super) struct Disk {
    files: [Image; 2],
    trace: Vec<Point>,
    pub group: usize,
    select: Box<dyn Fn(usize, Point) -> Option<Fault> + Send>,
    on_fault: Option<Box<dyn FnOnce(Run) + Send>>,
    // Once observed, the power-loss image cannot be changed by cleanup I/O.
    pub frozen: bool,
}

impl Disk {
    pub(super) fn new(
        main: Vec<u8>,
        wal: Vec<u8>,
        select: impl Fn(usize, Point) -> Option<Fault> + Send + 'static,
        on_fault: Option<Box<dyn FnOnce(Run) + Send>>,
    ) -> Self {
        let image = |durable: Vec<u8>| Image {
            live: durable.clone(),
            durable,
            last_page: None,
        };
        Self {
            files: [image(main), image(wal)],
            trace: Vec::new(),
            group: 0,
            select: Box::new(select),
            on_fault,
            frozen: false,
        }
    }

    pub(super) fn snapshot(&self) -> Run {
        Run {
            trace: self.trace.clone(),
            hit: self.frozen,
            main: self.files[File::Main as usize].durable.clone(),
            wal: self.files[File::Wal as usize].durable.clone(),
        }
    }

    fn freeze(&mut self) {
        self.frozen = true;
        if let Some(report) = self.on_fault.take() {
            report(self.snapshot());
        }
    }

    fn image(&mut self, file: File) -> &mut Image {
        &mut self.files[file as usize]
    }

    fn visit(&mut self, file: File, call: Call) -> Option<Fault> {
        let i = self.trace.len();
        let point = Point {
            group: self.group,
            file,
            call,
        };
        self.trace.push(point);
        (self.select)(i, point)
    }
}

pub(crate) struct Run {
    pub trace: Vec<Point>,
    pub hit: bool,
    pub main: Vec<u8>,
    pub wal: Vec<u8>,
}

pub(super) fn register(make_default: bool) {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        // SAFETY: the bundled Unix VFS is registered for the process lifetime.
        // Copy its table unchanged except for xOpen. Registration is non-default,
        // once unless the caller is an isolated conformance subprocess.
        // The new table must outlive SQLite's global registry.
        unsafe {
            let parent = sqlite::sqlite3_vfs_find(c"unix".as_ptr());
            assert!(!parent.is_null());
            let wrapper = Box::into_raw(Box::new(sqlite::sqlite3_vfs {
                zName: NAME.as_ptr(),
                pNext: ptr::null_mut(),
                xOpen: Some(open_file),
                ..*parent
            }));
            assert_eq!(
                sqlite::sqlite3_vfs_register(wrapper, i32::from(make_default)),
                sqlite::SQLITE_OK
            );
        }
    });
}

#[repr(C)]
struct Methods {
    table: sqlite::sqlite3_io_methods,
    parent: *const sqlite::sqlite3_io_methods,
    file: File,
    device: Device,
}

impl Methods {
    fn track<T>(&self, f: impl FnOnce(&mut Disk) -> T) -> Option<T> {
        self.device.lock().unwrap().as_mut().map(f)
    }
}

unsafe extern "C" fn open_file(
    _vfs: *mut sqlite::sqlite3_vfs,
    name: *const c_char,
    file: *mut sqlite::sqlite3_file,
    flags: c_int,
    actual_flags: *mut c_int,
) -> c_int {
    // SAFETY: SQLite supplied arguments for a native Unix file of unchanged
    // szOsFile. The original methods continue receiving that native file
    // pointer, including SHM, locking, file controls and reads.
    unsafe {
        let parent = sqlite::sqlite3_vfs_find(c"unix".as_ptr());
        let status = ((*parent).xOpen.unwrap())(parent, name, file, flags, actual_flags);
        if status != sqlite::SQLITE_OK {
            return status;
        }
        let kind = if flags & sqlite::SQLITE_OPEN_MAIN_DB != 0 {
            File::Main
        } else if flags & sqlite::SQLITE_OPEN_WAL != 0 {
            File::Wal
        } else {
            return status;
        };
        if name.is_null() {
            return status;
        }
        let Some(device) = super::disk_for(CStr::from_ptr(name), kind) else {
            return status;
        };
        let parent = (*file).pMethods;
        let methods = Box::new(Methods {
            table: sqlite::sqlite3_io_methods {
                xClose: Some(close),
                xWrite: Some(write),
                xSync: Some(sync),
                xTruncate: Some(truncate),
                ..*parent
            },
            parent,
            file: kind,
            device,
        });
        (*file).pMethods = Box::into_raw(methods).cast();
        status
    }
}

unsafe extern "C" fn close(file: *mut sqlite::sqlite3_file) -> c_int {
    // SAFETY: our xClose is only registered on a native file with a boxed
    // Methods table. Restore the table before native close and free ours once.
    unsafe {
        let methods = Box::from_raw((*file).pMethods.cast::<Methods>().cast_mut());
        (*file).pMethods = methods.parent;
        ((*methods.parent).xClose.unwrap())(file)
    }
}

unsafe extern "C" fn write(
    file: *mut sqlite::sqlite3_file,
    bytes: *const c_void,
    len: c_int,
    offset: i64,
) -> c_int {
    let Ok(offset) = usize::try_from(offset) else {
        return sqlite::SQLITE_IOERR_WRITE;
    };
    if len <= 0 || bytes.is_null() {
        return sqlite::SQLITE_IOERR_WRITE;
    }
    // SAFETY: our callbacks receive a live native file with our own table.
    // SQLite supplies len readable bytes for the duration of xWrite.
    let (methods, bytes) = unsafe {
        (
            &*(*file).pMethods.cast::<Methods>(),
            slice::from_raw_parts(bytes.cast::<u8>(), len as usize),
        )
    };
    let inject = methods.track(|disk| {
        let fault = disk.visit(
            methods.file,
            Call::Write {
                page: bytes.len() == PAGE_SIZE,
            },
        );
        if let Some(fault) = fault {
            if matches!(fault, Fault::TearPage) {
                let image = disk.image(methods.file);
                image.write(offset, bytes);
                image.tear();
            }
            disk.freeze();
        }
        fault.is_some()
    });
    if inject == Some(true) {
        return sqlite::SQLITE_IOERR_WRITE;
    }
    // SAFETY: forward to the original xWrite with the original arguments.
    let rc = unsafe {
        ((*methods.parent).xWrite.unwrap())(file, bytes.as_ptr().cast(), len, offset as i64)
    };
    if rc == sqlite::SQLITE_OK {
        methods.track(|disk| {
            if !disk.frozen {
                disk.image(methods.file).write(offset, bytes);
            }
        });
    }
    rc
}

#[test]
fn tear_preserves_older_bytes_beyond_the_written_prefix() {
    let mut image = Image::default();
    image.write(0, &[1; PAGE_SIZE]);
    image.sync();
    image.write(0, &[2; PAGE_SIZE]);
    image.write(PAGE_SIZE, &[3; PAGE_SIZE]);
    image.write(0, &[4; PAGE_SIZE]);
    image.tear();
    assert_eq!(image.durable[0], 4);
    assert_eq!(image.durable[1..PAGE_SIZE], [2; PAGE_SIZE - 1]);
    assert_eq!(image.durable[PAGE_SIZE..], [3; PAGE_SIZE]);
}

unsafe extern "C" fn sync(file: *mut sqlite::sqlite3_file, flags: c_int) -> c_int {
    // SAFETY: our callback is only installed on a live file with our table.
    let methods = unsafe { &*(*file).pMethods.cast::<Methods>() };
    let fault = methods
        .track(|disk| {
            let dirty_page = disk.image(methods.file).last_page.is_some();
            let fault = disk.visit(methods.file, Call::Sync { dirty_page });
            if matches!(fault, Some(Fault::LoseUnsynced | Fault::TearPage)) {
                if matches!(fault, Some(Fault::TearPage)) {
                    disk.image(methods.file).tear();
                }
                disk.freeze();
            }
            fault
        })
        .flatten();
    if matches!(fault, Some(Fault::LoseUnsynced | Fault::TearPage)) {
        return sqlite::SQLITE_IOERR_FSYNC;
    }
    // SAFETY: forward to the native xSync with the original arguments.
    let rc = unsafe { ((*methods.parent).xSync.unwrap())(file, flags) };
    if rc == sqlite::SQLITE_OK {
        methods.track(|disk| {
            if !disk.frozen {
                disk.image(methods.file).sync();
                if fault.is_some() {
                    disk.freeze();
                }
            }
        });
        if fault.is_some() {
            return sqlite::SQLITE_IOERR_FSYNC;
        }
    }
    rc
}

unsafe extern "C" fn truncate(file: *mut sqlite::sqlite3_file, len: i64) -> c_int {
    // SAFETY: our callback is only installed on a live file with our table
    // and forwards the original xTruncate arguments.
    let (methods, rc) = unsafe {
        let methods = &*(*file).pMethods.cast::<Methods>();
        (methods, ((*methods.parent).xTruncate.unwrap())(file, len))
    };
    if rc == sqlite::SQLITE_OK {
        methods.track(|disk| {
            if !disk.frozen {
                let image = disk.image(methods.file);
                let len = len as usize;
                image.live.resize(len, 0);
                if let Some(tail) = &mut image.last_page {
                    tail.bytes.truncate(len.saturating_sub(tail.offset));
                    if tail.bytes.is_empty() {
                        image.last_page = None;
                    }
                }
            }
        });
    }
    rc
}
