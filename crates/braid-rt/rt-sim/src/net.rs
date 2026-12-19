use crate::{
    SimRuntime,
    time::{Alarm, Alarms, Deadline},
};
use braid_rt::{AsyncRead, AsyncWrite, Duration, TcpListener};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::poll_fn,
    io::{self, ErrorKind},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    pin::Pin,
    task::{Context, Poll, Waker},
};

/// An intentional violation of reliable TCP delivery. Faults operate on one
/// nonempty `poll_write` buffer, not on protocol messages or real TCP packets.
/// The writer still observes a successful write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SocketFault {
    /// Discard the bytes.
    Drop,
    /// Deliver at a virtual deadline. Later writes can overtake this one.
    Delay(Duration),
    /// Deliver two consecutive copies of the bytes.
    Duplicate,
}

pub(crate) struct Network {
    listeners: BTreeMap<SocketAddr, Listener>,
    pipes: BTreeMap<u64, Pipe>,
    next_pipe: u64,
    next_port: u16,
    pub fault: Option<SocketFault>,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            listeners: BTreeMap::new(),
            pipes: BTreeMap::new(),
            next_pipe: 0,
            next_port: 49152,
            fault: None,
        }
    }
}

#[derive(Default)]
struct Listener {
    pending: VecDeque<(End, SocketAddr)>,
    waiter: Option<Waker>,
}

struct Pipe {
    bytes: VecDeque<u8>,
    writer_open: bool,
    delayed: BTreeSet<Deadline>,
    reader: Option<Waker>,
}

struct End {
    incoming: u64,
    outgoing: u64,
}

fn wildcard(address: SocketAddr) -> SocketAddr {
    let ip = if address.is_ipv4() {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    } else {
        IpAddr::V6(Ipv6Addr::UNSPECIFIED)
    };
    SocketAddr::new(ip, address.port())
}

impl Network {
    fn ephemeral(&mut self, mut address: SocketAddr) -> io::Result<SocketAddr> {
        const FIRST: u16 = 49152;
        for _ in FIRST..=u16::MAX {
            let port = self.next_port;
            self.next_port = if port == u16::MAX { FIRST } else { port + 1 };
            address.set_port(port);
            if !self.bind_conflicts(address) {
                return Ok(address);
            }
        }
        Err(ErrorKind::AddrNotAvailable.into())
    }

    fn bind_conflicts(&self, address: SocketAddr) -> bool {
        if address.ip().is_unspecified() {
            self.listeners
                .keys()
                .any(|bound| bound.port() == address.port() && bound.is_ipv4() == address.is_ipv4())
        } else {
            self.listeners.contains_key(&address) || self.listeners.contains_key(&wildcard(address))
        }
    }

    pub fn listen(&mut self, rt: SimRuntime, mut address: SocketAddr) -> io::Result<SimListener> {
        if address.port() == 0 {
            address = self.ephemeral(address)?;
        } else if self.bind_conflicts(address) {
            return Err(ErrorKind::AddrInUse.into());
        }
        self.listeners.insert(address, Listener::default());
        Ok(SimListener { rt, address })
    }

    fn pipe(&mut self) -> u64 {
        let id = self.next_pipe;
        self.next_pipe += 1;
        self.pipes.insert(
            id,
            Pipe {
                bytes: VecDeque::new(),
                writer_open: true,
                delayed: BTreeSet::new(),
                reader: None,
            },
        );
        id
    }

    fn connect(&mut self, address: SocketAddr) -> io::Result<(End, Option<Waker>)> {
        let binding = if self.listeners.contains_key(&address) {
            address
        } else {
            wildcard(address)
        };
        if !self.listeners.contains_key(&binding) {
            return Err(ErrorKind::ConnectionRefused.into());
        }
        let peer = self.ephemeral(address)?;
        let incoming = self.pipe();
        let outgoing = self.pipe();
        let listener = self
            .listeners
            .get_mut(&binding)
            .expect("bound listener exists");
        listener.pending.push_back((
            End {
                incoming: outgoing,
                outgoing: incoming,
            },
            peer,
        ));
        Ok((End { incoming, outgoing }, listener.waiter.take()))
    }

    fn close_writer(&mut self, id: u64) -> Option<Waker> {
        let pipe = self.pipes.get_mut(&id)?;
        pipe.writer_open = false;
        pipe.reader.take()
    }

    fn drop_end(&mut self, alarms: &mut Alarms, end: &End) -> Option<Waker> {
        if let Some(pipe) = self.pipes.remove(&end.incoming) {
            for key in pipe.delayed {
                alarms.remove(key);
            }
        }
        self.close_writer(end.outgoing)
    }

    pub fn deliver(&mut self, id: u64, key: Deadline, bytes: Vec<u8>) -> Option<Waker> {
        let pipe = self.pipes.get_mut(&id)?;
        pipe.delayed.remove(&key);
        pipe.bytes.extend(bytes);
        pipe.reader.take()
    }
}

pub(crate) fn connect(rt: &SimRuntime, address: SocketAddr) -> io::Result<SimStream> {
    let (end, wake) = rt.io(|state| state.process.network.connect(address))?;
    if let Some(waker) = wake {
        waker.wake();
    }
    Ok(SimStream {
        rt: rt.clone(),
        end,
    })
}

/// In-process TCP listener in the simulated network.
pub struct SimListener {
    rt: SimRuntime,
    address: SocketAddr,
}

impl TcpListener for SimListener {
    type Stream = SimStream;

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.rt.io(|_| Ok(self.address))
    }

    async fn accept(&mut self) -> io::Result<(Self::Stream, SocketAddr)> {
        poll_fn(|cx| {
            self.rt
                .io(|state| {
                    let listener = state
                        .process
                        .network
                        .listeners
                        .get_mut(&self.address)
                        .expect("the listener handle owns its binding");
                    if let Some((end, peer)) = listener.pending.pop_front() {
                        listener.waiter = None;
                        Ok(Poll::Ready(Ok((
                            SimStream {
                                rt: self.rt.clone(),
                                end,
                            },
                            peer,
                        ))))
                    } else {
                        listener.waiter = Some(cx.waker().clone());
                        Ok(Poll::Pending)
                    }
                })
                .unwrap_or_else(|err| Poll::Ready(Err(err)))
        })
        .await
    }
}

impl Drop for SimListener {
    fn drop(&mut self) {
        let wake = self.rt.access(|state| {
            let process = &mut state.process;
            let listener = process.network.listeners.remove(&self.address);
            listener
                .into_iter()
                .flat_map(|listener| listener.pending)
                .filter_map(|(end, _)| process.network.drop_end(&mut process.alarms, &end))
                .collect::<Vec<_>>()
        });
        for waker in wake.into_iter().flatten() {
            waker.wake();
        }
    }
}

/// Simulated duplex byte stream. With no fault injected, writes arrive in
/// order and closing one writer still permits reads in the opposite direction.
pub struct SimStream {
    rt: SimRuntime,
    end: End,
}

impl AsyncRead for SimStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        self.rt
            .io(|state| {
                let pipe = state
                    .process
                    .network
                    .pipes
                    .get_mut(&self.end.incoming)
                    .expect("the stream handle owns its receive pipe");
                if buf.is_empty()
                    || (!pipe.writer_open && pipe.delayed.is_empty() && pipe.bytes.is_empty())
                {
                    return Ok(Poll::Ready(Ok(0)));
                }
                if pipe.bytes.is_empty() {
                    pipe.reader = Some(cx.waker().clone());
                    return Ok(Poll::Pending);
                }
                let n = buf.len().min(pipe.bytes.len());
                for (dst, byte) in buf.iter_mut().zip(pipe.bytes.drain(..n)) {
                    *dst = byte;
                }
                pipe.reader = None;
                Ok(Poll::Ready(Ok(n)))
            })
            .unwrap_or_else(|err| Poll::Ready(Err(err)))
    }
}

impl AsyncWrite for SimStream {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let outgoing = self.end.outgoing;
        let result = self.rt.io(|state| {
            let process = &mut state.process;
            let pipe = process
                .network
                .pipes
                .get_mut(&outgoing)
                .ok_or(ErrorKind::BrokenPipe)?;
            if !pipe.writer_open {
                return Err(ErrorKind::BrokenPipe.into());
            }
            if buf.is_empty() {
                return Ok(None);
            }
            match process.network.fault.take() {
                Some(SocketFault::Drop) => return Ok(None),
                Some(SocketFault::Delay(delay)) if !delay.is_zero() => {
                    let at = state.now.saturating_add(delay);
                    if at > state.now {
                        pipe.delayed.insert(process.alarms.insert(
                            at,
                            Alarm::Packet {
                                pipe: outgoing,
                                bytes: buf.to_vec(),
                            },
                        ));
                        return Ok(None);
                    }
                }
                Some(SocketFault::Duplicate) => pipe.bytes.extend(buf),
                _ => {}
            }
            pipe.bytes.extend(buf);
            Ok(pipe.reader.take())
        });
        Poll::Ready(result.map(|wake| {
            if let Some(waker) = wake {
                waker.wake();
            }
            buf.len()
        }))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(self.rt.io(|_| Ok(())))
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = self
            .rt
            .io(|state| Ok(state.process.network.close_writer(self.end.outgoing)));
        Poll::Ready(result.map(|wake| {
            if let Some(waker) = wake {
                waker.wake();
            }
        }))
    }
}

impl Drop for SimStream {
    fn drop(&mut self) {
        let wake = self
            .rt
            .access(|state| {
                let process = &mut state.process;
                process.network.drop_end(&mut process.alarms, &self.end)
            })
            .flatten();
        if let Some(waker) = wake {
            waker.wake();
        }
    }
}
