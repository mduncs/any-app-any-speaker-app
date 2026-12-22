package main

import (
	"bytes"
	"crypto/rand"
	"encoding/binary"
	"errors"
	"net"
	"net/netip"
	"os"
	"slices"
	"strings"
	"time"

	"golang.org/x/net/ipv4"
)

// A fixed-size, one-hop probe: version, query/reply, opaque sender and
// recipient (zero bytes for open search), fresh challenge. No machine or
// account names, keys, services, addresses or ports are advertised.
const beaconSize = 5 + 32 + 32 + 16

var nearbyGroup = addr("239.255.173.17")

func beacon(kind byte, id, peer string, nonce []byte) []byte {
	var b [beaconSize]byte
	copy(b[:], "AAN1")
	b[4] = kind
	copy(b[5:37], id)
	copy(b[37:69], peer)
	copy(b[69:], nonce)
	return b[:]
}

// The smaller handle always measures and dials, the larger one responds
// and listens. A discovery hint does not authenticate the peer.
func (c nearbyConfig) matchBeacon(b []byte) string {
	if len(b) != beaconSize || string(b[:4]) != "AAN1" {
		return ""
	}
	id := string(b[5:37])
	if !nearbyHandle(id) || c.Peer != "" && id != c.Peer {
		return ""
	}
	target := string(b[37:69])
	if b[4] == '?' && id < c.ID && (target == c.ID || target == string(make([]byte, 32))) ||
		b[4] == '!' && id > c.ID && target == c.ID {
		return id
	}
	return ""
}

func nearbyIP(ip netip.Addr) bool {
	return ip.Is4() && (ip.IsPrivate() || ip.IsLinkLocalUnicast())
}

type nearbyAdapter struct {
	index  int
	subnet netip.Prefix // unmasked: Addr is the actual local interface address
}

func (a nearbyAdapter) broadcast() netip.Addr {
	b := a.subnet.Addr().As4()
	binary.BigEndian.PutUint32(b[:], binary.BigEndian.Uint32(b[:])|(^uint32(0)>>a.subnet.Bits()))
	return netip.AddrFrom4(b)
}

func (a nearbyAdapter) onLink(ip netip.Addr) bool {
	return nearbyIP(ip) && a.subnet.Contains(ip) && ip != a.subnet.Addr() &&
		(a.subnet.Bits() == 31 || ip != a.broadcast() && ip != a.subnet.Masked().Addr())
}

func (c nearbyConfig) adapters() []nearbyAdapter {
	var result []nearbyAdapter
	interfaces, _ := net.Interfaces()
	for _, iface := range interfaces {
		const need = net.FlagUp | net.FlagRunning | net.FlagBroadcast
		if iface.Flags&need != need || iface.Flags&(net.FlagLoopback|net.FlagPointToPoint) != 0 {
			continue
		}
		name := strings.ToLower(iface.Name)
		if strings.Contains(name, "tailscale") || strings.Contains(name, "wireguard") ||
			strings.Contains(name, "vpn") || strings.HasPrefix(name, "utun") || strings.HasPrefix(name, "tap") {
			continue
		}
		addresses, _ := iface.Addrs()
		for _, address := range addresses {
			p, err := netip.ParsePrefix(address.String())
			if err != nil || !nearbyIP(p.Addr()) || p.Bits() >= 32 || c.Local != "" && c.Local != p.Addr().String() {
				continue
			}
			a := nearbyAdapter{iface.Index, p}
			// Never broadcast outside a private/link-local subnet even if
			// the OS has supplied a surprising netmask.
			if nearbyIP(p.Masked().Addr()) && nearbyIP(a.broadcast()) {
				result = append(result, a)
			}
		}
	}
	return result
}

type nearbySocket struct {
	nearbyAdapter
	tx        *net.UDPConn
	listener  *net.TCPListener
	multicast bool
	challenge [16]byte
	sent      time.Time
}

func (a nearbyAdapter) open(rx *ipv4.PacketConn, port uint16, incoming chan<- *net.TCPConn, done <-chan struct{}) (*nearbySocket, error) {
	ip := a.subnet.Addr()
	tx, err := net.ListenUDP("udp4", net.UDPAddrFromAddrPort(at(ip, 0)))
	if err != nil {
		return nil, err
	}
	out := ipv4.NewPacketConn(tx)
	if err = out.SetTTL(1); err != nil {
		tx.Close()
		return nil, err
	}
	ln, err := net.ListenTCP("tcp4", net.TCPAddrFromAddrPort(at(ip, port+1)))
	if err != nil {
		tx.Close()
		return nil, err
	}
	go func() {
		for {
			raw, err := ln.AcceptTCP()
			if err != nil {
				return
			}
			select {
			case incoming <- raw:
			case <-done:
				raw.Close()
				return
			}
		}
	}()
	iface, err := net.InterfaceByIndex(a.index)
	multicast := err == nil && out.SetMulticastTTL(1) == nil && out.SetMulticastInterface(iface) == nil &&
		rx.JoinGroup(iface, net.UDPAddrFromAddrPort(at(nearbyGroup, port))) == nil
	return &nearbySocket{nearbyAdapter: a, tx: tx, listener: ln, multicast: multicast}, nil
}

func (u *nearbySocket) probe(c nearbyConfig) {
	rand.Read(u.challenge[:])
	query := beacon('?', c.ID, c.Peer, u.challenge[:])
	u.sent = time.Now()
	if u.multicast {
		_, _ = u.tx.WriteToUDPAddrPort(query, at(nearbyGroup, c.Port))
	}
	if u.subnet.Bits() < 31 {
		_, _ = u.tx.WriteToUDPAddrPort(query, at(u.broadcast(), c.Port))
	}
}

func nearbyEndpoints(conn *net.TCPConn) (netip.Addr, netip.Addr) {
	return conn.LocalAddr().(*net.TCPAddr).AddrPort().Addr().Unmap(), conn.RemoteAddr().(*net.TCPAddr).AddrPort().Addr().Unmap()
}

type nearbyPath struct{ local, remote netip.Addr }
type nearbyCandidate struct {
	peer string
	seen time.Time
	rtt  time.Duration
}

func (c nearbyConfig) discover() (*net.TCPConn, string, string) {
	adapters := c.adapters()
	if len(adapters) == 0 {
		return nil, "", "no-lan"
	}
	// One receive port for broadcast, multicast and unicast echoes; send
	// sockets bound to exact addresses prevent default-route/VPN beacons.
	udp, err := net.ListenUDP("udp4", &net.UDPAddr{Port: int(c.Port)})
	if err != nil {
		return nil, "", "discovery-bind"
	}
	defer udp.Close()
	rx := ipv4.NewPacketConn(udp)
	incoming := make(chan *net.TCPConn)
	done := make(chan struct{})
	defer close(done)
	var links []*nearbySocket
	for _, a := range adapters {
		if u, err := a.open(rx, c.Port, incoming, done); err == nil {
			links = append(links, u)
			defer u.tx.Close()
			defer u.listener.Close()
		}
	}
	if len(links) == 0 {
		return nil, "", "control-bind"
	}

	// Keep at most one hint per address pair. Neither packet floods nor
	// bogus incoming TCP connections create goroutines or grow queues.
	paths := make(map[nearbyPath]nearbyCandidate)
	var nextProbe, dialAt time.Time
	check := time.Now().Add(5 * time.Second)
	var buf [65536]byte
	for {
		now := time.Now()
		select {
		case conn := <-incoming:
			local, remote := nearbyEndpoints(conn)
			hint, ok := paths[nearbyPath{local, remote}]
			if ok && hint.peer < c.ID && now.Sub(hint.seen) < 3*time.Second {
				return conn, hint.peer, ""
			}
			conn.Close()
		default:
		}
		if !now.Before(check) {
			if !slices.Equal(adapters, c.adapters()) {
				return nil, "", "network-changed"
			}
			check = now.Add(5 * time.Second)
		}
		if !now.Before(nextProbe) {
			for path, candidate := range paths {
				if now.Sub(candidate.seen) >= 3*time.Second {
					delete(paths, path)
				}
			}
			for _, u := range links {
				u.probe(c)
			}
			nextProbe = now.Add(400 * time.Millisecond)
		}
		if !dialAt.IsZero() && !now.Before(dialAt) {
			for len(paths) > 0 {
				var route nearbyPath
				var best nearbyCandidate
				for p, hint := range paths {
					if best.peer == "" || hint.peer < best.peer || hint.peer == best.peer && hint.rtt < best.rtt {
						route, best = p, hint
					}
				}
				if best.peer < c.ID { // wait for the chosen smaller peer
					break
				}
				d := net.Dialer{LocalAddr: net.TCPAddrFromAddrPort(at(route.local, 0)), Timeout: time.Second}
				conn, err := d.Dial("tcp4", at(route.remote, c.Port+1).String())
				if err == nil {
					return conn.(*net.TCPConn), best.peer, ""
				}
				delete(paths, route) // try another measured path
			}
			dialAt = time.Time{}
		}
		udp.SetReadDeadline(time.Now().Add(40 * time.Millisecond))
		n, src, err := udp.ReadFromUDPAddrPort(buf[:])
		if err != nil {
			if errors.Is(err, os.ErrDeadlineExceeded) {
				continue
			}
			return nil, "", "discovery-read"
		}
		peer := c.matchBeacon(buf[:n])
		if peer == "" {
			continue
		}
		for _, u := range links {
			path := nearbyPath{u.subnet.Addr(), src.Addr().Unmap()}
			if !u.onLink(path.remote) {
				continue
			}
			previous, ok := paths[path]
			if !ok && len(paths) >= 64 {
				continue
			}
			hint := nearbyCandidate{peer: peer, seen: time.Now()}
			if peer < c.ID {
				reply := beacon('!', c.ID, peer, buf[69:n])
				_, _ = u.tx.WriteToUDPAddrPort(reply, at(path.remote, c.Port))
			} else {
				if !bytes.Equal(buf[69:n], u.challenge[:]) {
					continue
				}
				hint.rtt = hint.seen.Sub(u.sent)
				if ok && previous.peer == peer {
					hint.rtt = min(hint.rtt, previous.rtt)
				}
				if dialAt.IsZero() {
					dialAt = hint.seen.Add(600 * time.Millisecond) // sample each shared interface twice
				}
			}
			paths[path] = hint
		}
	}
}
