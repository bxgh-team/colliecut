#!/usr/bin/env bash
# CollieCut Automated LGPL-2.1+ Compliance Verifier (macOS & Linux)
#
# Checks:
#   1. Runtime Rust sources under crates/ (excluding tests/, #[cfg(test)] blocks,
#      comments, and the FORBIDDEN_GPL_ENCODERS blocklist constant) contain zero
#      references to libx264, libx264rgb, libx265, --enable-gpl, or --enable-nonfree.
#   2. Optional --ffmpeg <path>: inspects `ffmpeg -hide_banner -buildconf` to ensure
#      no GPL/nonfree flags or libx264/libx265 encoders are compiled in.
#   3. Optional --binary <path>: inspects dynamic library links (`otool -L` on macOS,
#      `ldd` on Linux) on a binary, shared library, or .app/dist directory to ensure
#      zero libx264 / libx265 dependencies.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

SOURCE_ONLY=0
SOURCE_DIR="${REPO_ROOT}/crates"
FFMPEG_PATH=""
BINARY_PATHS=()

usage() {
    cat <<'EOF'
Usage: verify-lgpl.sh [OPTIONS]

Options:
  --source-only         Only audit runtime Rust sources under crates/
  --source-dir <path>   Override source directory to audit (default: crates/)
  --binary <path>       Verify dynamic linkage of a binary, dylib/so, or .app/directory (repeatable)
  --ffmpeg <path>       Verify `ffmpeg -hide_banner -buildconf` contains no GPL/nonfree flags
  -h, --help            Show this help message

With no options, runs the runtime source audit (--source-only behavior).
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --source-only)
            SOURCE_ONLY=1
            shift
            ;;
        --source-dir)
            if [[ $# -lt 2 ]]; then
                echo "ERROR: --source-dir requires a path argument." >&2
                exit 2
            fi
            SOURCE_DIR="$2"
            shift 2
            ;;
        --binary)
            if [[ $# -lt 2 ]]; then
                echo "ERROR: --binary requires a path argument." >&2
                exit 2
            fi
            BINARY_PATHS+=("$2")
            shift 2
            ;;
        --ffmpeg)
            if [[ $# -lt 2 ]]; then
                echo "ERROR: --ffmpeg requires a path argument." >&2
                exit 2
            fi
            FFMPEG_PATH="$2"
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

check_runtime_sources() {
    local crates_dir="${SOURCE_DIR}"
    if [[ ! -d "${crates_dir}" ]]; then
        echo "ERROR: Source directory not found at ${crates_dir}" >&2
        exit 1
    fi

    local file_count=0
    local violations=""

    while IFS= read -r rs_file; do
        file_count=$((file_count + 1))
        local rel_path="${rs_file#"${REPO_ROOT}/"}"
        local file_hits
        file_hits="$(awk -v fname="${rel_path}" '
            BEGIN {
                in_block_comment = 0
                pending_cfg_test = 0
                cfg_is_block = 0
                paren_depth = 0
                in_cfg_test = 0
                brace_depth = 0
            }
            {
                raw = $0
                line = raw
                clean = ""
                i = 1
                n = length(line)
                while (i <= n) {
                    two = substr(line, i, 2)
                    if (in_block_comment) {
                        if (two == "*/") {
                            in_block_comment = 0
                            i += 2
                        } else {
                            i += 1
                        }
                    } else {
                        if (two == "/*") {
                            in_block_comment = 1
                            i += 2
                        } else if (two == "//") {
                            break
                        } else {
                            clean = clean substr(line, i, 1)
                            i += 1
                        }
                    }
                }

                # Track #[cfg(test)] items/fields/blocks without skipping runtime code after inline #[cfg(test)]
                if (!in_cfg_test && clean ~ /#\[[[:space:]]*cfg[[:space:]]*\([[:space:]]*test[[:space:]]*\)[[:space:]]*\]/) {
                    pending_cfg_test = 1
                    cfg_is_block = 0
                    paren_depth = 0
                    sub(/#\[[[:space:]]*cfg[[:space:]]*\([[:space:]]*test[[:space:]]*\)[[:space:]]*\]/, "", clean)
                }

                if (pending_cfg_test || in_cfg_test) {
                    opens = gsub(/\{/, "{", clean)
                    closes = gsub(/\}/, "}", clean)
                    if (pending_cfg_test) {
                        p_open = gsub(/[\(\[]/, "&", clean)
                        p_close = gsub(/[\)\]]/, "&", clean)
                        paren_depth += (p_open - p_close)
                        if (paren_depth < 0) {
                            paren_depth = 0
                        }
                        if (clean ~ /(^|[^[:alnum:]_])(fn|mod|impl|trait)([^[:alnum:]_]|$)/) {
                            cfg_is_block = 1
                        }
                        if (opens > 0) {
                            in_cfg_test = 1
                            pending_cfg_test = 0
                            cfg_is_block = 0
                            paren_depth = 0
                            brace_depth = opens - closes
                            if (brace_depth <= 0) {
                                in_cfg_test = 0
                                brace_depth = 0
                            }
                            next
                        } else if (closes > 0) {
                            # Enclosing struct/block closed before any { opened for this #[cfg(test)] item
                            pending_cfg_test = 0
                            cfg_is_block = 0
                            paren_depth = 0
                        } else if (paren_depth == 0 && clean ~ /;/) {
                            pending_cfg_test = 0
                            cfg_is_block = 0
                            next
                        } else if (!cfg_is_block && paren_depth == 0 && clean ~ /,/) {
                            # Struct field, enum variant, or struct literal field ending with comma
                            pending_cfg_test = 0
                            cfg_is_block = 0
                            next
                        } else {
                            next
                        }
                    } else {
                        brace_depth += (opens - closes)
                        if (brace_depth <= 0) {
                            in_cfg_test = 0
                            brace_depth = 0
                        }
                        next
                    }
                }

                # Allow the explicit runtime GPL blocklist constant itself
                if (clean ~ /const[[:space:]]+FORBIDDEN_GPL_ENCODERS/) {
                    next
                }

                if (clean ~ /(libx264rgb|libx264|libx265|--enable-gpl|--enable-nonfree)/) {
                    printf "%s:%d: %s\n", fname, NR, raw
                }
            }
        ' "${rs_file}")"

        if [[ -n "${file_hits}" ]]; then
            violations+="${file_hits}"$'\n'
        fi
    done < <(find "${crates_dir}" -type f -name '*.rs' ! -path '*/tests/*' | sort)

    if [[ -n "${violations}" ]]; then
        echo "LGPL SOURCE CHECK FAILED: Forbidden GPL encoder/flag references found in runtime code:" >&2
        printf '%s' "${violations}" >&2
        exit 1
    fi

    echo "[OK] LGPL source check passed (${file_count} runtime Rust source files scanned, 0 GPL violations)."
}

check_ffmpeg_buildconf() {
    local ffmpeg_bin="$1"
    if [[ ! -x "${ffmpeg_bin}" ]]; then
        echo "ERROR: FFmpeg executable not found or not executable: ${ffmpeg_bin}" >&2
        exit 1
    fi

    local buildconf
    if ! buildconf="$("${ffmpeg_bin}" -hide_banner -buildconf 2>&1)"; then
        echo "ERROR: Failed to run '${ffmpeg_bin} -hide_banner -buildconf'" >&2
        exit 1
    fi

    local failed=0
    local token
    for token in "--enable-gpl" "--enable-nonfree" "--enable-libx264" "--enable-libx265"; do
        if printf '%s\n' "${buildconf}" | grep -Fq -- "${token}"; then
            echo "LGPL FFMPEG CHECK FAILED: Found forbidden '${token}' in ${ffmpeg_bin} -buildconf" >&2
            failed=1
        fi
    done

    if [[ "${failed}" -ne 0 ]]; then
        exit 1
    fi

    echo "[OK] LGPL FFmpeg check passed (${ffmpeg_bin}: no --enable-gpl, --enable-nonfree, --enable-libx264, or --enable-libx265)."
}

inspect_single_binary() {
    local target="$1"
    local os_name
    os_name="$(uname -s)"
    local deps=""

    if [[ "${os_name}" == "Darwin" ]]; then
        if ! deps="$(otool -L "${target}" 2>/dev/null)"; then
            return 0
        fi
    else
        if command -v ldd >/dev/null 2>&1; then
            deps="$(ldd "${target}" 2>/dev/null || true)"
        elif command -v readelf >/dev/null 2>&1; then
            deps="$(readelf -d "${target}" 2>/dev/null | grep NEEDED || true)"
        else
            echo "ERROR: Neither ldd nor readelf is available to inspect ${target}" >&2
            exit 1
        fi
    fi

    local bad
    bad="$(printf '%s\n' "${deps}" | grep -Ei '(libx264|libx265)' || true)"
    if [[ -n "${bad}" ]]; then
        echo "LGPL BINARY CHECK FAILED: Forbidden GPL library linked by ${target}:" >&2
        printf '%s\n' "${bad}" >&2
        return 1
    fi
    return 0
}

check_binary_target() {
    local target="$1"
    if [[ ! -e "${target}" ]]; then
        echo "ERROR: Binary/bundle path does not exist: ${target}" >&2
        exit 1
    fi

    local failed=0
    local checked=0

    if [[ -d "${target}" ]]; then
        # Check filenames for bundled libx264 / libx265 shared libraries
        local bad_files
        bad_files="$(find "${target}" -type f \( -iname '*libx264*' -o -iname '*libx265*' \) || true)"
        if [[ -n "${bad_files}" ]]; then
            echo "LGPL BINARY CHECK FAILED: Forbidden GPL libraries bundled inside ${target}:" >&2
            printf '%s\n' "${bad_files}" >&2
            failed=1
        fi

        # Inspect executables and shared libraries inside directory / .app bundle
        while IFS= read -r item; do
            checked=$((checked + 1))
            if ! inspect_single_binary "${item}"; then
                failed=1
            fi
        done < <(find "${target}" -type f \( -name '*.dylib' -o -name '*.so' -o -name '*.so.*' -o -perm -111 \) | sort)
    else
        checked=1
        if ! inspect_single_binary "${target}"; then
            failed=1
        fi
    fi

    if [[ "${failed}" -ne 0 ]]; then
        exit 1
    fi

    echo "[OK] LGPL binary linkage check passed (${target}: ${checked} binary/library file(s) inspected, 0 libx264/libx265 links)."
}

# Always run runtime source audit
check_runtime_sources

if [[ "${SOURCE_ONLY}" -eq 0 ]]; then
    if [[ -n "${FFMPEG_PATH}" ]]; then
        check_ffmpeg_buildconf "${FFMPEG_PATH}"
    fi
    if [[ "${#BINARY_PATHS[@]}" -gt 0 ]]; then
        for bin_path in "${BINARY_PATHS[@]}"; do
            check_binary_target "${bin_path}"
        done
    fi
fi
