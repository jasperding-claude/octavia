#!/usr/bin/env bash
# Linux only. Keep the native comparison out of the driver's dependency graph.
set -euo pipefail
cd "$(dirname "$0")/../../.."
target="$PWD/target/opcua-eval"
cargo build --manifest-path drivers/opcua/eval/Cargo.toml --locked --release --target-dir "$target"
lib=$(find "$target/release/build" -path '*/open62541-sys-*/out/lib/libopen62541.a' -print -quit)
test -n "$lib"
cc -O2 -I"$(dirname "$lib")/../include" drivers/opcua/eval/server.c "$lib" -lm -lpthread -o "$target/server"
