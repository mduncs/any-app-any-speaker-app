//! The existing Tailscale pair and separately approved Nearby peer have
//! independent, bounded media pipes. Never use UDP fallback for Nearby.
use audio_transport::{is_tailnet, Packet, MAX_DATAGRAM};
use audio_types::Format;
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::SocketAddr,
    path::Path,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

// Separate pipe threads keep child startup, reads and writes off the real-time
// worker. A stalled helper must never build an unbounded playout queue.
const DEPTH: usize = 16;
const FRESH_MS: u64 = 240;
// A Wi-Fi offer lagged the wire by 284 ms in a real opening. Retain
// headroom for a second control interval, not a fixed playout delay.
const OPENING_MS: u64 = 650;
const OPENING_PACKETS: usize = 192;
struct Frame {
    data: [u8; MAX_DATAGRAM + 2],
    size: usize,
    arrived: u64,
}
impl Frame {
    fn new(data: &[u8]) -> Self {
        let mut packet = Self {
            data: [0; MAX_DATAGRAM + 2],
            size: data.len(),
            arrived: 0,
        };
        packet.data[..2].copy_from_slice(&(data.len() as u16).to_be_bytes());
        packet.data[2..2 + data.len()].copy_from_slice(data);
        packet
    }
}

#[derive(Default)]
pub struct Cable {
    pub nearby: route_control::nearby::Media,
    nearby_in: u64,
    nearby_out: u64,
    peer: Option<SocketAddr>,
    link: Option<Pipes>,
    sent: u64,
    received: u64,
    fallback: u64,
    opening: VecDeque<(u64, SocketAddr, Packet)>,
    primed: u64,
    ingress_ns: u64,
}
struct Pipes {
    start: Instant,
    alive: Arc<AtomicU64>,
    out: SyncSender<Frame>,
    incoming: Receiver<Frame>,
}

pub fn paired_peer(dir: &Path, port: u16) -> Option<SocketAddr> {
    let path = dir.join("cable-peer");
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 96 {
        return None;
    }
    let peer: SocketAddr = std::fs::read_to_string(path).ok()?.trim().parse().ok()?;
    (is_tailnet(peer.ip()) && peer.port() == port && port != 0).then_some(peer)
}

impl Cable {
    pub fn new(local: SocketAddr, peer: Option<SocketAddr>) -> Self {
        let link = peer
            .filter(|p| is_tailnet(local.ip()) && local.ip() != p.ip() && local.port() == p.port())
            .and_then(|p| connect(local, p).ok());
        Self {
            peer,
            link,
            ..Default::default()
        }
    }
    pub fn with_nearby(mut self, nearby: route_control::nearby::Media) -> Self {
        self.nearby = nearby;
        self
    }
    pub fn rebind(&mut self, bind: SocketAddr) {
        *self = Self::new(bind, self.peer).with_nearby(self.nearby.clone());
    }
    pub fn active(&self) -> bool {
        self.nearby.active() || self.peer.is_some_and(|peer| self.ready(peer))
    }
    pub fn ready(&self, peer: SocketAddr) -> bool {
        if peer == route_control::nearby::endpoint() {
            return self.nearby.active();
        }
        if self.peer != Some(peer) {
            return false;
        }
        self.link.as_ref().is_some_and(|p| {
            let last = p.alive.load(Ordering::Acquire);
            last != 0 && now_ms(p.start).saturating_sub(last) <= FRESH_MS
        })
    }
    pub fn send(&mut self, peer: SocketAddr, payload: &[u8]) -> bool {
        if peer == route_control::nearby::endpoint() {
            let sent = self.nearby.send(payload);
            self.nearby_out += u64::from(sent);
            return sent;
        }
        if payload.is_empty() || payload.len() > MAX_DATAGRAM || self.peer != Some(peer) {
            return false;
        }
        if self.ready(peer)
            && self
                .link
                .as_ref()
                .is_some_and(|p| p.out.try_send(Frame::new(payload)).is_ok())
        {
            self.sent += 1;
            return true;
        }
        self.fallback += 1;
        false
    }
    // On a fast cable the first audio often beats the authenticated
    // Tailscale control offer. Hold only the opening on this private link,
    // never open a device or acknowledge a stream based on these packets.
    pub fn remember(&mut self, address: SocketAddr, packet: Packet) {
        if packet.retransmitted
            || packet.sample_position >= u64::from(packet.format.sample_rate) * OPENING_MS / 1000
        {
            return;
        }
        if self.opening.len() == OPENING_PACKETS {
            self.opening.pop_front();
        }
        self.opening.push_back((self.ingress_ns, address, packet));
    }
    pub fn expire(&mut self, now: u64) {
        while self
            .opening
            .front()
            .is_some_and(|(t, _, _)| now.saturating_sub(*t) > OPENING_MS * 1_000_000)
        {
            self.opening.pop_front();
        }
    }
    pub fn prime(
        &mut self,
        peer: SocketAddr,
        stream: u64,
        format: Format,
        mut accept: impl FnMut(u64, Packet),
    ) {
        self.expire(crate::media::mono_ns());
        if self.peer != Some(peer) && peer != route_control::nearby::endpoint() {
            return;
        }
        for _ in 0..self.opening.len() {
            let (at, address, packet) = self.opening.pop_front().unwrap();
            if address == peer && packet.stream_id == stream && packet.format == format {
                self.primed += 1;
                accept(at, packet);
            } else {
                self.opening.push_back((at, address, packet));
            }
        }
    }
    pub fn arrival_ns(&self) -> u64 {
        self.ingress_ns
    }
    pub fn receive(&mut self, buf: &mut [u8]) -> Option<(usize, SocketAddr)> {
        if let Some((n, delay)) = self.nearby.receive(buf) {
            self.ingress_ns = crate::media::mono_ns().saturating_sub(delay.as_nanos() as u64);
            self.nearby_in += 1;
            return Some((n, route_control::nearby::endpoint()));
        }
        let peer = self.peer?;
        let frame = self.link.as_ref()?.incoming.try_recv().ok()?;
        if frame.size > buf.len() {
            return None;
        }
        buf[..frame.size].copy_from_slice(&frame.data[2..2 + frame.size]);
        self.received += 1;
        self.ingress_ns = frame.arrived;
        Some((frame.size, peer))
    }
    pub fn stats(&self, peer: SocketAddr) -> serde_json::Value {
        if peer == route_control::nearby::endpoint() {
            return serde_json::json!({"ready":self.nearby.active(),"sent":self.nearby_out,"received":self.nearby_in,"tailnet":0,"primed":self.primed});
        }
        if self.peer != Some(peer) {
            return serde_json::Value::Null;
        }
        serde_json::json!({"ready":self.ready(peer),"sent":self.sent,"received":self.received,"tailnet":self.fallback,"primed":self.primed})
    }
}
fn now_ms(start: Instant) -> u64 {
    start.elapsed().as_millis() as u64 + 1
}

fn read_frames(
    mut reader: impl Read,
    tx: SyncSender<Frame>,
    start: Instant,
    alive: &AtomicU64,
    media: &thread::Thread,
) -> io::Result<()> {
    loop {
        let mut hdr = [0; 2];
        reader.read_exact(&mut hdr)?;
        match u16::from_be_bytes(hdr) {
            0 => alive.store(now_ms(start), Ordering::Release),
            u16::MAX => alive.store(0, Ordering::Release),
            n if n as usize <= MAX_DATAGRAM => {
                let size = n as usize;
                let mut frame = Frame {
                    size,
                    arrived: 0,
                    data: [0; MAX_DATAGRAM + 2],
                };
                reader.read_exact(&mut frame.data[2..2 + size])?;
                frame.arrived = crate::media::mono_ns();
                match tx.try_send(frame) {
                    Ok(()) => media.unpark(),
                    Err(mpsc::TrySendError::Disconnected(_)) => return Ok(()),
                    Err(mpsc::TrySendError::Full(_)) => (),
                }
            }
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
    }
}
fn connect(local: SocketAddr, peer: SocketAddr) -> io::Result<Pipes> {
    let exe = std::env::current_exe()?.with_file_name(if cfg!(windows) {
        "aaas-media.exe"
    } else {
        "aaas-media"
    });
    if !exe.is_file() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let (out, reader) = mpsc::sync_channel::<Frame>(DEPTH);
    let (writer, incoming) = mpsc::sync_channel(64);
    let start = Instant::now();
    let alive = Arc::new(AtomicU64::new(0));
    let status = alive.clone();
    let media = thread::current();
    thread::Builder::new()
        .name("cable-supervisor".into())
        .spawn(move || {
            // IPC runs off the device thread, but its scheduling matters just
            // as much as the media loop during simultaneous builds and transfers.
            let _priority = audio_harness::priority::Priority::enter();
            // An interrupted cable or a missing network at login need no app restart.
            loop {
                let mut cmd = Command::new(&exe);
                cmd.env("GOMAXPROCS", "1")
                    .arg("-media-local")
                    .arg(local.to_string())
                    .arg("-media-peer")
                    .arg(peer.to_string())
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null());
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    // CREATE_NO_WINDOW | ABOVE_NORMAL_PRIORITY_CLASS. Applies
                    // to this private audio process, not the system or voice.
                    cmd.creation_flags(0x08000000 | 0x00008000);
                }
                if let Ok(mut child) = cmd.spawn() {
                    let mut stdin = child.stdin.take().expect("piped input");
                    let stdout = child.stdout.take().expect("piped output");
                    let status2 = status.clone();
                    let inbound = writer.clone();
                    let wake = media.clone();
                    let rx = thread::Builder::new()
                        .name("cable-in".into())
                        .spawn(move || {
                            let _priority = audio_harness::priority::Priority::enter();
                            let _ = read_frames(stdout, inbound, start, &status2, &wake);
                            status2.store(0, Ordering::Release);
                        });
                    let mut done = false;
                    if let Ok(rx) = rx {
                        while !rx.is_finished() {
                            match reader.recv_timeout(Duration::from_millis(100)) {
                                Ok(frame) => {
                                    if stdin.write_all(&frame.data[..frame.size + 2]).is_err() {
                                        break;
                                    }
                                }
                                Err(mpsc::RecvTimeoutError::Timeout) => (),
                                Err(mpsc::RecvTimeoutError::Disconnected) => {
                                    done = true;
                                    break;
                                }
                            }
                        }
                        drop(stdin);
                        // Only our own stuck/failed pipe process. A normal EOF
                        // exits the child and reaps it without an orphan.
                        for _ in 0..20 {
                            if child.try_wait().ok().flatten().is_some() {
                                break;
                            }
                            thread::sleep(Duration::from_millis(10));
                        }
                        if child.try_wait().ok().flatten().is_none() {
                            let _ = child.kill();
                        }
                        let _ = child.wait();
                        let _ = rx.join();
                    } else {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    status.store(0, Ordering::Release);
                    if done {
                        return;
                    }
                }
                // Discard old datagrams, never replay a previous stream.
                loop {
                    match reader.recv_timeout(Duration::from_secs(5)) {
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        Err(mpsc::RecvTimeoutError::Timeout) => break,
                        Ok(_) => (),
                    }
                }
            }
        })?;
    Ok(Pipes {
        start,
        alive,
        out,
        incoming,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn early_audio_is_bounded_and_requires_the_exact_offer() {
        let peer = "100.64.0.7:47900".parse().unwrap();
        let mut cable = Cable {
            peer: Some(peer),
            ingress_ns: crate::media::mono_ns(),
            ..Default::default()
        };
        let format = Format::DEFAULT;
        let original = Packet {
            stream_id: 19,
            sequence: 0,
            sample_position: 0,
            format,
            capture_ns: 0,
            retransmitted: false,
            samples: vec![0.; 384],
        };
        for _ in 0..OPENING_PACKETS + 12 {
            cable.remember(peer, original.clone());
        }
        assert_eq!(cable.opening.len(), OPENING_PACKETS);
        cable.prime(peer, 20, format, |_, _| panic!());
        cable.prime(
            "100.64.0.8:47900".parse().unwrap(),
            19,
            format,
            |_, _| panic!(),
        );
        let mut seen = 0;
        cable.prime(peer, 19, format, |_, _| seen += 1);
        assert_eq!(seen, OPENING_PACKETS);
        cable.prime(peer, 19, format, |_, _| panic!());
        cable.remember(peer, original);
        cable.expire(cable.ingress_ns + OPENING_MS * 1_000_000 + 1);
        assert!(cable.opening.is_empty());
    }
    #[test]
    fn paired_only_bounded_and_falls_back() {
        let peer = "100.64.0.7:47900".parse().unwrap();
        let (out, reader) = mpsc::sync_channel(1);
        let (writer, incoming) = mpsc::sync_channel(1);
        let alive = Arc::new(AtomicU64::new(0));
        let start = Instant::now();
        let mut cable = Cable {
            peer: Some(peer),
            link: Some(Pipes {
                start,
                alive: alive.clone(),
                out,
                incoming,
            }),
            ..Default::default()
        };
        assert!(!cable.send(peer, b"no"));
        assert_eq!(
            read_frames(
                &[0, 0, 0, 2, 42, 43][..],
                writer.clone(),
                start,
                &alive,
                &thread::current()
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::UnexpectedEof
        );
        let mut buf = [0; 4];
        assert_eq!(cable.receive(&mut buf), Some((2, peer)));
        assert_eq!(&buf[..2], &[42, 43]);
        assert!(!cable.send("100.64.0.8:47900".parse().unwrap(), b"no"));
        assert!(cable.send(peer, b"yes"));
        assert!(!cable.send(peer, b"full"));
        assert_eq!(&reader.try_recv().unwrap().data[..5], b"\x00\x03yes");
        assert_eq!(
            read_frames(
                &[255, 255, 255, 254][..],
                writer,
                start,
                &alive,
                &thread::current()
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidData
        );
        assert!(!cable.send(peer, b"offline"));
    }
}
