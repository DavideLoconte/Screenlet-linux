//! The display's packets: UDP over the network, or datagram frames on the cable.

use crate::error::Result;
use crate::net::cable::Cable;
use std::net::{SocketAddr, UdpSocket};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub enum Datagrams {
    Udp(UdpSocket, SocketAddr),
    Cable(Arc<Cable>),
}

/// Room for a keyframe at the highest bitrate, no more: a deeper queue only
/// makes the next frames later when the network slows.
pub fn udp_socket() -> Result<UdpSocket> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;

    let size: libc::c_int = 1 << 20;
    unsafe { libc::setsockopt(socket.as_raw_fd(), libc::SOL_SOCKET, libc::SO_SNDBUF, &size as *const _ as *const _, 4) };

    Ok(socket)
}

impl Datagrams {
    pub fn send(&self, packets: &[&[u8]], batch: &mut Vec<u8>) {
        match self {
            Datagrams::Udp(socket, to) => send_many(socket, to, packets),
            Datagrams::Cable(cable) => {
                let _ = cable.send_datagrams(packets.iter().copied(), batch);
            }
        }
    }

    /// The bytes still waiting to leave the socket; the cable cannot tell.
    pub fn queued(&self) -> Option<usize> {
        let Datagrams::Udp(socket, _) = self else {
            return None;
        };

        let mut n: libc::c_int = 0;
        (unsafe { libc::ioctl(socket.as_raw_fd(), libc::TIOCOUTQ, &mut n) } == 0).then_some(n as usize)
    }

    pub fn cable_lost(&self) -> bool {
        matches!(self, Datagrams::Cable(c) if !c.alive())
    }

    /// The app's packets, from a thread reading the socket or from the cable's own.
    pub fn listen(&self, stop: Arc<AtomicBool>) -> Result<Receiver<Vec<u8>>> {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();

        match self {
            Datagrams::Cable(cable) => {
                let tx = Mutex::new(tx);
                *cable.on_datagram.lock().unwrap() = Some(Box::new(move |d: &[u8]| {
                    let _ = tx.lock().unwrap().send(d.to_vec());
                }));
            }
            Datagrams::Udp(socket, to) => {
                let (socket, app) = (socket.try_clone()?, to.ip());
                socket.set_read_timeout(Some(Duration::from_millis(200)))?;

                std::thread::Builder::new().name("screenlet-udp-in".into()).spawn(move || {
                    let mut buffer = [0u8; 2048];
                    while !stop.load(Ordering::Relaxed) {
                        if let Ok((n, from)) = socket.recv_from(&mut buffer) {
                            if from.ip() == app && tx.send(buffer[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                    }
                })?;
            }
        }

        Ok(rx)
    }

    /// The cable keeps running after the session: it stops handing packets to it.
    pub fn release(&self) {
        if let Datagrams::Cable(cable) = self {
            *cable.on_datagram.lock().unwrap() = None;
        }
    }
}

/// A whole frame's packets in as few system calls as `sendmmsg` takes.
fn send_many(socket: &UdpSocket, to: &SocketAddr, packets: &[&[u8]]) {
    let SocketAddr::V4(v4) = to else {
        for p in packets {
            let _ = socket.send_to(p, to);
        }
        return;
    };

    let address = libc::sockaddr_in {
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: v4.port().to_be(),
        sin_addr: libc::in_addr { s_addr: u32::from_ne_bytes(v4.ip().octets()) },
        sin_zero: [0; 8],
    };

    let mut iovecs: Vec<libc::iovec> = packets.iter()
        .map(|p| libc::iovec { iov_base: p.as_ptr() as *mut _, iov_len: p.len() }).collect();
    let mut headers: Vec<libc::mmsghdr> = iovecs.iter_mut().map(|iov| {
        let mut h: libc::mmsghdr = unsafe { std::mem::zeroed() };
        h.msg_hdr.msg_name = &address as *const _ as *mut _;
        h.msg_hdr.msg_namelen = std::mem::size_of::<libc::sockaddr_in>() as u32;
        h.msg_hdr.msg_iov = iov;
        h.msg_hdr.msg_iovlen = 1;
        h
    }).collect();

    let mut at = 0;
    while at < headers.len() {
        let n = unsafe { libc::sendmmsg(socket.as_raw_fd(), headers[at..].as_mut_ptr(), (headers.len() - at) as u32, 0) };
        if n <= 0 {
            break; // the queue full or the network gone: the app asks for a keyframe
        }
        at += n as usize;
    }
}
