use crate::shell::{self, Disk, Runtime};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::future::poll_fn;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

type Ready = Arc<Mutex<BTreeSet<usize>>>;
type Tasks = RefCell<Vec<Option<Pin<Box<dyn Future<Output = ()>>>>>>;

struct Signal(usize, Ready);

impl Wake for Signal {
    fn wake(self: Arc<Self>) {
        self.1.lock().unwrap().insert(self.0);
    }
}

#[derive(Clone, Default)]
struct Sim {
    now: Rc<Cell<u64>>,
    timers: Rc<RefCell<BTreeMap<u64, Vec<Waker>>>>,
    ready: Ready,
    tasks: Weak<Tasks>,
}

impl Runtime for Sim {
    fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        let tasks = self.tasks.upgrade().unwrap();
        let mut tasks = tasks.borrow_mut();
        self.ready.lock().unwrap().insert(tasks.len());
        tasks.push(Some(Box::pin(task)));
    }

    async fn sleep(&self, ticks: u64) {
        let deadline = self.now.get() + ticks;
        poll_fn(|cx| {
            if self.now.get() >= deadline {
                return Poll::Ready(());
            }
            self.timers
                .borrow_mut()
                .entry(deadline)
                .or_default()
                .push(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}

impl Sim {
    fn next(&self, seed: &mut u64) -> usize {
        if self.ready.lock().unwrap().is_empty() {
            let (time, alarms) = self.timers.borrow_mut().pop_first().expect("deadlock");
            self.now.set(time);
            for alarm in alarms {
                alarm.wake();
            }
        }
        let mut ready = self.ready.lock().unwrap();
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let index = (*seed >> 32) as usize % ready.len();
        let id = *ready.iter().nth(index).unwrap();
        ready.remove(&id);
        id
    }
}

pub fn run(mut seed: u64, crash: bool) -> (String, Disk) {
    let mut trace = String::new();
    let disk = Rc::new(RefCell::new(Disk::default()));
    let mut time = 0;
    for restart in [false, true] {
        let tasks = Rc::new(Tasks::default());
        let rt = Sim {
            tasks: Rc::downgrade(&tasks),
            ..Sim::default()
        };
        rt.now.set(time);
        shell::boot(rt.clone(), disk.clone(), restart);
        for _ in 0..100 {
            let id = rt.next(&mut seed);
            time = rt.now.get();
            let Some(mut task) = tasks.borrow_mut()[id].take() else {
                continue;
            };
            let waker = Waker::from(Arc::new(Signal(id, rt.ready.clone())));
            if task
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
            {
                tasks.borrow_mut()[id] = Some(task);
            }
            let db = disk.borrow();
            assert!(db.delivered <= db.rows.len());
            writeln!(trace, "{time} poll {id} {} {}", db.rows.len(), db.delivered).unwrap();
            if crash && !restart && db.rows.len() == 1 {
                assert_eq!(db.delivered, 0);
                writeln!(trace, "{time} crash").unwrap();
                break;
            }
            if tasks.borrow().iter().all(Option::is_none) {
                assert_eq!(restart, crash);
                assert_eq!(db.rows.len(), db.delivered);
                writeln!(trace, "{db:?}").unwrap();
                drop(db);
                return (trace, Rc::into_inner(disk).unwrap().into_inner());
            }
        }
        assert!(trace.ends_with("crash\n"), "step limit reached");
        // Only the harness and disk survive. Tasks hold weak queue references.
        drop(tasks);
        assert_eq!(Rc::strong_count(&disk), 1);
    }
    panic!("restart failed")
}
