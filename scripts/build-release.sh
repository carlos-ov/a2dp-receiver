#!/usr/bin/env bash
# Local release build for Windows 11 x64 (Git Bash / MSYS2).
#
# This is the POSIX companion to scripts/build-release.ps1. It builds with the
# MSVC target and a static CRT, stages the executable and notices under dist/,
# writes SHA256SUMS, and optionally creates a ZIP. Uploading to a GitHub release
# is a separate manual step; see docs/RELEASE.md.
#
# The PowerShell script is authoritative for version-resource, manifest, and
# static-CRT validation; this script performs the same CRT check when dumpbin is
# on PATH and skips it with a warning otherwise.
#
# Usage:
#   ./scripts/build-release.sh
#   ALLOW_DIRTY=1 ./scripts/build-release.sh

set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

if [[ "${ALLOW_DIRTY:-0}" != "1" && -n "$(git status --porcelain)" ]]; then
    echo "error: the worktree is dirty. Commit the changes or set ALLOW_DIRTY=1." >&2
    exit 1
fi

version="${A2DP_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)}"
if [[ -z "$version" ]]; then
    echo "error: could not determine the version." >&2
    exit 1
fi

commit="$(git rev-parse --short=12 HEAD)"
export A2DP_VERSION="$version"
export A2DP_COMMIT="$commit"
if [[ "${RUSTFLAGS:-}" != *crt-static* ]]; then
    export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static"
fi

target="x86_64-pc-windows-msvc"
cargo build --workspace --release --locked --target "$target"

exe="target/$target/release/a2dp-receiver.exe"
if [[ ! -f "$exe" ]]; then
    echo "error: release executable not found: $exe" >&2
    exit 1
fi

dumpbin="$(command -v dumpbin.exe || command -v dumpbin || true)"
if [[ -n "$dumpbin" ]]; then
    dependencies="$("$dumpbin" /DEPENDENTS "$exe")"
    if echo "$dependencies" | grep -Eiq 'VCRUNTIME|MSVCP|ucrtbase'; then
        echo "error: the executable imports the VC runtime." >&2
        exit 1
    fi
    echo "Static CRT: no VC runtime DLL imports."
else
    echo "warning: dumpbin not found; run scripts/build-release.ps1 for full validation." >&2
fi

dist="$repo_root/dist"
name="a2dp-receiver-$version-windows-x64"
out_dir="$dist/$name"
rm -rf "$out_dir"
rm -f "$dist/$name.zip" "$dist/SHA256SUMS.txt"
mkdir -p "$out_dir"

cp "$exe" "$out_dir/a2dp-receiver.exe"
cp LICENSE NOTICE README.md "$out_dir/"

( cd "$out_dir" && sha256sum a2dp-receiver.exe > SHA256SUMS.txt )

if command -v zip >/dev/null 2>&1; then
    ( cd "$dist" && zip -qr "$name.zip" "$name" )
    ( cd "$dist" && sha256sum "$name.zip" "$name/a2dp-receiver.exe" > SHA256SUMS.txt )
else
    ( cd "$dist" && sha256sum "$name/a2dp-receiver.exe" > SHA256SUMS.txt )
fi

echo "Release artifacts:"
echo "  $out_dir"
if [[ -f "$dist/$name.zip" ]]; then
    echo "  $dist/$name.zip"
fi
echo "Publish the ZIP and SHA256SUMS.txt as a GitHub release asset."
