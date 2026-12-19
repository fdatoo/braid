use rusqlite::{Connection, OpenFlags};
use std::{cell::RefCell, ffi::CStr, path::Path, sync::Arc};

#[path = "../../../../tests/support/vfs.rs"]
mod native;

pub(super) use native::{Call, Fault, File, Point, Run};

thread_local! {
    static DEVICE: RefCell<Option<native::Device>> = const { RefCell::new(None) };
}

fn disk_for(_: &CStr, _: File) -> Option<native::Device> {
    DEVICE.with_borrow(Clone::clone)
}

pub(super) fn record(main: Vec<u8>, target: Option<(usize, Fault)>, run: impl FnOnce()) -> Run {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            DEVICE.with_borrow_mut(|slot| *slot = None);
        }
    }
    let device = native::Device::default();
    *device.lock().unwrap() = Some(native::Disk::new(
        main,
        Vec::new(),
        move |index, _| {
            target
                .filter(|(at, _)| *at == index)
                .map(|(_, fault)| fault)
        },
        None,
    ));
    DEVICE.with_borrow_mut(|slot| {
        assert!(slot.is_none());
        *slot = Some(Arc::clone(&device));
    });
    let _reset = Reset;
    run();
    device.lock().unwrap().take().unwrap().snapshot()
}

pub(super) fn group(group: usize) {
    DEVICE.with_borrow(|device| {
        let mut slot = device.as_ref().unwrap().lock().unwrap();
        let disk = slot.as_mut().unwrap();
        assert!(!disk.frozen, "writer executed a job after the crash");
        disk.group = group;
    });
}

pub(super) fn open(path: &Path, flags: OpenFlags) -> Connection {
    native::register(false);
    Connection::open_with_flags_and_vfs(path, flags, native::NAME).unwrap()
}
