# Third-party code

## AudioNet
Parts of `crates/` are adapted from AudioNet (MIT licence), commit `dfbbe51`. The licence is in `third_party/audionet/LICENSE`; the reference copy of the crates we borrow from is in `third_party/audionet/crates/` and is not part of the build. Each adapted file names its original path in a header.

## Go modules in the Nearby helper
`bridge/net/link` builds against these, fetched by the Go toolchain and not copied here: wireguard-go and wgctrl (MIT), gVisor (Apache-2.0) and the `golang.org/x` packages (BSD-3-Clause). A binary release has to ship their notices.
