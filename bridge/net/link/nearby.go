// Nearby is a single-session child, not a service. The daemon owns the
// pairing UI, channel-bound proofs, trust store and restart policy.
package main

import (
	"crypto/tls"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/netip"
	"os"
	"strings"
	"time"

	"golang.zx2c4.com/wireguard/wgctrl/wgtypes"
)

const nearbyChunk = 32 << 10

type nearbyConfig struct {
	ID    string `json:"id"`
	Peer  string `json:"peer"`
	Port  uint16 `json:"port"`
	Local string `json:"local"`
}

func nearbyHandle(id string) bool {
	if len(id) != 32 || strings.ToLower(id) != id {
		return false
	}
	_, err := hex.DecodeString(id)
	return err == nil
}

func (c *nearbyConfig) parse(b []byte) bool {
	// A missing or null peer must never silently turn a reconnect into search.
	*c = nearbyConfig{Peer: "-"} // JSON null also leaves a string untouched
	if json.Unmarshal(b, c) != nil {
		return false
	}
	ip, _ := netip.ParseAddr(c.Local)
	return nearbyHandle(c.ID) && (c.Peer == "" || nearbyHandle(c.Peer)) && c.ID != c.Peer &&
		c.Port >= 1024 && c.Port <= 65533 && (c.Local == "" || nearbyIP(ip))
}

// Only this private pipe is multiplexed. The TLS stream never carries a
// framing tag, approval command, media packet or helper status message.
func readNearbyFrame(r io.Reader, buf []byte) (byte, []byte, error) {
	var header [5]byte
	if _, err := io.ReadFull(r, header[:]); err != nil {
		return 0, nil, err
	}
	n, tag := binary.BigEndian.Uint32(header[:4])-1, header[4]
	if n == 0 || n > nearbyChunk || n > uint32(len(buf)) ||
		!(tag == 'C' || tag == 'J' && n <= 4096 || tag == 'M' && n >= 8 && n <= maxFrame) {
		return 0, nil, errors.New("bad frame")
	}
	_, err := io.ReadFull(r, buf[:n])
	if err != nil || tag == 'M' && string(buf[:4]) != "AAS1" {
		return 0, nil, errors.New("bad payload")
	}
	return tag, buf[:n], nil
}

// Each producer has its own scratch space, including the 5-byte prefix.
// os.File serializes concurrent Writes on this pipe; never split a frame.
func emitNearby(tag byte, frame []byte) error {
	binary.BigEndian.PutUint32(frame, uint32(len(frame)-4))
	frame[4] = tag
	_, err := os.Stdout.Write(frame)
	return err
}

func nearbyEvent(fields map[string]string) error {
	b, err := json.Marshal(fields)
	if err != nil {
		return err
	}
	return emitNearby('J', append(make([]byte, 5), b...))
}

type nearbySession struct {
	control *tls.Conn
	link    *tunnel
	key     wgtypes.Key
	started chan struct{}
	done    chan string
}

func runNearby() {
	log.SetOutput(io.Discard) // legacy heartbeat logging; status is framed here
	var c nearbyConfig
	tag, payload, err := readNearbyFrame(os.Stdin, make([]byte, 4096))
	if err == io.EOF {
		return
	}
	reason := "bad-config"
	if err == nil && tag == 'J' && c.parse(payload) {
		// All goroutines and file descriptors belong to this one process.
		// Watch stdin even while searching, so parent EOF always stops it.
		s := &nearbySession{started: make(chan struct{}), done: make(chan string, 3)}
		go func() { s.done <- s.connect(c) }()
		go func() { s.done <- s.fromParent() }()
		reason = <-s.done
	}
	if reason != "" {
		_ = nearbyEvent(map[string]string{"event": "error", "reason": reason})
		os.Exit(1)
	}
}

func (s *nearbySession) connect(c nearbyConfig) string {
	raw, peer, reason := c.discover()
	if reason != "" {
		return reason
	}
	defer raw.Close()
	_ = raw.SetKeepAliveConfig(net.KeepAliveConfig{Enable: true, Idle: 5 * time.Second, Interval: 2 * time.Second, Count: 3})
	local, remote := nearbyEndpoints(raw)
	here, there := machine{cable: local, inner: mac.inner}, machine{cable: remote, inner: pc.inner}
	if c.ID > peer {
		here.inner, there.inner = there.inner, here.inner
	}
	mediaPort, outerPort = 47311, c.Port+2 // inner UDP port has no OS listener
	link, err := newTunnel(here, there)
	if err != nil {
		return "media-bind"
	}
	defer link.dev.Close()
	s.link = link
	event, err := s.handshake(raw, c.ID, peer, link.pub)
	if err != nil {
		return "handshake"
	}
	event["local"], event["remote"] = local.String(), remote.String()
	close(s.started)
	if nearbyEvent(event) != nil {
		return "pipe"
	}
	var buf [5 + nearbyChunk]byte
	for {
		n, err := s.control.Read(buf[5:])
		if n > 0 && emitNearby('C', buf[:5+n]) != nil {
			return "pipe"
		}
		if err != nil {
			return "control-closed"
		}
	}
}

// The discovery handles select a route, NOT a trusted identity. TLS 1.3
// provides a fresh encrypted channel. The parent authenticates the exporter
// on both ends before granting any authority, including WG activation.
func (s *nearbySession) handshake(raw net.Conn, id, peer string, pub wgtypes.Key) (map[string]string, error) {
	const proto = "aaas-nearby/1"
	cfg := &tls.Config{MinVersion: tls.VersionTLS13, NextProtos: []string{proto}, SessionTicketsDisabled: true}
	server := id > peer
	if server {
		var ephemeral bulkAuth
		if err := ephemeral.init(); err != nil {
			return nil, err
		}
		cfg.Certificates = []tls.Certificate{ephemeral.cert}
		s.control = tls.Server(raw, cfg)
	} else {
		cfg.InsecureSkipVerify = true // no CA; trust comes from the parent's channel binding
		s.control = tls.Client(raw, cfg)
	}
	conn := s.control
	if err := conn.SetDeadline(time.Now().Add(5 * time.Second)); err != nil {
		return nil, err
	}
	if err := conn.Handshake(); err != nil {
		return nil, err
	}
	state := conn.ConnectionState()
	if state.NegotiatedProtocol != proto {
		return nil, errors.New("protocol")
	}
	// Client writes first. Both sides check the sender AND intended recipient.
	hello := append([]byte(id+peer), pub[:]...)
	var reply [64 + wgtypes.KeyLen]byte
	if !server {
		if _, err := conn.Write(hello); err != nil {
			return nil, err
		}
	}
	if _, err := io.ReadFull(conn, reply[:]); err != nil || string(reply[:64]) != peer+id {
		return nil, errors.New("wrong route")
	}
	copy(s.key[:], reply[64:])
	if s.key == (wgtypes.Key{}) || s.key == pub {
		return nil, errors.New("invalid media peer")
	}
	if server {
		if _, err := conn.Write(hello); err != nil {
			return nil, err
		}
	}
	binding, err := state.ExportKeyingMaterial("EXPORTER-Channel-Binding", nil, 32)
	if err != nil {
		return nil, err
	}
	code, err := state.ExportKeyingMaterial("EXPORTER-AAAS-Nearby-Code-v1", nil, 8)
	if err != nil {
		return nil, err
	}
	return map[string]string{
		"event": "connected", "peer": peer, "binding": hex.EncodeToString(binding),
		"code": fmt.Sprintf("%08d", binary.BigEndian.Uint64(code)%100000000),
	}, conn.SetDeadline(time.Time{})
}

func (s *nearbySession) fromParent() string {
	var buf [nearbyChunk]byte
	allowed := false
	for {
		tag, data, err := readNearbyFrame(os.Stdin, buf[:])
		if err == io.EOF {
			return ""
		}
		if err != nil {
			return "bad-frame"
		}
		select {
		case <-s.started:
		default:
			return "not-connected"
		}
		switch tag {
		case 'C':
			_ = s.control.SetWriteDeadline(time.Now().Add(10 * time.Second))
			if _, err := s.control.Write(data); err != nil {
				return "control-write"
			}
		case 'J':
			var command struct{ Op string }
			if allowed || json.Unmarshal(data, &command) != nil || command.Op != "allow" {
				return "bad-command"
			}
			if s.link.pair(s.key) != nil || s.link.health() != nil {
				return "media-pair"
			}
			allowed = true
			go func() { s.done <- s.fromMedia() }()
		case 'M':
			if allowed && s.link.ready.Load() {
				if _, err := s.link.mediaDevice.media.Write(data); err != nil {
					return "media-write"
				}
			}
		}
	}
}

func (s *nearbySession) fromMedia() string {
	end := time.Now().Add(12 * time.Second)
	for !s.link.ready.Load() {
		if time.Now().After(end) {
			return "media-unreachable"
		}
		time.Sleep(40 * time.Millisecond)
	}
	if nearbyEvent(map[string]string{"event": "ready"}) != nil {
		return "pipe"
	}
	socket := &s.link.mediaDevice.media
	defer socket.Close()
	var buf [5 + maxFrame]byte
	for s.link.ready.Load() {
		socket.SetReadDeadline(time.Now().Add(100 * time.Millisecond))
		n, err := socket.Read(buf[5:])
		if errors.Is(err, os.ErrDeadlineExceeded) {
			continue
		}
		if err != nil {
			return "media-read"
		}
		if n >= 8 && string(buf[5:9]) == "AAS1" && emitNearby('M', buf[:5+n]) != nil {
			return "pipe"
		}
	}
	return "media-lost"
}
