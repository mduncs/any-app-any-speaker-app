package main

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net"
	"strconv"
	"strings"
	"sync"
	"time"
)

// One explicitly enabled Mac loopback port to one PC loopback port.
// The dialer cannot tell the PC to open a port not in its own list.
type service struct{ local, target uint16 }
type ports []service

func (s *ports) String() string { return fmt.Sprint([]service(*s)) }
func (s *ports) Set(value string) error {
	parts := strings.Split(value, ":")
	if len(parts) != 2 {
		return errors.New("use MAC_PORT:PC_PORT")
	}
	a, e := strconv.ParseUint(parts[0], 10, 16)
	b, f := strconv.ParseUint(parts[1], 10, 16)
	if e != nil || f != nil || a == 0 || b == 0 {
		return errors.New("invalid TCP port")
	}
	for _, p := range *s {
		if uint16(a) == p.local || uint16(b) == p.target {
			return errors.New("duplicate port")
		}
	}
	*s = append(*s, service{uint16(a), uint16(b)})
	return nil
}

func bridge(a, b net.Conn) {
	// Preserve request EOF (e.g. file transfer followed by a receipt).
	// A failed direction closes both sides. A pending dial never replays
	// application data onto the fallback connection.
	defer a.Close()
	defer b.Close()
	var wg sync.WaitGroup
	wg.Add(2)
	pump := func(dst, src net.Conn) {
		defer wg.Done()
		_, err := io.Copy(dst, src)
		if err == nil {
			if cw, ok := dst.(interface{ CloseWrite() error }); ok && cw.CloseWrite() == nil {
				return
			}
		}
		src.Close()
		dst.Close()
	}
	go pump(a, b)
	go pump(b, a)
	wg.Wait()
}

func accept(ln net.Listener, dial func() (net.Conn, error)) {
	slots := make(chan struct{}, 32)
	for {
		c, err := ln.Accept()
		if err != nil {
			return
		}
		select {
		case slots <- struct{}{}:
		default:
			c.Close()
			continue
		}
		go func(src net.Conn) {
			defer func() { <-slots }()
			defer src.Close()
			dst, err := dial()
			if err == nil {
				bridge(src, dst)
			}
		}(c)
	}
}

func (l *tunnel) forward(p service, server bool) error {
	if server {
		ln, err := l.stack.ListenTCPAddrPort(at(l.here.inner, p.target))
		if err != nil {
			return err
		}
		go accept(ln, func() (net.Conn, error) {
			return net.DialTimeout("tcp4", at(loop, p.target).String(), time.Second)
		})
		return nil
	}
	ln, err := net.ListenTCP("tcp4", net.TCPAddrFromAddrPort(at(loop, p.local)))
	if err != nil {
		return err
	}
	go accept(ln, func() (net.Conn, error) {
		if !l.ready.Load() {
			return nil, errors.New("offline")
		}
		ctx, cancel := context.WithTimeout(context.Background(), 500*time.Millisecond)
		defer cancel()
		return l.stack.DialContextTCPAddrPort(ctx, at(l.there.inner, p.target))
	})
	return nil
}

// Explicit benchmark mode only. Reflect synthetic UDP probes at the remote
// inner address. TCP uses the same path as any other forwarded application.
func (l *tunnel) echo(server bool) error {
	if server {
		s, err := l.stack.ListenUDPAddrPort(at(l.here.inner, benchmarkPort))
		if err != nil {
			return err
		}
		go func() {
			defer s.Close()
			b := make([]byte, 1500)
			for {
				n, a, err := s.ReadFrom(b)
				if err != nil {
					return
				}
				if n >= 16 && string(b[:4]) == "AAL1" {
					s.WriteTo(b[:n], a)
				}
			}
		}()
		return nil
	}
	s, err := net.ListenUDP("udp4", net.UDPAddrFromAddrPort(at(loop, benchmarkPort)))
	if err != nil {
		return err
	}
	remote, err := l.stack.DialUDPAddrPort(at(l.here.inner, benchmarkPort), at(l.there.inner, benchmarkPort))
	if err != nil {
		s.Close()
		return err
	}
	// Match the latest nonce to avoid reflecting a stale echo to a new client.
	var mu sync.Mutex
	var peer *net.UDPAddr
	var token string
	go func() {
		b := make([]byte, 1500)
		for {
			n, from, err := s.ReadFromUDP(b)
			if err != nil {
				return
			}
			if n < 16 || n > 1392 || !isLoop(from.IP) || string(b[:4]) != "AAL1" {
				continue
			}
			mu.Lock()
			peer = from
			token = string(b[4:12])
			mu.Unlock()
			if l.ready.Load() {
				remote.Write(b[:n])
			}
		}
	}()
	go func() {
		b := make([]byte, 1500)
		for {
			n, err := remote.Read(b)
			if err != nil {
				time.Sleep(time.Millisecond * 100)
				continue
			}
			mu.Lock()
			a, nonce := peer, token
			mu.Unlock()
			if n >= 16 && a != nil && string(b[4:12]) == nonce {
				s.WriteToUDP(b[:n], a)
			}
		}
	}()
	return nil
}
