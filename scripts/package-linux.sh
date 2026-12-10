#!/usr/bin/env bash
# CollieCut Linux x64 Self-Contained Tarball Packager
#
# Stages bin/colliecut, bundled LGPL FFmpeg .so* libraries under lib/, a launcher
# wrapper script setting LD_LIBRARY_PATH, icon, .desktop entry, LICENSE, and
# THIRD_PARTY_LICENSES.md into target/dist/CollieCut-linux-x64.tar.gz.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

SKIP_BUILD=0
STRICT_LGPL=0
FFMPEG_LIB_DIR=""

usage() {
    cat <<'EOF'
Usage: package-linux.sh [OPTIONS]

Options:
  --skip-build             Reuse existing target/release/colliecut without running cargo build
  --strict-lgpl            Fail if bundled FFmpeg .so libraries link libx264 or libx265
  --ffmpeg-lib-dir <path>  Optional directory containing LGPL FFmpeg .so* shared libraries
  -h, --help               Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --skip-build)
            SKIP_BUILD=1
            shift
            ;;
        --strict-lgpl)
            STRICT_LGPL=1
            shift
            ;;
        --ffmpeg-lib-dir)
            if [[ $# -lt 2 ]]; then
                echo "ERROR: --ffmpeg-lib-dir requires a path argument." >&2
                exit 2
            fi
            FFMPEG_LIB_DIR="$2"
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "ERROR: Unknown option: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

# 1. Always audit runtime sources for LGPL compliance first
"${SCRIPT_DIR}/verify-lgpl.sh" --source-only

# 2. Build release binary unless --skip-build
BIN_PATH="${REPO_ROOT}/target/release/colliecut"
if [[ "${SKIP_BUILD}" -eq 0 ]]; then
    echo "==> Building release binary (colliecut)..."
    (cd "${REPO_ROOT}" && cargo build --release -p app-egui --bin colliecut)
fi

if [[ ! -x "${BIN_PATH}" ]]; then
    echo "ERROR: Release binary not found or not executable at ${BIN_PATH}" >&2
    exit 1
fi

DIST_DIR="${REPO_ROOT}/target/dist"
STAGE_NAME="CollieCut-linux-x64"
STAGE_DIR="${DIST_DIR}/${STAGE_NAME}"
TAR_PATH="${DIST_DIR}/${STAGE_NAME}.tar.gz"

echo "==> Staging ${STAGE_DIR}..."
rm -rf "${STAGE_DIR}"
mkdir -p \
    "${STAGE_DIR}/bin" \
    "${STAGE_DIR}/lib" \
    "${STAGE_DIR}/share/applications" \
    "${STAGE_DIR}/share/icons/hicolor/256x256/apps"

cp "${BIN_PATH}" "${STAGE_DIR}/bin/colliecut"
chmod 755 "${STAGE_DIR}/bin/colliecut"

# Launcher wrapper script that prefers bundled LGPL FFmpeg libraries.
# When invoked from a desktop launcher with a single positional file path (%f),
# forward it via `--project`; when invoked with no args or CLI flags, pass "$@" verbatim.
cat > "${STAGE_DIR}/colliecut" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export LD_LIBRARY_PATH="${DIR}/lib${LD_LIBRARY_PATH:+:${LD_LIBRARY_PATH}}"
if [[ $# -eq 1 && "$1" != -* ]]; then
    exec "${DIR}/bin/colliecut" --project "$1"
else
    exec "${DIR}/bin/colliecut" "$@"
fi
EOF
chmod 755 "${STAGE_DIR}/colliecut"

# Icons, desktop entry, and legal docs
cp "${REPO_ROOT}/assets/colliecut-icon.png" "${STAGE_DIR}/colliecut.png"
cp "${REPO_ROOT}/assets/colliecut-icon.png" "${STAGE_DIR}/share/icons/hicolor/256x256/apps/colliecut.png"
cp "${REPO_ROOT}/packaging/linux/colliecut.desktop" "${STAGE_DIR}/colliecut.desktop"
cp "${REPO_ROOT}/packaging/linux/colliecut.desktop" "${STAGE_DIR}/share/applications/colliecut.desktop"
cp "${REPO_ROOT}/LICENSE" "${STAGE_DIR}/LICENSE"
cp "${REPO_ROOT}/THIRD_PARTY_LICENSES.md" "${STAGE_DIR}/THIRD_PARTY_LICENSES.md"
cp "${REPO_ROOT}/README.md" "${STAGE_DIR}/README.md"
if [[ -d "${REPO_ROOT}/plugins" ]]; then
    cp -R "${REPO_ROOT}/plugins" "${STAGE_DIR}/plugins"
fi

# Bundle FFmpeg shared libraries (and libopenh264 if linked)
copy_so_with_soname() {
    local so_path="$1"
    if [[ ! -e "${so_path}" ]]; then
        return 0
    fi
    local real_so
    real_so="$(realpath "${so_path}")"
    local link_name
    link_name="$(basename "${so_path}")"
    local real_name
    real_name="$(basename "${real_so}")"

    if [[ ! -e "${STAGE_DIR}/lib/${real_name}" ]]; then
        cp -L "${real_so}" "${STAGE_DIR}/lib/${real_name}"
        chmod 755 "${STAGE_DIR}/lib/${real_name}"
    fi
    if [[ "${link_name}" != "${real_name}" && ! -e "${STAGE_DIR}/lib/${link_name}" ]]; then
        ln -s "${real_name}" "${STAGE_DIR}/lib/${link_name}"
    fi
}

echo "==> Bundling FFmpeg shared libraries into lib/..."
if [[ -n "${FFMPEG_LIB_DIR}" ]]; then
    if [[ ! -d "${FFMPEG_LIB_DIR}" ]]; then
        echo "ERROR: --ffmpeg-lib-dir does not exist: ${FFMPEG_LIB_DIR}" >&2
        exit 1
    fi
    while IFS= read -r so_file; do
        copy_so_with_soname "${so_file}"
    done < <(find "${FFMPEG_LIB_DIR}" -maxdepth 1 \( -name 'libav*.so*' -o -name 'libsw*.so*' -o -name 'libopenh264.so*' \) | sort)
elif command -v ldd >/dev/null 2>&1; then
    while IFS= read -r so_path; do
        [[ -z "${so_path}" ]] && continue
        copy_so_with_soname "${so_path}"
    done < <(
        ldd "${BIN_PATH}" \
            | awk '/=>/ { print $3 }' \
            | grep -E '/(libavcodec|libavformat|libavutil|libavfilter|libavdevice|libswscale|libswresample|libopenh264)\.so' \
            | sort -u || true
    )
fi

lib_count="$(find "${STAGE_DIR}/lib" -maxdepth 1 -type f -name '*.so*' | wc -l | tr -d ' ')"
echo "==> Bundled ${lib_count} shared library file(s) in lib/."

# Check LGPL compliance on staged binaries/libraries
gpl_hits="$(find "${STAGE_DIR}/lib" -maxdepth 1 \( -iname '*libx264*' -o -iname '*libx265*' \) || true)"
if [[ -z "${gpl_hits}" && -x "${SCRIPT_DIR}/verify-lgpl.sh" ]]; then
    if [[ "${STRICT_LGPL}" -eq 1 ]]; then
        "${SCRIPT_DIR}/verify-lgpl.sh" --binary "${STAGE_DIR}"
    else
        if ! "${SCRIPT_DIR}/verify-lgpl.sh" --binary "${STAGE_DIR}" 2>/dev/null; then
            echo "WARNING: Linked FFmpeg appears to depend on libx264/libx265. Use a strict-LGPL FFmpeg and --strict-lgpl for releases." >&2
        fi
    fi
elif [[ -n "${gpl_hits}" ]]; then
    if [[ "${STRICT_LGPL}" -eq 1 ]]; then
        echo "ERROR: --strict-lgpl failed! Forbidden GPL libraries found in ${STAGE_DIR}/lib:" >&2
        printf '%s\n' "${gpl_hits}" >&2
        exit 1
    else
        echo "WARNING: GPL libraries found in ${STAGE_DIR}/lib; pass a strict-LGPL FFmpeg for release builds." >&2
    fi
fi

# Package tarball
rm -f "${TAR_PATH}"
echo "==> Creating tarball at ${TAR_PATH}..."
tar -C "${DIST_DIR}" -czf "${TAR_PATH}" "${STAGE_NAME}"

tar_size="$(du -sh "${TAR_PATH}" | awk '{print $1}')"
echo "==> Ready: ${TAR_PATH} (${tar_size})"
