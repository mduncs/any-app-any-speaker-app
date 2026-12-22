package main

// A media-only in-memory WireGuard device. Instead of a general network
// stack and packet dispatcher for each 4 ms frame, deliver the only two
// permitted UDP flows directly. Inner datagrams stay compatible with the
// original stack. WireGuard still handles all authentication and encryption.
// No OS interface, routes, additional network listeners, or payload logging.
import (
	"errors"
	"io"
	"net"
	"net/netip"
	"os"
	"sync"
	"time"

	"golang.zx2c4.com/wireguard/tun"
	"gvisor.dev/gvisor/pkg/tcpip"
	"gvisor.dev/gvisor/pkg/tcpip/checksum"
	"gvisor.dev/gvisor/pkg/tcpip/header"
)

const prefix = header.IPv4MinimumSize + header.UDPMinimumSize

type datagramIO interface {
	io.ReadWriteCloser
	SetReadDeadline(time.Time) error
}

func (l *tunnel) datagrams(port uint16) (datagramIO, error) {
	if d := l.mediaDevice; d != nil {
		if s := d.socket(port); s != nil {
			return s, nil
		}
		return nil, errors.New("not a paired media port")
	}
	if appOnly {
		return nil, errors.New("missing audio device")
	}
	return l.stack.DialUDPAddrPort(at(l.here.inner, port), at(l.there.inner, port))
}

type message struct {
	port    uint16
	size    uint16
	payload [maxFrame]byte
}

type pairDevice struct {
	local, peer  tcpip.Address
	media, pulse pairSocket
	out          chan message
	events       chan tun.Event
	done         chan struct{}
	once         sync.Once
}

type pairSocket struct {
	device *pairDevice
	port   uint16
	in     chan message
	timer  *time.Timer // one reader; SetReadDeadline and Read on that goroutine
}

func newPairDevice(local, peer netip.Addr, port uint16) *pairDevice {
	d := &pairDevice{
		local: tcpip.AddrFrom4(local.As4()), peer: tcpip.AddrFrom4(peer.As4()),
		out: make(chan message, 16), events: make(chan tun.Event), done: make(chan struct{}),
	}
	d.media = pairSocket{device: d, port: port, in: make(chan message, 16)}
	d.pulse = pairSocket{device: d, port: heartbeatPort, in: make(chan message, 4)}
	return d
}

func (d *pairDevice) socket(port uint16) *pairSocket {
	switch port {
	case heartbeatPort:
		return &d.pulse
	case d.media.port:
		return &d.media
	}
	return nil
}

func (*pairDevice) File() *os.File             { return nil }
func (*pairDevice) Name() (string, error)      { return "aaas-media", nil }
func (*pairDevice) MTU() (int, error)          { return 1420, nil }
func (*pairDevice) BatchSize() int             { return 1 }
func (d *pairDevice) Events() <-chan tun.Event { return d.events }
func (d *pairDevice) Close() error {
	d.once.Do(func() { close(d.done); close(d.events) })
	return nil
}

// Read is the interface towards WireGuard. The supplied prefix space is
// reserved by the library; do not touch it.
func (d *pairDevice) Read(bufs [][]byte, sizes []int, offset int) (int, error) {
	select {
	case <-d.done:
		return 0, net.ErrClosed
	case m := <-d.out:
		n := prefix + int(m.size)
		if len(bufs) == 0 || len(sizes) == 0 || offset < 0 || len(bufs[0])-offset < n {
			return 0, io.ErrShortBuffer
		}
		b := bufs[0][offset : offset+n]
		ip := header.IPv4(b)
		ip.Encode(&header.IPv4Fields{TotalLength: uint16(n), TTL: 64, Protocol: uint8(header.UDPProtocolNumber), SrcAddr: d.local, DstAddr: d.peer})
		ip.SetChecksum(^ip.CalculateChecksum())
		u := header.UDP(b[header.IPv4MinimumSize:])
		u.Encode(&header.UDPFields{SrcPort: m.port, DstPort: m.port, Length: uint16(len(u))})
		copy(b[prefix:], m.payload[:m.size])
		part := header.PseudoHeaderChecksum(header.UDPProtocolNumber, d.local, d.peer, u.Length())
		sum := ^u.CalculateChecksum(checksum.Checksum(b[prefix:], part))
		if sum == 0 {
			sum = 0xffff
		}
		u.SetChecksum(sum)
		sizes[0] = n
		return 1, nil
	}
}

func (d *pairDevice) Write(bufs [][]byte, offset int) (int, error) {
	for _, b := range bufs {
		if offset >= 0 && len(b) > offset {
			d.deliver(b[offset:])
		}
	}
	return len(bufs), nil
}

func (d *pairDevice) deliver(b []byte) {
	if len(b) <= prefix || len(b) > prefix+maxFrame {
		return
	}
	ip := header.IPv4(b)
	if !ip.IsValid(len(b)) || ip.HeaderLength() != header.IPv4MinimumSize ||
		int(ip.TotalLength()) != len(b) || ip.Protocol() != uint8(header.UDPProtocolNumber) ||
		ip.FragmentOffset() != 0 || ip.More() || !ip.IsChecksumValid() ||
		ip.SourceAddress() != d.peer || ip.DestinationAddress() != d.local {
		return
	}
	u := header.UDP(b[header.IPv4MinimumSize:])
	s := d.socket(u.DestinationPort())
	if s == nil || u.SourcePort() != s.port || int(u.Length()) != len(u) {
		return
	}
	// IPv4 permits an omitted UDP checksum. Always verify a supplied one.
	if u.Checksum() != 0 && !u.IsChecksumValid(d.peer, d.local, checksum.Checksum(b[prefix:], 0)) {
		return
	}
	var m message
	m.size = uint16(copy(m.payload[:], b[prefix:]))
	select {
	case s.in <- m:
	default: // bounded; a slow renderer must not block the peer or heartbeats
	}
}

func (s *pairSocket) SetReadDeadline(t time.Time) error {
	if s.timer == nil {
		s.timer = time.NewTimer(time.Until(t))
	} else {
		s.timer.Reset(time.Until(t))
	}
	return nil
}
func (s *pairSocket) Close() error {
	if s.timer != nil {
		s.timer.Stop()
	}
	return nil
}
func (s *pairSocket) Read(p []byte) (int, error) {
	var deadline <-chan time.Time
	if s.timer != nil {
		deadline = s.timer.C
	}
	select {
	case <-s.device.done:
		return 0, net.ErrClosed
	case <-deadline:
		return 0, os.ErrDeadlineExceeded
	case m := <-s.in:
		return copy(p, m.payload[:m.size]), nil
	}
}
func (s *pairSocket) Write(p []byte) (int, error) {
	if len(p) == 0 || len(p) > maxFrame {
		return 0, io.ErrShortBuffer
	}
	var m message
	m.port = s.port
	m.size = uint16(copy(m.payload[:], p))
	// Never block the heartbeat loop. Backpressure on audio belongs on the
	// pipe writer, outside the audio worker: its bounded queue has fallback.
	if s.port == heartbeatPort {
		select {
		case <-s.device.done:
			return 0, net.ErrClosed
		case s.device.out <- m:
			return len(p), nil
		default:
			return 0, errors.New("paired media queue full")
		}
	}
	select {
	case <-s.device.done:
		return 0, net.ErrClosed
	case s.device.out <- m:
		return len(p), nil
	}
}
