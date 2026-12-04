#!/usr/bin/env bash
set -euo pipefail

# Stages external binaries (`uv` for aarch64-apple-darwin) and a clean copy of
# `ingest-worker/` sources for Tauri DMG bundling.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="$ROOT_DIR/app/src-tauri/binaries"
RES_DIR="$ROOT_DIR/app/src-tauri/resources/ingest-worker"
UV_DEST="$BIN_DIR/uv-aarch64-apple-darwin"
UV_VERSION="${MASHEDUP_UV_VERSION:-0.12.19}"

mkdir -p "$BIN_DIR"

# 1. Stage Apple Silicon `uv` sidecar binary
if [[ -x "$UV_DEST" ]] && file "$UV_DEST" | grep -q "arm64"; then
  echo "Using existing staged uv binary: $UV_DEST"
else
  LOCAL_UV=""
  for cand in "$(command -v uv 2>/dev/null || true)" "$HOME/.local/bin/uv" "/opt/homebrew/bin/uv" "/usr/local/bin/uv"; do
    if [[ -n "$cand" && -x "$cand" ]] && file "$cand" | grep -q "arm64"; then
      LOCAL_UV="$cand"
      break
    fi
  done

  if [[ -n "$LOCAL_UV" && "${MASHEDUP_DOWNLOAD_UV:-0}" != "1" ]]; then
    echo "Copying local arm64 uv binary from $LOCAL_UV -> $UV_DEST"
    cp "$LOCAL_UV" "$UV_DEST"
    chmod +x "$UV_DEST"
  else
    TMP_DIR="$(mktemp -d)"
    trap 'rm -rf "$TMP_DIR"' EXIT
    UV_URL="https://github.com/astral-sh/uv/releases/download/${UV_VERSION}/uv-aarch64-apple-darwin.tar.gz"
    echo "Downloading uv ${UV_VERSION} (aarch64-apple-darwin) from ${UV_URL}..."
    curl -fsSL "$UV_URL" -o "$TMP_DIR/uv.tar.gz"
    tar -xzf "$TMP_DIR/uv.tar.gz" -C "$TMP_DIR"
    cp "$TMP_DIR/uv-aarch64-apple-darwin/uv" "$UV_DEST"
    chmod +x "$UV_DEST"
  fi
fi

# 2. Stage clean `ingest-worker/` package (excluding .venv, caches, and tests)
echo "Staging ingest-worker sources into $RES_DIR..."
rm -rf "$RES_DIR"
mkdir -p "$RES_DIR"
cp "$ROOT_DIR/ingest-worker/pyproject.toml" "$RES_DIR/"
cp "$ROOT_DIR/ingest-worker/uv.lock" "$RES_DIR/"
cp "$ROOT_DIR/ingest-worker/README.md" "$RES_DIR/"
rsync -a \
  --exclude='__pycache__' \
  --exclude='*.pyc' \
  --exclude='.DS_Store' \
  "$ROOT_DIR/ingest-worker/src/" "$RES_DIR/src/"

echo "Staged DMG resources:"
ls -lh "$UV_DEST"
du -sh "$RES_DIR"
