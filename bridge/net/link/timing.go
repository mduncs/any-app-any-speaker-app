package main

// Opt-in synthetic diagnostics: timestamp crossings, never payloads. Keep
// file writes off the media goroutines, including when the scratch disk stalls.
import (
	"bufio"
	"encoding/binary"
	"fmt"
	"os"
	"time"
)

type tracePoint struct {
	stage byte
	seq   uint64
	at    int64
}

type tracePipe chan tracePoint

func traceMedia() tracePipe {
	path := os.Getenv("AAAS_SYNTHETIC_TRACE")
	if mediaPort != 58611 || path == "" {
		return nil
	}
	f, err := os.OpenFile(path, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0600)
	if err != nil {
		return nil
	}
	t := make(tracePipe, 2048)
	go func() {
		defer f.Close()
		b := bufio.NewWriterSize(f, 64*1024)
		tick := time.NewTicker(time.Second)
		defer tick.Stop()
		for {
			select {
			case v := <-t:
				fmt.Fprintf(b, "%c %d %d\n", v.stage, v.seq, v.at)
			case <-tick.C:
				b.Flush()
			}
		}
	}()
	return t
}

// QA only. Record times for data-sized writes/reads, without accessing even
// a byte of the outer packet. No attempt to assign them an inner sequence.
func (t tracePipe) outer(stage byte, size int) {
	if t == nil || (size < 512 && stage != 'e') {
		return
	}
	select {
	case t <- tracePoint{stage, 0, time.Now().UnixMicro()}:
	default:
	}
}

func (t tracePipe) mark(stage byte, packet []byte) {
	if t == nil || len(packet) < 48 || string(packet[:4]) != "AAS1" || packet[4] != 0 {
		return
	}
	select {
	case t <- tracePoint{stage, binary.BigEndian.Uint64(packet[16:24]), time.Now().UnixMicro()}:
	default:
	}
}
