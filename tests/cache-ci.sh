#!/bin/sh
# Each invocation gets a pristine project. Only portable cache objects travel
# between the two producers and the final, compiler-free release step.
set -eu
: "${NETBA_REMOTE_CACHE:?set a shared cache outside the fixture}"
bin=${NETBA_BIN:-"$PWD/kit/netba"}
targets=${NETBA_TEST_TARGETS:-linux-amd64,linux-arm64}
export NETBA_CACHE_NAMESPACE=probe-rust-1.100
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir src
cat > Cargo.toml <<'TOML'
[package]
name = "probe"
version = "1.0.0"
edition = "2021"
[workspace]
TOML
cat > Cargo.lock <<'LOCK'
version = 4

[[package]]
name = "probe"
version = "1.0.0"
LOCK
echo 'fn main() { println!("{}", std::env::consts::ARCH); }' > src/main.rs

if [ "$1" = release ]; then
    PATH=/nonexistent "$bin" release --target "$targets" --reuse-build --no-archive --json
    cd releases/v1.0.0
    test -x "${targets%,*}/probe"
    test -x "${targets#*,}/probe"
    sha256sum -c checksums.sha256
else
    "$bin" build --target "$targets" --shard "$1" --cache-required --json
fi
