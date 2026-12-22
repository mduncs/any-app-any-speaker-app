#!/bin/zsh
# Build the separate modules: a combined-source typecheck misses import ambiguities.
set -euo pipefail
# Resolve the repo before cd: ${0:A} of a relative $0 resolves against the new directory.
repo=${0:A:h:h:h:h}
cd "${0:A:h}/.."
# A private ops/mac/build-env.sh, where present, picks the build volume and wraps Swift
# in a memory guard. Without it, output goes to ./target and Swift runs directly.
swift_runner=()
[[ -f $repo/ops/mac/build-env.sh ]] && source $repo/ops/mac/build-env.sh
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$repo/target}
exec "${swift_runner[@]}" swift build -j 2 --scratch-path "$CARGO_TARGET_DIR/swift"
