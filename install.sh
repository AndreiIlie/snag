#!/bin/sh
# Install Snag on Linux. On Debian, Ubuntu and their derivatives, add the signed Snag APT
# repository and install the package. Elsewhere, or with --user, install the latest release
# into the current user's XDG directories without sudo.
set -eu

REPO_URL="https://github.com/AndreiIlie/snag"
APT_URL="https://andreiilie.github.io/snag"
EXT_UUID="snag-window-bounds@andreiilie.github.io"

TMP_DIR=""
TMP_INSTALL_FILE=""

cleanup() {
    [ -z "$TMP_INSTALL_FILE" ] || rm -f -- "$TMP_INSTALL_FILE"
    [ -z "$TMP_DIR" ] || rm -rf -- "$TMP_DIR"
}

die() {
    printf 'snag install: %s\n' "$1" >&2
    exit 1
}

detect_arch() {
    _os=$(uname -s)
    if [ "$_os" != "Linux" ]; then
        die "unsupported operating system: $_os (Snag supports Linux only)"
    fi
    case "$(uname -m)" in
        x86_64|amd64) printf 'x86_64\n' ;;
        aarch64|arm64) printf 'aarch64\n' ;;
        *) die "unsupported architecture: $(uname -m) (expected x86_64 or aarch64)" ;;
    esac
}

choose_downloader() {
    if command -v curl >/dev/null 2>&1; then
        printf 'curl\n'
    elif command -v wget >/dev/null 2>&1; then
        printf 'wget\n'
    else
        die "curl or wget is required"
    fi
}

resolve_latest_tag() {
    _dl=$1
    _latest_url="${REPO_URL}/releases/latest"
    if [ "$_dl" = "curl" ]; then
        _eff_url=$(curl -fsSL -o /dev/null -w '%{url_effective}' "$_latest_url") \
            || die "failed to resolve latest release from $_latest_url"
    else
        # GNU Wget prints both HTTP "Location: <url>" and status "Location: <url> [following]".
        # Strip everything from the first whitespace after the URL to discard "[following]".
        _eff_url=$(wget --max-redirect=10 --spider -S "$_latest_url" 2>&1 \
            | awk '/^[[:space:]]*[Ll]ocation:[[:space:]]*/ {
                sub(/^[[:space:]]*[Ll]ocation:[[:space:]]*/, "")
                sub(/[[:space:]].*$/, "")
                url = $0
            } END { print url }')
        [ -n "$_eff_url" ] || die "failed to resolve latest release from $_latest_url"
    fi

    _eff_url=${_eff_url%%\?*}
    _eff_url=${_eff_url%%#*}
    _eff_url=${_eff_url%/}
    _tag=${_eff_url##*/}
    case "$_tag" in
        v[0-9]*) printf '%s\n' "$_tag" ;;
        *) die "could not determine latest release tag from $_eff_url" ;;
    esac
}

download_file() {
    _dl=$1
    _url=$2
    _dest=$3
    if [ "$_dl" = "curl" ]; then
        curl -fsSL -o "$_dest" "$_url" || die "failed to download $_url"
    else
        wget -qO "$_dest" "$_url" || die "failed to download $_url"
    fi
}

sha256_file() {
    _file=$1
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$_file" | awk '{print tolower($1)}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$_file" | awk '{print tolower($1)}'
    else
        die "sha256sum or shasum is required to verify the download"
    fi
}

resolve_tarball_entry() {
    _sums_file=$1
    _arch=$2
    _matches=$(awk -v suffix="-linux-${_arch}.tar.gz" '
        NF >= 2 {
            name = $2
            sub(/^\*/, "", name)
            if (substr(name, 1, 5) == "snag-" &&
                length(name) > 5 + length(suffix) &&
                substr(name, length(name) - length(suffix) + 1) == suffix &&
                index(name, "/") == 0) {
                print tolower($1) " " name
            }
        }
    ' "$_sums_file")
    _count=$(printf '%s\n' "$_matches" | awk 'NF > 0 { n++ } END { print n + 0 }')
    if [ "$_count" -eq 0 ]; then
        die "missing SHA-256 entry for Linux $_arch tarball in SHA256SUMS"
    elif [ "$_count" -gt 1 ]; then
        die "multiple SHA-256 entries match Linux $_arch tarball in SHA256SUMS"
    fi
    printf '%s\n' "$_matches"
}

install_file() {
    _mode=$1
    _src=$2
    _dest=$3
    if [ -d "$_dest" ]; then
        die "destination path is a directory: $_dest"
    fi
    _dest_dir=$(dirname "$_dest")
    mkdir -p "$_dest_dir"
    _tmp_file=$(mktemp "$_dest_dir/.snag-install.XXXXXXXX")
    TMP_INSTALL_FILE=$_tmp_file
    cp "$_src" "$_tmp_file"
    chmod "$_mode" "$_tmp_file"
    mv -f "$_tmp_file" "$_dest"
    TMP_INSTALL_FILE=""
}

shell_quote() {
    printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}

# The user install's layout, shared by install_user and warn_user_install.
user_layout() {
    bin_dir=${XDG_BIN_HOME:-$HOME/.local/bin}
    data_dir=${XDG_DATA_HOME:-$HOME/.local/share}
    app_dir="$data_dir/applications"
    bin_file="$bin_dir/snag"
    app_file="$app_dir/snag.desktop"
    icon_file="$data_dir/icons/hicolor/scalable/apps/snag.svg"
    ext_root="$data_dir/gnome-shell/extensions"
}

# A user install shadows the package: ~/.local/bin comes before /usr/bin in PATH, and
# user launchers, icons and GNOME Shell extensions take precedence over system ones.
warn_user_install() {
    user_layout
    _found=""
    # install_file never installs over a directory, so one at these paths is not Snag's.
    for _user_file in "$bin_file" "$app_file" "$icon_file"; do
        if [ -f "$_user_file" ] || [ -L "$_user_file" ]; then
            _found="$_found $(shell_quote "$_user_file")"
        fi
    done
    if [ -d "$ext_root/$EXT_UUID" ]; then
        _found="$_found $(shell_quote "$ext_root/$EXT_UUID")"
    fi
    [ -n "$_found" ] || return 0
    printf 'An earlier user install of Snag runs instead of the APT package. Remove it with:\n' >&2
    printf '  rm -rf%s\n' "$_found" >&2
}

install_apt() {
    deb_arch=$(dpkg --print-architecture)
    case "$deb_arch" in
        amd64|arm64) ;;
        *) die "unsupported Debian architecture: $deb_arch (expected amd64 or arm64)" ;;
    esac
    if [ "$(id -u)" -eq 0 ]; then
        sudo=""
    elif command -v sudo >/dev/null 2>&1; then
        sudo="sudo"
    else
        die "installing with APT needs root or sudo; rerun as root, or pass --user for a user install"
    fi
    downloader=$(choose_downloader)

    TMP_DIR=$(mktemp -d "${TMPDIR:-/tmp}/.snag-install.XXXXXXXX")

    printf 'Adding the Snag APT repository...\n'
    download_file "$downloader" "${APT_URL}/snag.gpg" "$TMP_DIR/snag.gpg"
    printf 'deb [arch=%s signed-by=/etc/apt/keyrings/snag.gpg] %s stable main\n' \
        "$deb_arch" "$APT_URL" > "$TMP_DIR/snag.list"
    $sudo install -d -m 755 /etc/apt/keyrings
    $sudo install -m 644 "$TMP_DIR/snag.gpg" /etc/apt/keyrings/snag.gpg
    $sudo install -m 644 "$TMP_DIR/snag.list" /etc/apt/sources.list.d/snag.list
    $sudo apt-get update
    # Under `curl ... | sh`, standard input is this script, so apt-get must not read it.
    $sudo apt-get install -y snag < /dev/null

    printf 'Installed snag from the Snag APT repository. sudo apt upgrade installs updates.\n'
    warn_user_install
    printf 'GNOME Wayland users: sign out and back in if needed, then enable the extension:\n'
    printf '  gnome-extensions enable %s\n' "$EXT_UUID"
}

install_user() {
    arch=$(detect_arch)
    downloader=$(choose_downloader)
    tag=$(resolve_latest_tag "$downloader")
    release_base="${REPO_URL}/releases/download/${tag}"

    TMP_DIR=$(mktemp -d "${TMPDIR:-/tmp}/.snag-install.XXXXXXXX")

    printf 'Downloading Snag %s (%s)...\n' "$tag" "$arch"
    download_file "$downloader" "${release_base}/SHA256SUMS" "$TMP_DIR/SHA256SUMS"

    entry=$(resolve_tarball_entry "$TMP_DIR/SHA256SUMS" "$arch")
    expected_sha=${entry%% *}
    tarball=${entry#* }

    download_file "$downloader" "${release_base}/${tarball}" "$TMP_DIR/$tarball"
    actual_sha=$(sha256_file "$TMP_DIR/$tarball")
    if [ "$actual_sha" != "$expected_sha" ]; then
        die "SHA-256 mismatch for $tarball (expected $expected_sha, got $actual_sha)"
    fi

    mkdir -p "$TMP_DIR/extract"
    tar -xzf "$TMP_DIR/$tarball" -C "$TMP_DIR/extract"

    src_dir=""
    src_count=0
    for src_candidate in "$TMP_DIR/extract"/*; do
        [ -d "$src_candidate" ] || continue
        src_dir=$src_candidate
        src_count=$((src_count + 1))
    done
    [ "$src_count" -eq 1 ] || die "release archive must contain exactly one top-level directory"

    [ -f "$src_dir/snag" ] || die "release archive is missing snag binary"
    [ -f "$src_dir/snag.desktop" ] || die "release archive is missing snag.desktop"
    [ -f "$src_dir/snag.svg" ] || die "release archive is missing snag.svg"

    ext_src_dir=""
    ext_count=0
    for ext_candidate in "$src_dir/gnome-shell"/*; do
        [ -d "$ext_candidate" ] || continue
        ext_src_dir=$ext_candidate
        ext_count=$((ext_count + 1))
    done
    [ "$ext_count" -eq 1 ] || die "release archive must contain exactly one GNOME Shell extension directory"
    ext_uuid=${ext_src_dir##*/}
    [ -f "$ext_src_dir/metadata.json" ] && [ -f "$ext_src_dir/extension.js" ] \
        || die "release archive is missing GNOME Shell extension files"

    user_layout
    install_file 755 "$src_dir/snag" "$bin_file"
    install_file 644 "$src_dir/snag.desktop" "$app_file"
    install_file 644 "$src_dir/snag.svg" "$icon_file"
    for ext_file in "$ext_src_dir"/*; do
        [ -f "$ext_file" ] || continue
        install_file 644 "$ext_file" "$ext_root/$ext_uuid/${ext_file##*/}"
    done

    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database -q "$app_dir" >/dev/null 2>&1 || true
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -q -t -f "$data_dir/icons/hicolor" >/dev/null 2>&1 || true
    fi

    printf 'Installed Snag %s to %s\n' "$tag" "$bin_file"
    case ":${PATH:-}:" in
        *":$bin_dir:"*) ;;
        *)
            printf 'Add %s to your PATH (and desktop session PATH) to run snag.\n' "$bin_dir"
            ;;
    esac
    printf 'GNOME Wayland users: sign out and back in if needed, then enable the extension:\n'
    printf '  gnome-extensions enable %s\n' "$ext_uuid"
}

main() {
    user_install=0
    for arg in "$@"; do
        case "$arg" in
            --user) user_install=1 ;;
            *) die "unknown option: $arg (use --user for a user install)" ;;
        esac
    done
    [ -n "${HOME:-}" ] || die "HOME is not set"

    trap cleanup 0
    trap 'exit 1' HUP INT TERM

    if [ "$user_install" -eq 0 ] && command -v apt-get >/dev/null 2>&1 \
        && command -v dpkg >/dev/null 2>&1; then
        install_apt
    else
        install_user
    fi
}

main "$@"
