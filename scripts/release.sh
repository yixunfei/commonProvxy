#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RELEASE_ROOT="$ROOT_DIR/releases"
TIMESTAMP="$(date +%Y%m%d-%H%M%S)"
STAGING="$RELEASE_ROOT/$TIMESTAMP"
ARCHIVE="$RELEASE_ROOT/commonproxy-$TIMESTAMP.tar.gz"

mkdir -p "$STAGING"

cd "$ROOT_DIR"
echo "[1/5] Install deps"
npm ci

echo "[2/5] Build frontend"
npm run build

echo "[3/5] Run Rust tests"
(cd "$ROOT_DIR/src-tauri" && cargo test --quiet)

echo "[4/5] Build tauri bundle"
npm run tauri:build

echo "[5/5] Collect artifacts"
BUNDLE_DIR="$ROOT_DIR/src-tauri/target/release/bundle"
EXE_PATH="$ROOT_DIR/src-tauri/target/release/common_proxy.exe"
if [ -d "$BUNDLE_DIR" ]; then
  cp -R "$BUNDLE_DIR/"* "$STAGING/"
elif [ -f "$EXE_PATH" ]; then
  echo "Bundle output not found, fallback to raw executable package."
  cp "$EXE_PATH" "$STAGING/"
  if [ -d "$ROOT_DIR/dist" ]; then
    cp -R "$ROOT_DIR/dist" "$STAGING/"
  fi
else
  echo "No release artifact found. Checked: $BUNDLE_DIR and $EXE_PATH" >&2
  exit 1
fi
tar -czf "$ARCHIVE" -C "$STAGING" .

echo "Release ready:"
echo "  staging: $STAGING"
echo "  archive: $ARCHIVE"
