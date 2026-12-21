#!/usr/bin/env bash
# CollieCut Self-Contained macOS .app + .dmg Packager
#
# Creates target/dist/CollieCut.app with all non-system dylibs recursively bundled
# into Contents/Frameworks/, rewritten via install_name_tool to
# @executable_path/../Frameworks/<name>, ad-hoc signed, and verified to have zero
# /opt/homebrew/ or /usr/local/ references.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

SKIP_BUILD=0
NO_DMG=0
STRICT_LGPL=0

usage() {
    cat <<'EOF'
Usage: package-macos.sh [OPTIONS]

Options:
  --skip-build    Reuse existing target/release/colliecut without running cargo build
  --no-dmg        Only produce target/dist/CollieCut.app (skip .dmg creation)
  --strict-lgpl   Fail if bundled FFmpeg dylibs link libx264 or libx265
  -h, --help      Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --skip-build)
            SKIP_BUILD=1
            shift
            ;;
        --no-dmg)
            NO_DMG=1
            shift
            ;;
        --strict-lgpl)
            STRICT_LGPL=1
            shift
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

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "ERROR: package-macos.sh must be run on macOS." >&2
    exit 1
fi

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

ICNS_PATH="${REPO_ROOT}/assets/colliecut.icns"
if [[ ! -f "${ICNS_PATH}" ]]; then
    echo "ERROR: App icon not found at ${ICNS_PATH}" >&2
    exit 1
fi

DIST_DIR="${REPO_ROOT}/target/dist"
APP_BUNDLE="${DIST_DIR}/CollieCut.app"
CONTENTS_DIR="${APP_BUNDLE}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"
FRAMEWORKS_DIR="${CONTENTS_DIR}/Frameworks"

echo "==> Assembling ${APP_BUNDLE}..."
rm -rf "${APP_BUNDLE}"
mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}" "${FRAMEWORKS_DIR}"

cp "${BIN_PATH}" "${MACOS_DIR}/colliecut"
chmod 755 "${MACOS_DIR}/colliecut"

cp "${ICNS_PATH}" "${RESOURCES_DIR}/colliecut.icns"
cp "${REPO_ROOT}/LICENSE" "${RESOURCES_DIR}/LICENSE"
cp "${REPO_ROOT}/THIRD_PARTY_LICENSES.md" "${RESOURCES_DIR}/THIRD_PARTY_LICENSES.md"
if [[ -d "${REPO_ROOT}/skills" ]]; then
    cp -R "${REPO_ROOT}/skills" "${RESOURCES_DIR}/skills"
fi
if [[ -d "${REPO_ROOT}/examples" ]]; then
    cp -R "${REPO_ROOT}/examples" "${RESOURCES_DIR}/examples"
fi
if [[ -d "${REPO_ROOT}/plugins" ]]; then
    cp -R "${REPO_ROOT}/plugins" "${RESOURCES_DIR}/plugins"
fi

cat > "${CONTENTS_DIR}/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>CollieCut</string>
    <key>CFBundleDisplayName</key>
    <string>CollieCut</string>
    <key>CFBundleIdentifier</key>
    <string>dev.colliecut.app</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleExecutable</key>
    <string>colliecut</string>
    <key>CFBundleIconFile</key>
    <string>colliecut.icns</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSMicrophoneUsageDescription</key>
    <string>CollieCut needs microphone access to record voiceovers onto your timeline.</string>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key>
            <string>CollieCut Project</string>
            <key>CFBundleTypeRole</key>
            <string>Editor</string>
            <key>LSHandlerRank</key>
            <string>Alternate</string>
            <key>CFBundleTypeIconFile</key>
            <string>colliecut.icns</string>
            <key>CFBundleTypeExtensions</key>
            <array>
                <string>ccut.json</string>
                <string>json</string>
            </array>
            <key>LSItemContentTypes</key>
            <array>
                <string>dev.colliecut.project</string>
                <string>public.json</string>
            </array>
        </dict>
    </array>
    <key>UTExportedTypeDeclarations</key>
    <array>
        <dict>
            <key>UTTypeIdentifier</key>
            <string>dev.colliecut.project</string>
            <key>UTTypeDescription</key>
            <string>CollieCut Project</string>
            <key>UTTypeConformsTo</key>
            <array>
                <string>public.json</string>
            </array>
            <key>UTTypeTagSpecification</key>
            <dict>
                <key>public.filename-extension</key>
                <array>
                    <string>ccut.json</string>
                </array>
            </dict>
        </dict>
    </array>
</dict>
</plist>
EOF

# Use the packaged CLI version for both Finder and macOS bundle metadata.
APP_VERSION="$("${BIN_PATH}" --version | awk '{print $2}')"
if [[ ! "${APP_VERSION}" =~ ^[0-9]+[.][0-9]+[.][0-9]+$ ]]; then
    echo "Invalid CollieCut release version: ${APP_VERSION}" >&2
    exit 1
fi
for key in CFBundleVersion CFBundleShortVersionString; do
    plutil -insert "${key}" -string "${APP_VERSION}" "${CONTENTS_DIR}/Info.plist"
done

# 3. Recursively bundle non-system dylibs & rewrite install names
TMP_WORK="$(mktemp -d)"
trap 'rm -rf "${TMP_WORK}"' EXIT

REALPATH_MAP="${TMP_WORK}/realpath_map.tsv"
QUEUE_FILE="${TMP_WORK}/queue.tsv"
PROCESSED_FILE="${TMP_WORK}/processed.txt"
touch "${REALPATH_MAP}" "${QUEUE_FILE}" "${PROCESSED_FILE}"

list_deps() {
    otool -L "$1" | tail -n +2 | sed -E 's/^[[:space:]]+//; s/ \(compatibility version .*$//'
}

list_rpaths() {
    otool -l "$1" | awk '
        $1 == "cmd" && $2 == "LC_RPATH" { in_rpath = 1; next }
        in_rpath && $1 == "path" {
            sub(/^[[:space:]]*path[[:space:]]+/, "")
            sub(/[[:space:]]+\(offset[[:space:]].*$/, "")
            print
            in_rpath = 0
        }
    '
}

lookup_canonical_name() {
    local real_key="$1"
    awk -F '\t' -v k="${real_key}" '$1 == k { print $2; exit }' "${REALPATH_MAP}"
}

resolve_dep() {
    local dep="$1"
    local orig_owner="$2"
    local owner_dir
    owner_dir="$(dirname "${orig_owner}")"
    local owner_real_dir
    owner_real_dir="$(dirname "$(realpath "${orig_owner}")")"

    if [[ "${dep}" == /* ]]; then
        if [[ -e "${dep}" ]]; then
            printf '%s\n' "${dep}"
            return 0
        fi
    elif [[ "${dep}" == @loader_path/* ]]; then
        local rel="${dep#@loader_path/}"
        local candidate
        for candidate in "${owner_dir}/${rel}" "${owner_real_dir}/${rel}"; do
            if [[ -e "${candidate}" ]]; then
                printf '%s\n' "${candidate}"
                return 0
            fi
        done
    elif [[ "${dep}" == @rpath/* ]]; then
        local rel="${dep#@rpath/}"
        local rp
        while IFS= read -r rp; do
            [[ -z "${rp}" ]] && continue
            local expanded="${rp}"
            if [[ "${expanded}" == @loader_path* ]]; then
                local suffix="${expanded#@loader_path}"
                if [[ -e "${owner_dir}${suffix}/${rel}" ]]; then
                    printf '%s\n' "${owner_dir}${suffix}/${rel}"
                    return 0
                fi
                if [[ -e "${owner_real_dir}${suffix}/${rel}" ]]; then
                    printf '%s\n' "${owner_real_dir}${suffix}/${rel}"
                    return 0
                fi
            elif [[ -e "${expanded}/${rel}" ]]; then
                printf '%s\n' "${expanded}/${rel}"
                return 0
            fi
        done < <(list_rpaths "${orig_owner}")

        local search_dir
        for search_dir in "${owner_dir}" "${owner_real_dir}" "${FFMPEG_DIR:-}/lib" "/opt/homebrew/lib" "/usr/local/lib"; do
            if [[ -n "${search_dir}" && -e "${search_dir}/${rel}" ]]; then
                printf '%s\n' "${search_dir}/${rel}"
                return 0
            fi
        done
    fi

    echo "ERROR: Could not resolve dynamic dependency '${dep}' referenced by '${orig_owner}'" >&2
    return 1
}

echo "==> Bundling dynamic libraries into Contents/Frameworks/..."
printf '%s\t%s\n' "${MACOS_DIR}/colliecut" "${BIN_PATH}" >> "${QUEUE_FILE}"

queue_line=1
while true; do
    entry="$(sed -n "${queue_line}p" "${QUEUE_FILE}")"
    if [[ -z "${entry}" ]]; then
        break
    fi
    queue_line=$((queue_line + 1))

    bundle_file="${entry%%$'\t'*}"
    orig_file="${entry#*$'\t'}"

    if grep -Fxq -- "${bundle_file}" "${PROCESSED_FILE}"; then
        continue
    fi
    printf '%s\n' "${bundle_file}" >> "${PROCESSED_FILE}"

    self_id="$(otool -D "${orig_file}" | tail -n +2 | sed -E 's/^[[:space:]]+//' || true)"

    while IFS= read -r dep; do
        [[ -z "${dep}" ]] && continue
        if [[ -n "${self_id}" && "${dep}" == "${self_id}" ]]; then
            continue
        fi
        case "${dep}" in
            /System/Library/*|/usr/lib/*|@executable_path/*)
                continue
                ;;
        esac

        resolved="$(resolve_dep "${dep}" "${orig_file}")"
        real_dep="$(realpath "${resolved}")"
        canonical_name="$(lookup_canonical_name "${real_dep}")"

        if [[ -z "${canonical_name}" ]]; then
            canonical_name="$(basename "${dep}")"
            if [[ -e "${FRAMEWORKS_DIR}/${canonical_name}" ]]; then
                canonical_name="$(basename "${real_dep}")"
            fi
            cp -L "${real_dep}" "${FRAMEWORKS_DIR}/${canonical_name}"
            chmod u+w "${FRAMEWORKS_DIR}/${canonical_name}"
            printf '%s\t%s\n' "${real_dep}" "${canonical_name}" >> "${REALPATH_MAP}"
            install_name_tool -id "@executable_path/../Frameworks/${canonical_name}" "${FRAMEWORKS_DIR}/${canonical_name}" 2>/dev/null
            printf '%s\t%s\n' "${FRAMEWORKS_DIR}/${canonical_name}" "${resolved}" >> "${QUEUE_FILE}"
        fi

        install_name_tool -change "${dep}" "@executable_path/../Frameworks/${canonical_name}" "${bundle_file}" 2>/dev/null
    done < <(list_deps "${orig_file}")

    # Strip external Homebrew/usr-local LC_RPATH entries so no host paths remain
    while IFS= read -r rp; do
        [[ -z "${rp}" ]] && continue
        case "${rp}" in
            /opt/homebrew/*|/usr/local/*)
                install_name_tool -delete_rpath "${rp}" "${bundle_file}" 2>/dev/null || true
                ;;
        esac
    done < <(list_rpaths "${bundle_file}")
done

# Ensure @executable_path/../Frameworks rpath exists on main executable
if ! list_rpaths "${MACOS_DIR}/colliecut" | grep -Fxq -- "@executable_path/../Frameworks"; then
    install_name_tool -add_rpath "@executable_path/../Frameworks" "${MACOS_DIR}/colliecut" 2>/dev/null
fi

bundled_count="$(find "${FRAMEWORKS_DIR}" -maxdepth 1 -type f -name '*.dylib' | wc -l | tr -d ' ')"
echo "==> Bundled ${bundled_count} unique dynamic libraries into Contents/Frameworks/."

# 4. LGPL check on bundled dylibs
gpl_libs="$(find "${FRAMEWORKS_DIR}" -maxdepth 1 -type f \( -iname '*libx264*' -o -iname '*libx265*' \) | sort || true)"
if [[ -n "${gpl_libs}" ]]; then
    if [[ "${STRICT_LGPL}" -eq 1 ]]; then
        echo "ERROR: --strict-lgpl failed! Bundled FFmpeg pulls in GPL libraries:" >&2
        printf '%s\n' "${gpl_libs}" >&2
        exit 1
    else
        echo "WARNING: Local dev FFmpeg (e.g. Homebrew) linked GPL libraries into this bundle:" >&2
        while IFS= read -r lib; do
            [[ -n "${lib}" ]] && printf '  %s\n' "${lib}" >&2
        done <<< "${gpl_libs}"
        echo "WARNING: For public/release distribution, build against a strict-LGPL FFmpeg" >&2
        echo "         (--disable-gpl --disable-nonfree --enable-shared) and pass --strict-lgpl." >&2
    fi
else
    echo "[OK] Bundled Frameworks contain zero libx264/libx265 libraries."
fi

# 5. Ad-hoc codesign every bundled dylib and the .app bundle
echo "==> Ad-hoc signing ${APP_BUNDLE}..."
while IFS= read -r dylib; do
    codesign --force --sign - "${dylib}" 2>/dev/null
done < <(find "${FRAMEWORKS_DIR}" -maxdepth 1 -type f -name '*.dylib' | sort)
codesign --force --deep --sign - "${APP_BUNDLE}" 2>/dev/null
codesign --verify --deep --strict "${APP_BUNDLE}"
echo "[OK] codesign --verify --deep --strict passed."

# 6. Post-package self-check: zero /opt/homebrew/ or /usr/local/ references anywhere
echo "==> Running post-package otool -L self-check..."
bad_refs=""
while IFS= read -r macho; do
    hits="$(otool -L "${macho}" | tail -n +2 | grep -E '(/opt/homebrew/|/usr/local/|@rpath/|@loader_path/)' || true)"
    if [[ -n "${hits}" ]]; then
        bad_refs+="${macho}:"$'\n'"${hits}"$'\n'
    fi
done < <(
    printf '%s\n' "${MACOS_DIR}/colliecut"
    find "${FRAMEWORKS_DIR}" -maxdepth 1 -type f -name '*.dylib' | sort
)

if [[ -n "${bad_refs}" ]]; then
    echo "ERROR: Post-package self-check FAILED! External/unresolved dylib references remain:" >&2
    printf '%s' "${bad_refs}" >&2
    exit 1
fi
echo "[OK] Post-package otool -L check passed: 0 references to /opt/homebrew/, /usr/local/, @rpath/, or @loader_path/."

app_size="$(du -sh "${APP_BUNDLE}" | awk '{print $1}')"
echo "==> Ready: ${APP_BUNDLE} (${app_size})"

# 7. Optional .dmg creation
if [[ "${NO_DMG}" -eq 0 ]]; then
    ARCH="$(uname -m)"
    DMG_PATH="${DIST_DIR}/CollieCut-macos-${ARCH}.dmg"
    DMG_STAGE="${TMP_WORK}/dmg-stage"
    mkdir -p "${DMG_STAGE}"
    cp -R "${APP_BUNDLE}" "${DMG_STAGE}/CollieCut.app"
    ln -s /Applications "${DMG_STAGE}/Applications"
    # Keep the app on the left and Applications on the right, including on headless CI.
    cp "${REPO_ROOT}/packaging/macos/finder_layout.dsstore" "${DMG_STAGE}/.DS_Store"

    echo "==> Creating DMG at ${DMG_PATH}..."
    rm -f "${DMG_PATH}"
    hdiutil create \
        -volname "CollieCut ${APP_VERSION}" \
        -srcfolder "${DMG_STAGE}" \
        -ov \
        -format UDZO \
        "${DMG_PATH}"
    dmg_size="$(du -sh "${DMG_PATH}" | awk '{print $1}')"
    echo "==> Ready: ${DMG_PATH} (${dmg_size})"
fi
