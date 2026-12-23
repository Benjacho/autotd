#!/usr/bin/env sh
# One-line installer for autotd (`td`) on macOS and Linux.
# Usage: curl -fsSL https://raw.githubusercontent.com/Benjacho/autotd/main/install.sh | sh
set -eu

REPO="Benjacho/autotd"
INSTALL_DIR="${TD_INSTALL_DIR:-$HOME/.local/bin}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
  Darwin)
    case "$ARCH" in
      arm64|aarch64) TARGET="aarch64-apple-darwin" ;;
      x86_64)        TARGET="x86_64-apple-darwin" ;;
      *) echo "Unsupported macOS architecture: $ARCH" >&2; exit 1 ;;
    esac
    ;;
  Linux)
    case "$ARCH" in
      x86_64|amd64)  TARGET="x86_64-unknown-linux-gnu" ;;
      *) echo "Unsupported Linux architecture: $ARCH (install with: cargo install --git https://github.com/$REPO)" >&2; exit 1 ;;
    esac
    ;;
  *)
    echo "Unsupported OS: $OS (on Windows use install.ps1)" >&2
    exit 1
    ;;
esac

ASSET="td-${TARGET}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/latest/download"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

echo "Downloading ${ASSET}..."
curl -fsSL "${BASE_URL}/${ASSET}" -o "${TMP}/${ASSET}"

if curl -fsSL "${BASE_URL}/checksums.txt" -o "${TMP}/checksums.txt" 2>/dev/null; then
  EXPECTED="$(awk -v f="$ASSET" '{gsub(/^(\*|\.\/)/, "", $2); if ($2 == f) print $1}' "${TMP}/checksums.txt")"
  if [ -n "$EXPECTED" ]; then
    if command -v shasum >/dev/null 2>&1; then
      ACTUAL="$(shasum -a 256 "${TMP}/${ASSET}" | awk '{print $1}')"
    elif command -v sha256sum >/dev/null 2>&1; then
      ACTUAL="$(sha256sum "${TMP}/${ASSET}" | awk '{print $1}')"
    else
      ACTUAL="$EXPECTED"
    fi
    if [ "$ACTUAL" != "$EXPECTED" ]; then
      echo "SHA-256 verification failed for ${ASSET}!" >&2
      exit 1
    fi
    echo "Verified SHA-256 checksum."
  fi
fi

tar -xzf "${TMP}/${ASSET}" -C "$TMP"
mkdir -p "$INSTALL_DIR"
mv "${TMP}/td" "${INSTALL_DIR}/td"
chmod +x "${INSTALL_DIR}/td"

echo "Installed td to ${INSTALL_DIR}/td"
case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *)
    echo ""
    echo "Add ${INSTALL_DIR} to your PATH:"
    echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
    ;;
esac
echo ""
echo "Next: run \`td init\` to configure Jira, GitHub DORA, and AI memory."
