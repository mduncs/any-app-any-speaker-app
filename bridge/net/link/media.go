package main

// Audio uses an independent WireGuard session and bounded stdio frames.
// There is no localhost media listener. Only the parent audio-routed can
// supply outbound data; exiting it closes stdin and the sidecar.
import (
	"encoding/binary"
	"errors"
	"io"
	"net/netip"
	"os"
	"time"
)

const maxFrame = 1200

// The synthetic pair must never displace the installed audio service.
func mediaPorts(inner uint16) (uint16, uint16) {
	if inner == 58611 {
		return 47893, 47894
	}
	return 47873, 47874
}

func mediaPair(endpoint, destination string) (machine, machine, error) {
	a, e := netip.ParseAddrPort(endpoint)
	b, f := netip.ParseAddrPort(destination)
	if e == nil && f == nil && a.Port() > 0 && a.Port() != heartbeatPort && b.Port() == a.Port() {
		if a.Addr() == mac.ts && b.Addr() == pc.ts {
			return mac, pc, nil
		}
		if a.Addr() == pc.ts && b.Addr() == mac.ts {
			return pc, mac, nil
		}
	}
	return machine{}, machine{}, errors.New("media endpoints not paired")
}

// The QA pair keeps its normal authenticated Tailscale control addresses
// but can use the two Wi-Fi interfaces for an isolated transport comparison.
// Never accept address overrides for the installed media or service ports.
func proofInterfaces(port uint16) {
	if port != 58611 || os.Getenv("AAAS_SYNTHETIC_TRACE") == "" {
		return
	}
	a, err := netip.ParseAddr(os.Getenv("AAAS_QA_WLAN_MAC"))
	b, err2 := netip.ParseAddr(os.Getenv("AAAS_QA_WLAN_PC"))
	if err == nil && err2 == nil && a.Is4() && b.Is4() && a.IsPrivate() && b.IsPrivate() && a != b {
		mac.cable, pc.cable = a, b
	}
}

func (l *tunnel) media(port uint16) error {
	// Use a distinct WG port from the general-purpose services; the inner
	// port must also match the peer daemon, including isolated QA daemons.
	s, err := l.datagrams(port)
	if err != nil {
		return err
	}
	exit := make(chan error, 2)
	trace := l.trace
	go func() {
		var header [2]byte
		var packet [maxFrame]byte
		for {
			if _, err := io.ReadFull(os.Stdin, header[:]); err != nil {
				exit <- err
				return
			}
			n := int(binary.BigEndian.Uint16(header[:]))
			if n < 1 || n > maxFrame {
				exit <- errors.New("bad media frame")
				return
			}
			if _, err := io.ReadFull(os.Stdin, packet[:n]); err != nil {
				exit <- err
				return
			}
			if l.ready.Load() {
				trace.mark('s', packet[:n])
				if _, err := s.Write(packet[:n]); err != nil {
					exit <- err
					return
				}
				trace.mark('w', packet[:n])
			}
		}
	}()
	go func() {
		defer s.Close() // only the reader manages deadlines and its timer
		var frame [2 + maxFrame + 1]byte
		last := false
		next := time.Now()
		for {
			if !time.Now().Before(next) {
				ok := l.ready.Load()
				if ok || last {
					// Length zero = heartbeat; 65535 = fall back now.
					h := []byte{0, 0}
					if !ok {
						h = []byte{255, 255}
					}
					if _, err := os.Stdout.Write(h); err != nil {
						exit <- err
						return
					}
				}
				last = ok
				next = time.Now().Add(60 * time.Millisecond)
				s.SetReadDeadline(next)
			}
			n, err := s.Read(frame[2:])
			if err != nil {
				if time.Until(next) > 0 {
					time.Sleep(5 * time.Millisecond)
				}
				continue
			}
			if n == 0 || n > maxFrame {
				continue
			}
			trace.mark('r', frame[2:2+n])
			binary.BigEndian.PutUint16(frame[:], uint16(n))
			if _, err = os.Stdout.Write(frame[:2+n]); err != nil {
				exit <- err
				return
			}
			trace.mark('p', frame[2:2+n])
		}
	}()
	err = <-exit
	if errors.Is(err, io.EOF) {
		return nil
	}
	return err
}
