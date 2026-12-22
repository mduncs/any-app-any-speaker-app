// The OS sees one UDP socket for this one physical peer. WireGuard runs
// entirely in userspace: no virtual NIC, default route, DNS or admin rights.
package main

import (
	"errors"
	"fmt"
	"net"
	"net/netip"
	"sync/atomic"
	"time"

	"golang.zx2c4.com/wireguard/conn"
	"golang.zx2c4.com/wireguard/device"
	"golang.zx2c4.com/wireguard/tun"
	"golang.zx2c4.com/wireguard/tun/netstack"
	"golang.zx2c4.com/wireguard/wgctrl/wgtypes"
)

type machine struct {
	ts, cable, inner netip.Addr
}

var (
	addr = netip.MustParseAddr
	loop = addr("127.0.0.1")
)

var (
	controlPort       uint16 = 47863
	outerPort         uint16 = 47864
	heartbeatInterval        = 500 * time.Millisecond
)

const (
	benchmarkPort = 47865
	heartbeatPort = 47869
)

func at(a netip.Addr, port uint16) netip.AddrPort { return netip.AddrPortFrom(a, port) }

// WireGuard's standard Bind listens on all interfaces. Instead bind to the
// exact cable address and connect the socket to its sole permitted peer.
type cableBind struct {
	local, remote netip.AddrPort
	socket        atomic.Pointer[net.UDPConn]
	trace         tracePipe
}

func (b *cableBind) Open(port uint16) ([]conn.ReceiveFunc, uint16, error) {
	if port != 0 && port != b.local.Port() {
		return nil, 0, errors.New("unexpected WireGuard port")
	}
	s, err := net.DialUDP("udp4", net.UDPAddrFromAddrPort(b.local), net.UDPAddrFromAddrPort(b.remote))
	if err != nil {
		return nil, 0, err
	}
	// Absorb short OS scheduling stalls, not seconds of queued packets.
	_ = s.SetReadBuffer(4 << 20)
	_ = s.SetWriteBuffer(512 << 10)
	if !b.socket.CompareAndSwap(nil, s) {
		s.Close()
		return nil, 0, conn.ErrBindAlreadyOpen
	}
	recv := func(packets [][]byte, sizes []int, eps []conn.Endpoint) (int, error) {
		var backoff time.Duration
		for {
			n, e := s.Read(packets[0])
			if e != nil {
				// A peer can be offline during startup. Some OSes report a
				// previous ICMP port unreachable on the next connected read.
				if errors.Is(e, net.ErrClosed) {
					return 0, net.ErrClosed
				}
				b.trace.outer('e', 0)
				// A single asynchronous ICMP report shouldn't hold back a
				// burst of good packets for 25 ms. Limit repeated errors.
				if backoff > 0 {
					time.Sleep(backoff)
				}
				backoff = min(25*time.Millisecond, 2*backoff+time.Millisecond)
				continue
			}
			b.trace.outer('y', n)
			sizes[0] = n
			eps[0] = &conn.StdNetEndpoint{AddrPort: b.remote}
			return 1, nil
		}
	}
	return []conn.ReceiveFunc{recv}, b.local.Port(), nil
}
func (b *cableBind) Close() error {
	if s := b.socket.Swap(nil); s != nil {
		return s.Close()
	}
	return nil
}
func (*cableBind) SetMark(uint32) error { return nil }
func (*cableBind) BatchSize() int       { return 1 }
func (b *cableBind) ParseEndpoint(s string) (conn.Endpoint, error) {
	if s != b.remote.String() {
		return nil, errors.New("not the cable peer")
	}
	return &conn.StdNetEndpoint{AddrPort: b.remote}, nil
}
func (b *cableBind) Send(bufs [][]byte, ep conn.Endpoint) error {
	if ep.DstIP() != b.remote.Addr() {
		return errors.New("not cable endpoint")
	}
	s := b.socket.Load()
	if s == nil {
		return net.ErrClosed
	}
	for _, payload := range bufs {
		if _, err := s.Write(payload); err != nil {
			return err
		}
		b.trace.outer('x', len(payload))
	}
	return nil
}

type tunnel struct {
	bulk        bulkAuth
	here, there machine
	dev         *device.Device
	stack       *netstack.Net
	mediaDevice *pairDevice
	trace       tracePipe
	pub, paired wgtypes.Key // public values only
	ready       atomic.Bool
	pairs       atomic.Uint64
}

func newTunnel(here, there machine) (*tunnel, error) {
	// Generate in-process, do not serialize to disk or send a private key to
	// any helper. Suppress WireGuard logs, including invalid IPC payloads.
	priv, err := wgtypes.GeneratePrivateKey()
	if err != nil {
		return nil, errors.New("key generation failed")
	}
	var nic tun.Device
	var stack *netstack.Net
	var fast *pairDevice
	if mediaPort != 0 {
		fast = newPairDevice(here.inner, there.inner, mediaPort)
		nic = fast
	} else if appOnly {
		return nil, errors.New("missing audio port")
	} else {
		nic, stack, err = netstack.CreateNetTUN([]netip.Addr{here.inner}, nil, 1420)
		if err != nil {
			return nil, err
		}
	}
	b := &cableBind{local: at(here.cable, outerPort), remote: at(there.cable, outerPort), trace: traceMedia()}
	dev := device.NewDevice(nic, b, device.NewLogger(device.LogLevelSilent, ""))
	if dev.IpcSet(fmt.Sprintf("private_key=%x\n", priv[:])) != nil {
		dev.Close()
		return nil, errors.New("WireGuard init failed")
	}
	if err = dev.Up(); err != nil {
		dev.Close()
		return nil, fmt.Errorf("wireguard socket: %w", err)
	}
	return &tunnel{here: here, there: there, dev: dev, stack: stack, mediaDevice: fast, trace: b.trace, pub: priv.PublicKey()}, nil
}

// Pair only from the direct, address-checked Tailscale control channel.
// Each authenticated peer gets exactly one inner IPv4 address, never a route
// to the OS network or an arbitrary forwarding destination.
func (l *tunnel) pair(k wgtypes.Key) error {
	if k == (wgtypes.Key{}) || k == l.pub {
		return errors.New("invalid peer")
	}
	if k == l.paired {
		return nil
	}
	l.ready.Store(false)
	cfg := fmt.Sprintf("replace_peers=true\npublic_key=%x\nendpoint=%s\nallowed_ip=%s/32\n", k[:], at(l.there.cable, outerPort), l.there.inner)
	if l.dev.IpcSet(cfg) != nil {
		return errors.New("pair failed")
	}
	l.paired = k
	l.pairs.Add(1)
	return nil
}
