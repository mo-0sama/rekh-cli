#!/bin/sh
set -eu

# GitHub "owner/name" that publishes the release assets. There is deliberately no default:
# this script runs the downloaded binary, so it must only ever fetch from a repo you chose.
REPO="${REPO:-}"
if [ -z "${REPO}" ]; then
  echo "Error: set REPO to the GitHub repository that hosts the releases, e.g. REPO=owner/scout" >&2
  exit 1
fi
INSTALL_DIR="${INSTALL_DIR:-/usr/local/bin}"

# Detect OS
OS_RAW="$(uname -s)"
case "${OS_RAW}" in
  Linux)
    OS="unknown-linux-gnu"
    ;;
  Darwin)
    OS="apple-darwin"
    ;;
  MINGW* | MSYS* | CYGWIN*)
    echo "Error: Windows is not supported yet (the scout daemon needs a non-Unix-socket transport)." >&2
    exit 1
    ;;
  *)
    echo "Error: Unsupported operating system: ${OS_RAW}" >&2
    exit 1
    ;;
esac

# Detect Architecture
ARCH_RAW="$(uname -m)"
case "${ARCH_RAW}" in
  x86_64 | amd64)
    ARCH="x86_64"
    ;;
  arm64 | aarch64)
    ARCH="aarch64"
    ;;
  *)
    echo "Error: Unsupported CPU architecture: ${ARCH_RAW}" >&2
    exit 1
    ;;
esac

TARGET="${ARCH}-${OS}"

# Resolve version
if [ -z "${VERSION:-}" ]; then
  echo "Finding latest release for ${REPO}..."
  LATEST_URL="https://api.github.com/repos/${REPO}/releases/latest"
  if command -v curl >/dev/null 2>&1; then
    VERSION="$(curl -sSL -H "Accept: application/vnd.github.v3+json" "${LATEST_URL}" | grep '"tag_name":' | sed -E 's/.*"([^"]+)".*/\1/')"
  elif command -v wget >/dev/null 2>&1; then
    VERSION="$(wget -qO- --header="Accept: application/vnd.github.v3+json" "${LATEST_URL}" | grep '"tag_name":' | sed -E 's/.*"([^"]+)".*/\1/')"
  else
    echo "Error: curl or wget is required to download scout" >&2
    exit 1
  fi

  if [ -z "${VERSION}" ]; then
    echo "Error: Unable to determine latest version for ${REPO}" >&2
    exit 1
  fi
fi

ARCHIVE_NAME="scout-${VERSION}-${TARGET}"
ARCHIVE_FILE="${ARCHIVE_NAME}.tar.gz"
BINARY_NAME="scout"

BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
DOWNLOAD_URL="${BASE_URL}/${ARCHIVE_FILE}"
CHECKSUM_URL="${DOWNLOAD_URL}.sha256"

TMP_DIR="$(mktemp -d 2>/dev/null || mktemp -d -t 'scout')"
cleanup() {
  rm -rf "${TMP_DIR}"
}
trap cleanup EXIT INT TERM

echo "Downloading ${ARCHIVE_FILE}..."
if command -v curl >/dev/null 2>&1; then
  curl -fsSL "${DOWNLOAD_URL}" -o "${TMP_DIR}/${ARCHIVE_FILE}"
  curl -fsSL "${CHECKSUM_URL}" -o "${TMP_DIR}/${ARCHIVE_FILE}.sha256"
elif command -v wget >/dev/null 2>&1; then
  wget -qO "${TMP_DIR}/${ARCHIVE_FILE}" "${DOWNLOAD_URL}"
  wget -qO "${TMP_DIR}/${ARCHIVE_FILE}.sha256" "${CHECKSUM_URL}"
fi

echo "Verifying checksum..."
cd "${TMP_DIR}"
if command -v sha256sum >/dev/null 2>&1; then
  sha256sum -c "${ARCHIVE_FILE}.sha256"
elif command -v shasum >/dev/null 2>&1; then
  shasum -a 256 -c "${ARCHIVE_FILE}.sha256"
else
  echo "Warning: sha256sum and shasum not found, skipping checksum verification" >&2
fi

echo "Extracting ${BINARY_NAME}..."
tar -xzf "${ARCHIVE_FILE}"

if [ ! -w "${INSTALL_DIR}" ]; then
  echo "Target directory ${INSTALL_DIR} requires elevated permissions."
  SUDO="sudo"
else
  SUDO=""
fi

EXTRACTED_BIN="$(find . -type f -name "${BINARY_NAME}" | head -n 1)"
if [ -z "${EXTRACTED_BIN}" ]; then
  echo "Error: Binary ${BINARY_NAME} not found in archive" >&2
  exit 1
fi

chmod +x "${EXTRACTED_BIN}"
${SUDO} mkdir -p "${INSTALL_DIR}"
${SUDO} mv "${EXTRACTED_BIN}" "${INSTALL_DIR}/${BINARY_NAME}"

echo "Successfully installed ${BINARY_NAME} to ${INSTALL_DIR}/${BINARY_NAME}"

