#!/usr/bin/env bash
# Cross-compile the workspace for aarch64-unknown-linux-gnu on an x86-64 Linux host and run its
# tests under qemu-user. The native backends compile with the aarch64 cross toolchain, so the
# C runtime, the generated programs and the LLVM output are real AArch64 code run by qemu.
#
# Needs (Ubuntu/Debian): qemu-user-static gcc-aarch64-linux-gnu libc6-dev-arm64-cross clang,
# and `rustup target add aarch64-unknown-linux-gnu`. qemu must be registered with binfmt_misc
# (the qemu-user-static package does this on a normal system; in a container run
# `mount -t binfmt_misc binfmt_misc /proc/sys/fs/binfmt_misc` and register it, see
# /usr/lib/binfmt.d/qemu-aarch64.conf), because the tests start AArch64 executables directly.
#
#   tools/test-aarch64-qemu.sh [cargo test arguments...]
#
# AARCH64_TEST_CC names another AArch64 C compiler for `mizan build` and the tests (for example
# `clang`, the wrapper below, or a wrapper that adds -DMZ_UCONTEXT); the default is the cross GCC.
set -eu
root="$(cd "$(dirname "$0")/.." && pwd)"
sysroot=/usr/aarch64-linux-gnu
bin="$(mktemp -d)"
# Build scripts (mizan-codegen-c's builds the native TLS library) run on the host: link them with
# the host's C compiler, not the AArch64 `cc` below.
host_cc="$(command -v cc)"
host="$(rustc -vV | sed -n 's/^host: //p' | tr 'a-z-' 'A-Z_')"
export "CARGO_TARGET_${host}_LINKER=$host_cc"
trap 'rm -rf "$bin"' EXIT
# `cc` and `clang` as the tests and `mizan build` call them, aimed at AArch64. A wasm build keeps
# its own --target.
cat > "$bin/cc" <<'S'
#!/bin/sh
exec aarch64-linux-gnu-gcc "$@"
S
cat > "$bin/clang" <<S
#!/bin/sh
case "\$*" in *wasm32*) exec $(command -v clang) "\$@" ;; esac
exec $(command -v clang) --target=aarch64-linux-gnu "\$@"
S
chmod +x "$bin/cc" "$bin/clang"
export PATH="$bin:$PATH"
export CC="${AARCH64_TEST_CC:-cc}"
export QEMU_LD_PREFIX="$sysroot"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUNNER="qemu-aarch64-static -L $sysroot"
cd "$root"
cargo test --workspace --target aarch64-unknown-linux-gnu "$@"
