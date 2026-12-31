#!/usr/bin/env bash
set -euo pipefail

# Build a reproducible static Linux x86_64 (musl) release archive containing
# ONLY the whitelisted application files using a fresh temporary staging directory.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
TARGET="x86_64-unknown-linux-musl"
VERSION="${1:-$(grep -m1 '^version' "$REPO_ROOT/Cargo.toml" | sed -E 's/.*"([^"]+)".*/\1/')}"
OUT_DIR="$REPO_ROOT/target/release-dist"
ARCHIVE="$OUT_DIR/scewin-linux-v${VERSION}-linux-x86_64.tar.gz"

cd "$REPO_ROOT"

if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "$REPO_ROOT/SCEWIN-Linux.desktop"
fi

RUSTFLAGS="-C target-feature=+crt-static" cargo build --release --target "$TARGET"

mkdir -p "$OUT_DIR"
TMP_STAGE="$(mktemp -d)"
trap 'rm -rf "$TMP_STAGE"' EXIT

STAGE_DIR="$TMP_STAGE/scewin-app"
mkdir -p "$STAGE_DIR"

install -m 0755 "$REPO_ROOT/target/$TARGET/release/scewin-linux" "$STAGE_DIR/scewin-linux"
install -m 0755 "$REPO_ROOT/run-scewin.sh" "$STAGE_DIR/run-scewin.sh"
# Adjust staged launcher to invoke the sibling binary directly
sed -i 's|BIN="$SCRIPT_DIR/target/release/scewin-linux"|BIN="$SCRIPT_DIR/scewin-linux"|' "$STAGE_DIR/run-scewin.sh"
install -m 0644 "$REPO_ROOT/SCEWIN-Linux.desktop" "$STAGE_DIR/SCEWIN-Linux.desktop"
install -m 0644 "$REPO_ROOT/LICENSE-MIT" "$STAGE_DIR/LICENSE-MIT"
install -m 0644 "$REPO_ROOT/LICENSE-APACHE" "$STAGE_DIR/LICENSE-APACHE"

tar -czf "$ARCHIVE" -C "$TMP_STAGE" \
    scewin-app/scewin-linux \
    scewin-app/run-scewin.sh \
    scewin-app/SCEWIN-Linux.desktop \
    scewin-app/LICENSE-MIT \
    scewin-app/LICENSE-APACHE

(cd "$OUT_DIR" && sha256sum "$(basename "$ARCHIVE")" > "$(basename "$ARCHIVE").sha256")

echo "Built archive: $ARCHIVE"
tar -tzvf "$ARCHIVE"
