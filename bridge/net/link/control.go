package main

import (
	"bytes"
	"encoding/binary"
	"errors"
	"io"
	"log"
	"net"
	"net/netip"
	"time"

	"golang.zx2c4.com/wireguard/wgctrl/wgtypes"
)

const wireVersion = "AAAS-LINK-3\n"

var mediaPort uint16

func (l *tunnel) exchange(c net.Conn, server bool) error {
	defer c.Close()
	if c.RemoteAddr().(*net.TCPAddr).AddrPort().Addr().Unmap() != l.there.ts || c.LocalAddr().(*net.TCPAddr).AddrPort().Addr().Unmap() != l.here.ts {
		return errors.New("not the paired tailnet address")
	}
	c.SetDeadline(time.Now().Add(3 * time.Second))
	send := func() error {
		frame := append([]byte(wireVersion), l.pub[:]...)
		frame = binary.BigEndian.AppendUint16(frame, mediaPort)
		der := l.bulk.cert.Certificate[0]
		frame = binary.BigEndian.AppendUint16(frame, uint16(len(der)))
		_, err := c.Write(append(frame, der...))
		return err
	}
	if !server {
		if err := send(); err != nil {
			return err
		}
	}
	var remote wgtypes.Key
	var header [len(wireVersion)]byte
	if _, err := io.ReadFull(c, header[:]); err != nil || string(header[:]) != wireVersion {
		return errors.New("bad header")
	}
	if _, err := io.ReadFull(c, remote[:]); err != nil {
		return err
	}
	var requested uint16
	if binary.Read(c, binary.BigEndian, &requested) != nil || requested != mediaPort {
		return errors.New("different media session")
	}
	var size uint16
	if binary.Read(c, binary.BigEndian, &size) != nil || size == 0 || size > 2048 {
		return errors.New("invalid certificate size")
	}
	der := make([]byte, size)
	if _, err := io.ReadFull(c, der); err != nil {
		return err
	}
	if err := l.bulk.pin(der); err != nil {
		return err
	}
	if err := l.pair(remote); err != nil {
		return err
	}
	if server {
		return send()
	}
	return nil
}

func (l *tunnel) servePairing() error {
	ln, err := net.ListenTCP("tcp4", net.TCPAddrFromAddrPort(at(l.here.ts, controlPort)))
	if err != nil {
		return err
	}
	go func() {
		defer ln.Close()
		for {
			c, err := ln.AcceptTCP()
			if err != nil {
				log.Fatal("pairing socket unavailable")
			}
			_ = l.exchange(c, true)
		}
	}()
	return nil
}

func (l *tunnel) requestPairing() {
	d := net.Dialer{LocalAddr: net.TCPAddrFromAddrPort(at(l.here.ts, 0)), Timeout: 2 * time.Second}
	for {
		c, err := d.Dial("tcp4", at(l.there.ts, controlPort).String())
		if err == nil {
			_ = l.exchange(c, false)
		}
		// No recurring pair traffic while healthy. Retry promptly on restart.
		time.Sleep(2 * time.Second)
		for l.ready.Load() {
			time.Sleep(time.Second)
		}
	}
}

// Heartbeats must return through the encrypted cable, not merely reach a
// machine's Tailscale address. An established peer can use the cable during
// Wi-Fi congestion without waiting for another control request.
func (l *tunnel) health() error {
	s, err := l.datagrams(heartbeatPort)
	if err != nil {
		return err
	}
	go func() {
		defer s.Close()
		var buf [64]byte
		var seq uint64
		var last time.Time
		next := time.Now()
		for {
			if l.pairs.Load() == 0 {
				time.Sleep(100 * time.Millisecond)
				continue
			}
			if !time.Now().Before(next) {
				seq++
				_, _ = s.Write(packet('?', seq))
				next = time.Now().Add(heartbeatInterval)
			}
			s.SetReadDeadline(next)
			n, err := s.Read(buf[:])
			if err == nil && n == 9 {
				if buf[0] == '?' {
					buf[0] = '!'
					_, _ = s.Write(buf[:n])
				} else if bytes.Equal(buf[:n], packet('!', seq)) {
					last = time.Now()
				}
			} else if err != nil && time.Until(next) > 0 {
				time.Sleep(25 * time.Millisecond)
			}
			ok := time.Since(last) < 3*heartbeatInterval
			if old := l.ready.Swap(ok); old != ok {
				log.Print("encrypted cable ready=", ok)
			}
		}
	}()
	return nil
}
func packet(kind byte, seq uint64) []byte {
	var b [9]byte
	b[0] = kind
	for i := 1; i < len(b); i++ {
		b[i] = byte(seq)
		seq >>= 8
	}
	return b[:]
}

func isLoop(ip net.IP) bool {
	a, ok := netip.AddrFromSlice(ip)
	return ok && a.Unmap() == loop
}
