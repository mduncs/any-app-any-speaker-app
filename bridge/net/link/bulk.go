package main

// Optional bulk mode keeps large transfers off the audio/voice queues. A native
// TCP connection over the paired cable uses TLS 1.3 with mutual authentication.
// Peer certificates are exchanged over the Tailscale control stream. No CA,
// credentials, relay or service metadata is published outside the two hosts.
import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/binary"
	"errors"
	"golang.org/x/time/rate"
	"io"
	"math/big"
	"net"
	"sync/atomic"
	"time"
)

type bulkAuth struct {
	pace   *rate.Limiter
	cert   tls.Certificate
	pinned atomic.Pointer[tls.Config]
}

const bulkName = "cable.aaas.invalid"
const bulkPort = 47868

func (b *bulkAuth) init() error {
	pub, key, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		return err
	}
	serial, err := rand.Int(rand.Reader, new(big.Int).Lsh(big.NewInt(1), 126))
	if err != nil {
		return err
	}
	leaf := &x509.Certificate{SerialNumber: serial, Subject: pkix.Name{CommonName: bulkName},
		DNSNames: []string{bulkName}, NotBefore: time.Now().Add(-5 * time.Minute),
		NotAfter: time.Now().AddDate(1, 0, 0), KeyUsage: x509.KeyUsageDigitalSignature,
		ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageClientAuth, x509.ExtKeyUsageServerAuth}}
	der, err := x509.CreateCertificate(rand.Reader, leaf, leaf, pub, key)
	if err != nil {
		return err
	}
	b.cert = tls.Certificate{PrivateKey: key, Certificate: [][]byte{der}}
	return nil
}

func (b *bulkAuth) pin(der []byte) error {
	if bytes.Equal(b.cert.Certificate[0], der) {
		return errors.New("same certificate")
	}
	peer, err := x509.ParseCertificate(der)
	if err != nil {
		return err
	}
	if err = peer.VerifyHostname(bulkName); err != nil {
		return err
	}
	pool := x509.NewCertPool()
	pool.AddCert(peer)
	b.pinned.Store(&tls.Config{
		Certificates: []tls.Certificate{b.cert}, ServerName: bulkName, MinVersion: tls.VersionTLS13,
		RootCAs: pool, ClientCAs: pool, ClientAuth: tls.RequireAndVerifyClientCert,
		NextProtos: []string{"aaas-bulk/1"}, SessionTicketsDisabled: true,
		VerifyConnection: func(state tls.ConnectionState) error {
			if state.NegotiatedProtocol != "aaas-bulk/1" || len(state.PeerCertificates) != 1 || !bytes.Equal(state.PeerCertificates[0].Raw, peer.Raw) {
				return errors.New("unpaired bulk peer")
			}
			return nil
		},
	})
	return nil
}

func (l *tunnel) bulkDial(target uint16) (net.Conn, error) {
	cfg := l.bulk.pinned.Load()
	if cfg == nil || !l.ready.Load() {
		return nil, errors.New("unpaired")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	dialer := tls.Dialer{Config: cfg, NetDialer: &net.Dialer{LocalAddr: net.TCPAddrFromAddrPort(at(l.here.cable, 0))}}
	c, err := dialer.DialContext(ctx, "tcp4", at(l.there.cable, bulkPort).String())
	if err != nil {
		return nil, err
	}
	c.SetDeadline(time.Now().Add(2 * time.Second))
	if err = binary.Write(c, binary.BigEndian, target); err != nil {
		c.Close()
		return nil, err
	}
	var ack [1]byte
	_, err = io.ReadFull(c, ack[:])
	if err != nil || ack[0] != 1 {
		c.Close()
		return nil, errors.New("service refused")
	}
	c.SetDeadline(time.Time{})
	return &pacedTLS{c.(*tls.Conn), l.bulk.pace}, nil
}

func (l *tunnel) bulkSession(raw *net.TCPConn, allowed map[uint16]bool) {
	defer raw.Close()
	cfg := l.bulk.pinned.Load()
	if cfg == nil || raw.RemoteAddr().(*net.TCPAddr).AddrPort().Addr().Unmap() != l.there.cable {
		return
	}
	c := tls.Server(raw, cfg)
	c.SetDeadline(time.Now().Add(3 * time.Second))
	if c.Handshake() != nil {
		return
	}
	var target uint16
	if binary.Read(c, binary.BigEndian, &target) != nil || !allowed[target] {
		return
	}
	dst, err := net.DialTimeout("tcp4", at(loop, target).String(), time.Second)
	if err != nil {
		return
	}
	defer dst.Close()
	if _, err = c.Write([]byte{1}); err != nil {
		return
	}
	c.SetDeadline(time.Time{})
	bridge(&pacedTLS{c, l.bulk.pace}, dst)
}

func (l *tunnel) startBulk(ps ports, server bool) error {
	if len(ps) == 0 {
		return nil
	}
	if !server {
		for _, p := range ps {
			ln, err := net.ListenTCP("tcp4", net.TCPAddrFromAddrPort(at(loop, p.local)))
			if err != nil {
				return err
			}
			go accept(ln, func() (net.Conn, error) { return l.bulkDial(p.target) })
		}
		return nil
	}
	allowed := make(map[uint16]bool)
	for _, p := range ps {
		allowed[p.target] = true
	}
	ln, err := net.ListenTCP("tcp4", net.TCPAddrFromAddrPort(at(l.here.cable, bulkPort)))
	if err != nil {
		return err
	}
	slots := make(chan struct{}, 16)
	go func() {
		defer ln.Close()
		for {
			c, err := ln.AcceptTCP()
			if err != nil {
				return
			}
			select {
			case slots <- struct{}{}:
				go func() { defer func() { <-slots }(); l.bulkSession(c, allowed) }()
			default:
				c.Close()
			}
		}
	}()
	return nil
}

// Limit only transmitted bulk data. A single budget spans concurrent
// transfers, both clients and servers. Never delay control or WG audio.
type pacedTLS struct {
	*tls.Conn
	pace *rate.Limiter
}

func (c *pacedTLS) Write(p []byte) (int, error) {
	if c.pace == nil {
		return c.Conn.Write(p)
	}
	total := 0
	for len(p) > 0 {
		size := min(len(p), 32*1024)
		if err := c.pace.WaitN(context.Background(), size); err != nil {
			return total, err
		}
		n, err := c.Conn.Write(p[:size])
		total += n
		if err != nil {
			return total, err
		}
		if n == 0 {
			return total, io.ErrNoProgress
		}
		p = p[n:]
	}
	return total, nil
}
