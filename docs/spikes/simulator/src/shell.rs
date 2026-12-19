use argon2::{Argon2, Params};
use futures_channel::mpsc;
use futures_util::StreamExt;
use serde::Deserialize;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub trait Runtime: Clone + 'static {
    fn spawn(&self, task: impl Future<Output = ()> + 'static);
    async fn sleep(&self, ticks: u64);

    fn channel<T>(&self) -> (mpsc::UnboundedSender<T>, mpsc::UnboundedReceiver<T>) {
        mpsc::unbounded()
    }
}

#[derive(Default, Debug, PartialEq)]
pub struct Disk {
    pub rows: Vec<(u32, [u8; 16])>,
    pub delivered: usize,
}

#[derive(Deserialize)]
struct Request {
    id: u32,
}

fn parse(raw: &[u8]) -> (u32, [u8; 16]) {
    let mut headers = [httparse::EMPTY_HEADER; 4];
    let mut req = httparse::Request::new(&mut headers);
    let offset = req.parse(raw).unwrap().unwrap();
    assert_eq!(req.method, Some("POST"));
    let Request { id } = serde_json::from_slice(&raw[offset..]).unwrap();
    // Tiny cost and fixed salt for a repeatable CPU fixture only.
    let params = Params::new(32, 1, 1, Some(16)).unwrap();
    let argon = Argon2::new(Default::default(), Default::default(), params);
    let mut tag = [0; 16];
    argon
        .hash_password_into(&id.to_le_bytes(), b"fixture-salt", &mut tag)
        .unwrap();
    (id, tag)
}

pub fn boot(rt: impl Runtime, disk: Rc<RefCell<Disk>>, restart: bool) {
    let (tx, mut rx) = rt.channel();
    rt.spawn(async move {
        if !restart {
            for raw in [
                b"POST / HTTP/1.1\r\nContent-Length: 8\r\n\r\n{\"id\":1}",
                b"POST / HTTP/1.1\r\nContent-Length: 8\r\n\r\n{\"id\":2}",
            ] {
                tx.unbounded_send(parse(raw)).unwrap();
            }
        }
    });

    let done = Rc::new(Cell::new(false));
    let finished = done.clone();
    let store = disk.clone();
    let clock = rt.clone();
    rt.spawn(async move {
        while let Some(row) = rx.next().await {
            clock.sleep(1).await;
            // Each committed record doubles as its outbox entry.
            store.borrow_mut().rows.push(row);
        }
        finished.set(true);
    });

    let clock = rt.clone();
    rt.spawn(async move {
        loop {
            clock.sleep(2).await;
            let mut db = disk.borrow_mut();
            while db.delivered < db.rows.len() {
                let row = db.rows[db.delivered];
                assert_eq!(row.0 as usize, db.delivered + 1);
                db.delivered += 1;
            }
            if done.get() {
                return;
            }
        }
    });
}
