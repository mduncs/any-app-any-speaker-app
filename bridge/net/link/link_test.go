package main

import (
	"bytes"
	"crypto/tls"
	"net"
	"testing"
	"time"
)

func TestPairedMediaLoop(t *testing.T) {
	a := newPairDevice(mac.inner, pc.inner, 58611)
	b := newPairDevice(pc.inner, mac.inner, 58611)
	defer a.Close()
	defer b.Close()
	if a.socket(47311) != nil {
		t.Fatal("different port admitted")
	}
	for _, size := range []int{1, 9, 601, 1200} {
		port := uint16(58611)
		if size == 9 {
			port = heartbeatPort
		}
		want := bytes.Repeat([]byte{byte(size)}, size)
		bufs := [][]byte{bytes.Repeat([]byte{0x55}, 1440)}
		sizes := []int{0}
		if n, err := a.socket(port).Write(want); n != size || err != nil {
			t.Fatal("send", n, err)
		}
		if n, err := a.Read(bufs, sizes, 16); n != 1 || err != nil || sizes[0] != size+prefix || bufs[0][15] != 0x55 {
			t.Fatal("read", n, err)
		}
		frame := bufs[0][:sizes[0]+16]
		if n, err := b.Write([][]byte{frame}, 16); n != 1 || err != nil {
			t.Fatal("receive", n, err)
		}
		got := make([]byte, size)
		s := b.socket(port)
		s.SetReadDeadline(time.Now().Add(time.Second))
		if n, err := s.Read(got); n != size || err != nil || !bytes.Equal(got, want) {
			t.Fatal("changed packet", n, err)
		}
		// Wrong direction, truncation and damaged packets must not pass.
		a.Write([][]byte{frame}, 16)
		b.Write([][]byte{frame[:len(frame)-1]}, 16)
		frame[len(frame)-1] ^= 1
		b.Write([][]byte{frame}, 16)
		if len(a.socket(port).in) != 0 || len(s.in) != 0 {
			t.Fatal("bad datagram")
		}
	}
}
func TestPairScope(t *testing.T) {
	if c, u := mediaPorts(47311); c != 47873 || u != 47874 {
		t.Fatal("production media ports changed")
	}
	if c, u := mediaPorts(58611); c != 47893 || u != 47894 {
		t.Fatal("QA media pair overlaps production")
	}
	if appOnly {
		t.Skip("the fixed pair only exists in the lab build")
	}
	local := at(mac.ts, 47311)
	remote := at(pc.ts, 47311)
	a, b, err := mediaPair(local.String(), remote.String())
	if err != nil || a != mac || b != pc {
		t.Fatal("matching pair refused")
	}
	if _, _, err := mediaPair(at(mac.ts, heartbeatPort).String(), at(pc.ts, heartbeatPort).String()); err == nil {
		t.Fatal("heartbeat port admitted as audio")
	}
	for _, dest := range []string{at(pc.ts, 47312).String(), local.String(), at(pc.cable, 47311).String(), "127.0.0.1:47311", "not-an-address"} {
		if _, _, err := mediaPair(local.String(), dest); err == nil {
			t.Fatal("invalid destination accepted")
		}
	}
	bnd := cableBind{local: at(mac.cable, outerPort), remote: at(pc.cable, outerPort)}
	if _, err := bnd.ParseEndpoint(remote.String()); err == nil {
		t.Fatal("unexpected endpoint accepted")
	}
	if _, err := bnd.ParseEndpoint(bnd.remote.String()); err != nil {
		t.Fatal(err)
	}
}

func TestBulkMutualPin(t *testing.T) {
	var server, client, other bulkAuth
	for _, a := range []*bulkAuth{&server, &client, &other} {
		if err := a.init(); err != nil {
			t.Fatal(err)
		}
	}
	if server.pin(client.cert.Certificate[0]) != nil || client.pin(server.cert.Certificate[0]) != nil || other.pin(server.cert.Certificate[0]) != nil {
		t.Fatal("could not pair")
	}
	for _, remote := range []*bulkAuth{&client, &other} {
		a, b := net.Pipe()
		a.SetDeadline(time.Now().Add(2 * time.Second))
		b.SetDeadline(time.Now().Add(2 * time.Second))
		result := make(chan error, 1)
		go func() { result <- tls.Server(a, server.pinned.Load()).Handshake(); a.Close() }()
		tc := tls.Client(b, remote.pinned.Load())
		err := tc.Handshake()
		if remote == &other {
			tc.Read(make([]byte, 1))
		}
		b.Close()
		serr := <-result
		if remote == &client && (err != nil || serr != nil) {
			t.Fatalf("valid pair: %v %v", err, serr)
		}
		if remote == &other && serr == nil {
			t.Error("unpaired client accepted")
		}
	}
}

func TestServiceList(t *testing.T) {
	var p ports
	if p.Set("47860:47861") != nil {
		t.Fatal("valid pair refused")
	}
	for _, bad := range []string{"0:9", "bad", "-1:1", "47860:90", "30:47861", "42:65536"} {
		if p.Set(bad) == nil {
			t.Error("invalid or duplicate port accepted")
		}
	}
}
