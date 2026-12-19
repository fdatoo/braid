use crate::shell::{self, Disk, Runtime};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone)]
struct Live;

impl Runtime for Live {
    fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        tokio::task::spawn_local(task);
    }

    async fn sleep(&self, ticks: u64) {
        tokio::time::sleep(Duration::from_millis(ticks)).await;
    }
}

pub fn run() -> Disk {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let tasks = tokio::task::LocalSet::new();
    let disk = Rc::new(RefCell::new(Disk::default()));
    tasks.block_on(&rt, async { shell::boot(Live, disk.clone(), false) });
    rt.block_on(tasks);
    Rc::into_inner(disk).unwrap().into_inner()
}
