package main

import (
	"bytes"
	"encoding/binary"
	"io"
	"net"
	"net/netip"
	"testing"

	"golang.zx2c4.com/wireguard/wgctrl/wgtypes"
)

const (
	testLow   = "00112233445566778899aabbccddeeff"
	testHigh  = "ffeeddccbbaa99887766554433221100"
	testOther = "aabbccddeeff00112233445566778899"
)

func TestNearbyDiscovery(t *testing.T) {
	var c nearbyConfig
	if !c.parse([]byte(`{"id":"`+testLow+`","peer":"","port":47317,"local":"169.254.1.2"}`)) ||
		c.parse([]byte(`{"id":"`+testLow+`","port":47317}`)) ||
		c.parse([]byte(`{"id":"`+testLow+`","peer":null,"port":47317}`)) ||
		c.parse([]byte(`{"id":"`+testLow+`","peer":"","port":65534}`)) {
		t.Fatal("bad search/filter handling")
	}
	lan := nearbyAdapter{subnet: netip.MustParsePrefix("192.168.10.17/23")}
	if !lan.onLink(addr("192.168.11.19")) || lan.onLink(addr("192.168.10.17")) ||
		lan.onLink(addr("192.168.11.255")) || lan.onLink(addr("192.168.12.1")) {
		t.Fatal("bad subnet scope")
	}
	for _, external := range []string{"100.96.1.1", "127.0.0.1", "8.8.8.8", "::1", "fc00::1"} {
		if nearbyIP(addr(external)) {
			t.Fatal("non-LAN address accepted")
		}
	}
	hi := nearbyConfig{ID: testHigh, Peer: testLow}
	lo := nearbyConfig{ID: testLow}
	if hi.matchBeacon(beacon('?', testLow, "", nil)) != testLow ||
		lo.matchBeacon(beacon('!', testHigh, testLow, nil)) != testHigh ||
		hi.matchBeacon(beacon('?', testLow, testOther, nil)) != "" ||
		hi.matchBeacon(beacon('?', testOther, testHigh, nil)) != "" ||
		lo.matchBeacon(beacon('?', testHigh, testLow, nil)) != "" ||
		lo.matchBeacon(beacon('!', testHigh, "", nil)) != "" {
		t.Fatal("beacon role or mutual target filter")
	}
}

func TestNearbyFrames(t *testing.T) {
	media := []byte("AAS1\x01\x00\x00\x00")
	stream := bytes.Repeat([]byte{0, 1, 2, 3}, nearbyChunk/4)
	var wire bytes.Buffer
	for _, v := range []struct {
		tag  byte
		data []byte
	}{{'C', stream}, {'M', media}} {
		wire.Write(binary.BigEndian.AppendUint32(nil, uint32(len(v.data)+1)))
		wire.WriteByte(v.tag)
		wire.Write(v.data)
	}
	var buf [nearbyChunk]byte
	tag, data, err := readNearbyFrame(&wire, buf[:])
	if err != nil || tag != 'C' || !bytes.Equal(data, stream) {
		t.Fatal("control framing")
	}
	tag, data, err = readNearbyFrame(&wire, buf[:])
	if err != nil || tag != 'M' || !bytes.Equal(data, media) || wire.Len() != 0 {
		t.Fatal("media framing")
	}
	for _, bad := range []struct {
		tag  byte
		size uint32
	}{
		{'C', 0}, {'C', 1}, {'C', nearbyChunk + 2}, {'M', 9}, {'M', maxFrame + 2}, {'J', 4098}, {'X', 9},
	} {
		head := binary.BigEndian.AppendUint32(nil, bad.size)
		reader := bytes.NewReader(append(append(head, bad.tag), make([]byte, nearbyChunk+1)...))
		if _, _, err := readNearbyFrame(reader, buf[:]); err == nil {
			t.Fatal("accepted invalid frame")
		}
	}
}

// net.Pipe only. Confirm identical exporters, route checks, exact key
// exchange and the boundary before the daemon's reliable byte stream.
func TestNearbyHandshake(t *testing.T) {
	for _, expected := range []string{testHigh, testOther} {
		left, right := net.Pipe()
		defer left.Close()
		defer right.Close()
		var a, b nearbySession
		var remote map[string]string
		complete := make(chan error)
		go func() {
			var err error
			remote, err = b.handshake(right, testHigh, testLow, wgtypes.Key{2})
			if err != nil {
				right.Close()
			}
			complete <- err
		}()
		local, err := a.handshake(left, testLow, expected, wgtypes.Key{1})
		remoteErr := <-complete
		if expected != testHigh {
			if err == nil || remoteErr == nil {
				t.Fatal("wrong route accepted")
			}
			continue
		}
		if err != nil || remoteErr != nil || local["binding"] != remote["binding"] || len(local["binding"]) != 64 ||
			local["code"] != remote["code"] || len(local["code"]) != 8 ||
			a.key != (wgtypes.Key{2}) || b.key != (wgtypes.Key{1}) {
			t.Fatal("TLS or media exchange")
		}
		go func() { _, err := b.control.Write([]byte("abc")); complete <- err }()
		var data [3]byte
		if _, err := io.ReadFull(a.control, data[:]); err != nil || string(data[:]) != "abc" || <-complete != nil {
			t.Fatal("control boundary")
		}
	}
}
