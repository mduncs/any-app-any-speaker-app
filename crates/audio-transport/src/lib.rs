//! L24 datagrams and tailnet UDP. No encryption: WireGuard owns that layer.
use audio_types::Format;
use std::{
    collections::VecDeque,
    io,
    net::{IpAddr, SocketAddr, UdpSocket},
    time::{SystemTime, UNIX_EPOCH},
};

pub const MAX_DATAGRAM: usize = 1200;
pub const HEADER_BYTES: usize = 48;
const MAGIC: &[u8; 4] = b"AAS1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    L24,
    Flac,
    Opus,
}

pub fn frames_per_packet(format: Format) -> Result<usize, String> {
    if format.sample_rate == 0 || format.channels == 0 {
        return Err("empty audio format".into());
    }
    let limit = (MAX_DATAGRAM - HEADER_BYTES) / (3 * format.channels as usize);
    if limit == 0 {
        return Err("one frame exceeds the media MTU".into());
    }
    Ok(limit.min((format.sample_rate as usize / 250).max(1)))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    pub stream_id: u64,
    pub sequence: u64,
    pub sample_position: u64,
    pub format: Format,
    /// Sender wall-clock capture time of the first frame; unchanged on resend.
    pub capture_ns: u64,
    pub retransmitted: bool,
    pub samples: Vec<f32>,
}
impl Packet {
    pub fn frames(&self) -> usize {
        self.samples.len() / self.format.channels.max(1) as usize
    }
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.encode_counted().map(|(bytes, _)| bytes)
    }
    /// Quantise finite app samples to L24, saturating peaks; preserve on-grid samples exactly.
    pub fn encode_counted(&self) -> Result<(Vec<u8>, Quantization), String> {
        let limit = frames_per_packet(self.format)?;
        if self.frames() == 0
            || self.frames() > limit
            || !self
                .samples
                .len()
                .is_multiple_of(self.format.channels as usize)
        {
            return Err("packet must contain whole frames within the MTU".into());
        }
        let mut out = Vec::with_capacity(HEADER_BYTES + self.samples.len() * 3);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&[0, 0, self.retransmitted as u8, 0]); // kind, codec=L24, flags, reserved
        out.extend_from_slice(&self.stream_id.to_be_bytes());
        out.extend_from_slice(&self.sequence.to_be_bytes());
        out.extend_from_slice(&self.sample_position.to_be_bytes());
        out.extend_from_slice(&self.format.sample_rate.to_be_bytes());
        out.extend_from_slice(&self.format.channels.to_be_bytes());
        out.extend_from_slice(&(self.frames() as u16).to_be_bytes());
        out.extend_from_slice(&self.capture_ns.to_be_bytes());
        let mut counts = Quantization::default();
        for &sample in &self.samples {
            if !sample.is_finite() {
                return Err("non-finite audio sample".into());
            }
            let scaled = sample as f64 * 8_388_608.0;
            let value = scaled.round().clamp(-8_388_608.0, 8_388_607.0);
            if !(-8_388_608.0..=8_388_607.0).contains(&scaled) {
                counts.clipped_samples += 1;
            } else if value != scaled {
                counts.quantized_samples += 1;
            }
            out.extend_from_slice(&(value as i32).to_be_bytes()[1..]);
        }
        Ok((out, counts))
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Quantization {
    pub quantized_samples: u64,
    pub clipped_samples: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Control {
    Hello,
    SenderTiming {
        wakeup_ns: [u64; 4],
    },
    NackTimed {
        stream_id: u64,
        packets: Vec<(u64, u64)>,
    },
    Nack {
        stream_id: u64,
        sequences: Vec<u64>,
    },
    ClockRequest {
        t1: u64,
    },
    ClockReply {
        t1: u64,
        t2: u64,
        t3: u64,
    },
    End {
        stream_id: u64,
        total_frames: u64,
    },
}
#[derive(Clone, Debug, PartialEq)]
pub enum Datagram {
    Audio(Packet),
    Control(Control),
}

impl Control {
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let mut out = MAGIC.to_vec();
        let kind = match self {
            Self::Hello => 1,
            Self::SenderTiming { .. } => 6,
            Self::NackTimed { .. } => 7,
            Self::Nack { .. } => 2,
            Self::ClockRequest { .. } => 3,
            Self::ClockReply { .. } => 4,
            Self::End { .. } => 5,
        };
        out.extend_from_slice(&[kind, 0, 0, 0]);
        let values = match self {
            Self::Hello => vec![],
            Self::SenderTiming { wakeup_ns } => wakeup_ns.to_vec(),
            Self::NackTimed { stream_id, packets } => {
                if packets.len() > 64 {
                    return Err("timed NACK exceeds MTU".into());
                }
                let mut v = vec![*stream_id];
                for &(seq, deadline) in packets {
                    v.extend([seq, deadline]);
                }
                v
            }
            Self::Nack {
                stream_id,
                sequences,
            } => {
                if sequences.len() > 128 {
                    return Err("NACK batch exceeds 128 sequences".into());
                }
                let mut v = vec![*stream_id];
                v.extend(sequences);
                v
            }
            Self::ClockRequest { t1 } => vec![*t1],
            Self::ClockReply { t1, t2, t3 } => vec![*t1, *t2, *t3],
            Self::End {
                stream_id,
                total_frames,
            } => vec![*stream_id, *total_frames],
        };
        for v in values {
            out.extend_from_slice(&v.to_be_bytes());
        }
        Ok(out)
    }
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_be_bytes(b[at..at + 8].try_into().unwrap())
}
pub fn decode(b: &[u8]) -> Result<Datagram, String> {
    if b.len() < 8 || b.len() > MAX_DATAGRAM || &b[..4] != MAGIC {
        return Err("invalid media envelope".into());
    }
    if b[5] != 0 || b[7] != 0 || b[6] > 1 {
        return Err("unsupported codec, version or flags".into());
    }
    if b[4] == 0 {
        if b.len() < HEADER_BYTES {
            return Err("truncated L24 header".into());
        }
        let format = Format {
            sample_rate: u32::from_be_bytes(b[32..36].try_into().unwrap()),
            channels: u16::from_be_bytes(b[36..38].try_into().unwrap()),
        };
        let frames = u16::from_be_bytes(b[38..40].try_into().unwrap()) as usize;
        if frames == 0
            || frames > frames_per_packet(format)?
            || b.len() != HEADER_BYTES + frames * format.channels as usize * 3
        {
            return Err("invalid L24 length".into());
        }
        let samples = b[HEADER_BYTES..]
            .chunks_exact(3)
            .map(|s| {
                let x =
                    i32::from_be_bytes([if s[0] & 128 != 0 { 255 } else { 0 }, s[0], s[1], s[2]]);
                x as f32 / 8_388_608.0
            })
            .collect();
        return Ok(Datagram::Audio(Packet {
            stream_id: u64_at(b, 8),
            sequence: u64_at(b, 16),
            sample_position: u64_at(b, 24),
            format,
            capture_ns: u64_at(b, 40),
            retransmitted: b[6] != 0,
            samples,
        }));
    }
    if b[6] != 0 || !(b.len() - 8).is_multiple_of(8) {
        return Err("invalid control length or flags".into());
    }
    let c = match (b[4], b.len()) {
        (1, 8) => Control::Hello,
        (7, n) if (16..=1040).contains(&n) && (n - 16).is_multiple_of(16) => Control::NackTimed {
            stream_id: u64_at(b, 8),
            packets: (16..n)
                .step_by(16)
                .map(|at| (u64_at(b, at), u64_at(b, at + 8)))
                .collect(),
        },
        (6, 40) => Control::SenderTiming {
            wakeup_ns: std::array::from_fn(|i| u64_at(b, 8 + i * 8)),
        },
        (2, n) if (16..=1040).contains(&n) => Control::Nack {
            stream_id: u64_at(b, 8),
            sequences: (16..n).step_by(8).map(|i| u64_at(b, i)).collect(),
        },
        (3, 16) => Control::ClockRequest { t1: u64_at(b, 8) },
        (4, 32) => Control::ClockReply {
            t1: u64_at(b, 8),
            t2: u64_at(b, 16),
            t3: u64_at(b, 24),
        },
        (5, 24) => Control::End {
            stream_id: u64_at(b, 8),
            total_frames: u64_at(b, 16),
        },
        _ => return Err("unknown control message".into()),
    };
    Ok(Datagram::Control(c))
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ClockEstimate {
    /// Remote clock minus local clock (NTP convention).
    pub offset_ns: i64,
    pub round_trip_ns: u64,
    pub samples: u64,
    recent: [Option<(i64, u64)>; 32],
}
impl ClockEstimate {
    /// Use the minimum-delay of the last 32 exchanges to reduce queueing
    /// asymmetry without retaining a stale offset throughout a long soak.
    pub fn observe(&mut self, t1: u64, t2: u64, t3: u64, t4: u64) -> bool {
        if t4 < t1 || t3 < t2 {
            return false;
        }
        let rtt = (t4 - t1) as i128 - (t3 - t2) as i128;
        if rtt < 0 {
            return false;
        }
        let offset = ((t2 as i128 - t1 as i128) + (t3 as i128 - t4 as i128)) / 2;
        let Ok(offset) = i64::try_from(offset) else {
            return false;
        };
        self.recent[(self.samples % 32) as usize] = Some((offset, rtt as u64));
        self.samples += 1;
        if let Some(&(offset, rtt)) = self.recent.iter().flatten().min_by_key(|(_, rtt)| *rtt) {
            self.offset_ns = offset;
            self.round_trip_ns = rtt;
        }
        true
    }
    /// p50, p95, p99 and max over the most recent 32 exchanges.
    pub fn rtt_percentiles_ms(&self) -> Option<[f64; 4]> {
        let mut values: Vec<_> = self.recent.iter().flatten().map(|p| p.1).collect();
        if values.is_empty() {
            return None;
        }
        values.sort_unstable();
        Some([0.5, 0.95, 0.99, 1.0].map(|p| {
            values[((values.len() as f64 * p).ceil() as usize).saturating_sub(1)] as f64 / 1e6
        }))
    }
    pub fn signed_age_ns(&self, remote_capture: u64, local_now: u64) -> Option<i128> {
        (self.samples > 0)
            .then_some(local_now as i128 + self.offset_ns as i128 - remote_capture as i128)
    }
    pub fn age_ns(&self, remote_capture: u64, local_now: u64) -> Option<u64> {
        if self.samples == 0 {
            return None;
        }
        Some(
            (local_now as i128 + self.offset_ns as i128 - remote_capture as i128)
                .max(0)
                .min(u64::MAX as i128) as u64,
        )
    }
}
pub fn wall_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .min(u64::MAX as u128) as u64
}

/// Bounded retransmission history; callers pace both originals and resends.
pub struct ResendCache {
    capacity: usize,
    packets: VecDeque<Packet>,
}
impl ResendCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            packets: VecDeque::new(),
        }
    }
    pub fn insert(&mut self, p: Packet) {
        self.packets.push_back(p);
        while self.packets.len() > self.capacity {
            self.packets.pop_front();
        }
    }
    pub fn get(&self, stream: u64, seq: u64) -> Option<Packet> {
        let mut p = self
            .packets
            .iter()
            .rev()
            .find(|p| p.stream_id == stream && p.sequence == seq)?
            .clone();
        p.retransmitted = true;
        Some(p)
    }
}
pub fn is_tailnet(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let b = a.octets();
            b[0] == 100 && (64..=127).contains(&b[1])
        }
        IpAddr::V6(a) => a.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}
pub struct UdpPeer {
    socket: UdpSocket,
    peer: SocketAddr,
    oversized: std::sync::atomic::AtomicU64,
}
impl UdpPeer {
    /// Loopback is permitted only by an explicit test switch. Wildcards and raw LAN are refused.
    pub fn bind(local: SocketAddr, peer: SocketAddr, allow_loopback: bool) -> io::Result<Self> {
        let allowed =
            |a: SocketAddr| is_tailnet(a.ip()) || (allow_loopback && a.ip().is_loopback());
        if !allowed(local) || !allowed(peer) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "media requires explicit tailnet addresses (or explicit loopback test mode)",
            ));
        }
        let socket = UdpSocket::bind(local)?;
        socket.set_nonblocking(true)?;
        let s = Self {
            socket,
            peer,
            oversized: std::sync::atomic::AtomicU64::new(0),
        };
        s.send_control(&Control::Hello)?; // Both roles send first, before receiving anything.
        Ok(s)
    }
    pub fn oversized_datagrams(&self) -> u64 {
        self.oversized.load(std::sync::atomic::Ordering::Relaxed)
    }
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
    pub fn send(&self, b: &[u8]) -> io::Result<usize> {
        if b.len() > MAX_DATAGRAM {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "MTU exceeded"));
        }
        self.socket.send_to(b, self.peer)
    }
    pub fn send_control(&self, c: &Control) -> io::Result<usize> {
        self.send(
            &c.encode()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?,
        )
    }
    pub fn receive(&self, b: &mut [u8]) -> io::Result<Option<usize>> {
        match self.socket.recv_from(b) {
            Ok((n, from)) if from == self.peer && n <= MAX_DATAGRAM => Ok(Some(n)),
            Ok((n, _)) if n > MAX_DATAGRAM => {
                self.oversized
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(None)
            }
            Ok(_) => Ok(None),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            // Windows reports an ICMP Port Unreachable from an early Hello as
            // WSAECONNRESET on the next recv. The peer may simply be starting.
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => Ok(None),
            // WSAEMSGSIZE: consumed and discarded; malformed input cannot stop audio.
            Err(e) if e.raw_os_error() == Some(10040) => {
                self.oversized
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn l24_roundtrip_mtu_and_rejection() {
        for channels in [1, 2, 8, 64] {
            let f = Format {
                sample_rate: 48000,
                channels,
            };
            let n = frames_per_packet(f).unwrap();
            let values = [-8388608, -1, 0, 1, 8388607];
            let p = Packet {
                stream_id: 7,
                sequence: u64::MAX,
                sample_position: 123,
                format: f,
                capture_ns: 42,
                retransmitted: false,
                samples: (0..n * channels as usize)
                    .map(|i| values[i % 5] as f32 / 8388608.0)
                    .collect(),
            };
            let b = p.encode().unwrap();
            assert!(b.len() <= 1200);
            assert_eq!(decode(&b).unwrap(), Datagram::Audio(p));
            for len in 0..b.len() {
                assert!(decode(&b[..len]).is_err());
            }
        }
        assert_eq!(frames_per_packet(Format::DEFAULT).unwrap(), 192);
    }
    #[test]
    fn ntp_offset_and_control() {
        let mut c = ClockEstimate::default();
        assert!(c.observe(100, 115, 117, 122));
        assert_eq!(c.offset_ns, 5);
        assert_eq!(c.round_trip_ns, 20);
        assert!(!c.observe(100, 120, 119, 130));
        let n = Control::Nack {
            stream_id: 2,
            sequences: vec![0, u64::MAX],
        };
        assert_eq!(decode(&n.encode().unwrap()).unwrap(), Datagram::Control(n));
        assert!(!is_tailnet("192.168.1.1".parse().unwrap()));
        assert!(UdpPeer::bind(
            "0.0.0.0:0".parse().unwrap(),
            "127.0.0.1:1".parse().unwrap(),
            true
        )
        .is_err());
    }
}

#[cfg(test)]
mod robustness_tests {
    use super::*;
    #[test]
    fn off_grid_peaks_quantise_and_clip_with_counts() {
        let p = Packet {
            stream_id: 1,
            sequence: 0,
            sample_position: 0,
            format: Format::DEFAULT,
            capture_ns: 0,
            retransmitted: false,
            samples: vec![0.1234567, 1.0, -1.1, 0.0],
        };
        let (bytes, counts) = p.encode_counted().unwrap();
        assert_eq!(counts.clipped_samples, 2);
        assert_eq!(counts.quantized_samples, 1);
        let Datagram::Audio(decoded) = decode(&bytes).unwrap() else {
            panic!()
        };
        assert_eq!(decoded.samples[1], 8388607.0 / 8388608.0);
        assert_eq!(decoded.samples[2], -1.0);
    }
    #[test]
    fn negative_estimated_age_is_retained_and_timed_nack_roundtrips() {
        let mut c = ClockEstimate::default();
        assert!(c.observe(100, 100, 100, 102));
        assert_eq!(c.signed_age_ns(105, 102), Some(-4));
        assert_eq!(c.age_ns(105, 102), Some(0));
        let control = Control::NackTimed {
            stream_id: 2,
            packets: vec![(7, 123456789)],
        };
        assert_eq!(
            decode(&control.encode().unwrap()).unwrap(),
            Datagram::Control(control)
        );
    }
    #[test]
    fn asymmetric_clock_exchange_can_make_a_valid_packet_age_negative() {
        let mut c = ClockEstimate::default();
        // True remote offset +5 ms, outward path 5 ms, return path 15 ms.
        // NTP's symmetric-path estimate is 0 ms, underestimating by 5 ms.
        assert!(c.observe(100_000_000, 110_000_000, 110_000_000, 120_000_000));
        assert_eq!(c.offset_ns, 0);
        assert_eq!(c.round_trip_ns, 20_000_000);
        // A later packet captured at local 200 ms arrives after a real 2 ms.
        assert_eq!(c.signed_age_ns(205_000_000, 202_000_000), Some(-3_000_000));
    }
    #[test]
    fn oversized_datagram_does_not_abort_receiver() {
        use std::time::{Duration, Instant};
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer = UdpPeer::bind(
            "127.0.0.1:0".parse().unwrap(),
            sender.local_addr().unwrap(),
            true,
        )
        .unwrap();
        sender
            .send_to(&[0u8; 4096], peer.local_addr().unwrap())
            .unwrap();
        let mut b = [0; MAX_DATAGRAM + 1];
        let started = Instant::now();
        while peer.oversized_datagrams() == 0 && started.elapsed() < Duration::from_secs(1) {
            assert!(peer.receive(&mut b).unwrap().is_none());
            std::thread::yield_now();
        }
        assert_eq!(peer.oversized_datagrams(), 1);
    }
}
