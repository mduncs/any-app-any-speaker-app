//go:build aaas_app

// Portable packages contain a Nearby companion, not the lab's forwarding
// utility. Tailscale mode is handled by the audio daemon itself.
package main

import "os"

const appOnly = true

// In-process addresses only; the two roles are assigned by discovery
// handle order, irrespective of operating system. Never routed on the OS.
var (
	mac = machine{inner: addr("10.253.11.1")}
	pc  = machine{inner: addr("10.253.11.2")}
)

func main() {
	if len(os.Args) != 2 || os.Args[1] != "-nearby" {
		os.Exit(2)
	}
	runNearby()
}
