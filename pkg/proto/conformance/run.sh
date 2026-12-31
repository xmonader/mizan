#!/bin/sh
# Run the conformance tests of protobuf against pkg/proto.
#
#   pkg/proto/conformance/run.sh PROTOBUF_SOURCE RUNNER WORKDIR [MIZAN]
#
# PROTOBUF_SOURCE is the source folder of a protobuf release (made with 21.12), RUNNER the
# conformance_test_runner built from it, and WORKDIR a new folder for the generated program.
set -eu
src=$(cd "$1" && pwd)
runner=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
mkdir -p "$3/src"
work=$(cd "$3" && pwd)
mizan=${4:-mizan}
here=$(cd "$(dirname "$0")" && pwd)
pkg=$(dirname "$here")
cp "$here/testee.mz" "$work/src/main.mz"
printf '[package]\nname = "testee"\nversion = "0.1.0"\n\n[dependencies]\nproto = { path = "%s" }\n' "$pkg" > "$work/mizan.toml"
"$mizan" run "$pkg" -- -I "$src/src" -I "$src" -o "$work/src/pb" --module pb --mizan "$mizan" \
    google/protobuf/test_messages_proto3.proto google/protobuf/test_messages_proto2.proto \
    conformance/conformance.proto
"$mizan" pkg lock "$work"
"$mizan" build --release "$work" -o "$work/testee"
cd "$work"
"$runner" ./testee
