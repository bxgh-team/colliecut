#!/usr/bin/env sh
# CollieCut Zero-Friction Installer (macOS Apple Silicon & Linux x64)
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/johnathonstarkwill-jpg/colliecut/main/scripts/install.sh | sh
#   COLLIECUT_VERSION=v0.2.0 sh install.sh

set -eu

REPO="johnathonstarkwill-jpg/colliecut"
VERSION="${COLLIECUT_VERSION:-latest}"
OS="$(uname -s)"
ARCH="$(uname -m)"

info() { printf '\033[1;35m[CollieCut]\033[0m %s\n' "$*"; }
err()  { printf '\033[1;31m[CollieCut ERROR]\033[0m %s\n' "$*" >&2; exit 1; }

if [ "${VERSION}" = "latest" ]; then
    DOWNLOAD_BASE="https://github.com/${REPO}/releases/latest/download"
else
    DOWNLOAD_BASE="https://github.com/${REPO}/releases/download/${VERSION}"
fi

TMP_DIR="$(mktemp -d)"
cleanup() { rm -rf "${TMP_DIR}"; }
trap cleanup EXIT INT TERM

ensure_bin_link() {
    target_bin="$1"
    if [ -w "/usr/local/bin" ]; then
        ln -sf "${target_bin}" "/usr/local/bin/colliecut"
        LINK_PATH="/usr/local/bin/colliecut"
    else
        mkdir -p "${HOME}/.local/bin"
        ln -sf "${target_bin}" "${HOME}/.local/bin/colliecut"
        LINK_PATH="${HOME}/.local/bin/colliecut"
    fi
}

case "${OS}" in
    Darwin)
        [ "${ARCH}" = "arm64" ] || err "Prebuilt macOS .dmg currently targets Apple Silicon (arm64); detected ${ARCH}. Please build from source."
        DMG_URL="${DOWNLOAD_BASE}/CollieCut-macos-arm64.dmg"
        DMG_FILE="${TMP_DIR}/CollieCut-macos-arm64.dmg"
        MNT_DIR="${TMP_DIR}/mnt"
        mkdir -p "${MNT_DIR}"

        info "Downloading ${DMG_URL} ..."
        curl -fL --progress-bar "${DMG_URL}" -o "${DMG_FILE}"

        info "Mounting DMG & installing CollieCut.app ..."
        hdiutil attach -nobrowse -quiet -mountpoint "${MNT_DIR}" "${DMG_FILE}"
        if [ -w "/Applications" ]; then
            APP_DEST="/Applications/CollieCut.app"
        else
            mkdir -p "${HOME}/Applications"
            APP_DEST="${HOME}/Applications/CollieCut.app"
        fi
        rm -rf "${APP_DEST}"
        cp -R "${MNT_DIR}/CollieCut.app" "${APP_DEST}"
        hdiutil detach -quiet "${MNT_DIR}" || true
        xattr -dr com.apple.quarantine "${APP_DEST}" 2>/dev/null || true

        ensure_bin_link "${APP_DEST}/Contents/MacOS/colliecut"
        info "Installed ${APP_DEST} and linked CLI -> ${LINK_PATH}"
        ;;
    Linux)
        [ "${ARCH}" = "x86_64" ] || err "Prebuilt Linux tarball currently targets x86_64; detected ${ARCH}."
        TAR_URL="${DOWNLOAD_BASE}/CollieCut-linux-x64.tar.gz"
        TAR_FILE="${TMP_DIR}/CollieCut-linux-x64.tar.gz"
        INSTALL_DIR="${HOME}/.local/opt/colliecut"

        info "Downloading ${TAR_URL} ..."
        curl -fL --progress-bar "${TAR_URL}" -o "${TAR_FILE}"
        rm -rf "${INSTALL_DIR}"
        mkdir -p "${INSTALL_DIR}"
        tar -xzf "${TAR_FILE}" -C "${INSTALL_DIR}" --strip-components=1

        if [ -x "${INSTALL_DIR}/colliecut.sh" ]; then
            ensure_bin_link "${INSTALL_DIR}/colliecut.sh"
        else
            ensure_bin_link "${INSTALL_DIR}/colliecut"
        fi
        info "Installed CollieCut to ${INSTALL_DIR} and linked CLI -> ${LINK_PATH}"
        ;;
    *)
        err "Unsupported OS '${OS}'. For Windows x64, download CollieCut-Setup-x64.exe from https://github.com/${REPO}/releases/latest"
        ;;
esac

printf '\n'
info "Ready! Next 3 commands to connect your AI coding agent:"
printf '  colliecut --doctor\n'
printf '  colliecut --install-skills\n'
printf '  colliecut --install-mcp all\n'
printf '  colliecut --setup-tts qwen3   # optional: local SOTA TTS on Apple Silicon\n'
