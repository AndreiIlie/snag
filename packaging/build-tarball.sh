#!/bin/sh
# Build a reproducible Linux release tarball from the workspace root.
set -eu
umask 022
export LC_ALL=C TZ=UTC

usage() {
    printf 'Usage: %s [--binary PATH] [--arch ARCH] [--out-dir DIR]\n' "$0" >&2
    exit 2
}

binary=""
arch=""
out_dir=""

while [ "$#" -gt 0 ]; do
    case "$1" in
        --binary)
            [ "$#" -ge 2 ] || usage
            binary=$2
            shift 2
            ;;
        --arch)
            [ "$#" -ge 2 ] || usage
            arch=$2
            shift 2
            ;;
        --out-dir)
            [ "$#" -ge 2 ] || usage
            out_dir=$2
            shift 2
            ;;
        -h|--help)
            usage
            ;;
        *)
            printf 'Unknown argument: %s\n' "$1" >&2
            usage
            ;;
    esac
done

root=$(pwd -P)
target=${CARGO_TARGET_DIR:-target}
if [ -n "$out_dir" ]; then
    mkdir -p "$out_dir"
    out=$(cd "$out_dir" && pwd -P)
else
    mkdir -p "$target/release-tarballs"
    target=$(cd "$target" && pwd -P)
    out=$target/release-tarballs
fi

if [ -z "$arch" ]; then
    case "$(uname -m)" in
        x86_64|amd64) arch=x86_64 ;;
        aarch64|arm64) arch=aarch64 ;;
        *)
            printf 'Unsupported architecture: %s\n' "$(uname -m)" >&2
            exit 1
            ;;
    esac
else
    case "$arch" in
        x86_64|aarch64) ;;
        *)
            printf 'Unsupported architecture: %s (expected x86_64 or aarch64)\n' "$arch" >&2
            exit 1
            ;;
    esac
fi

version=$(awk '
    /^\[workspace\.package\]/ { in_section = 1; next }
    /^\[/ { in_section = 0 }
    in_section && /^version[[:space:]]*=/ {
        sub(/^[^"]*"/, "")
        sub(/".*$/, "")
        print
        exit
    }
' "$root/Cargo.toml")
if [ -z "$version" ]; then
    printf 'Could not determine workspace version from Cargo.toml\n' >&2
    exit 1
fi

: "${SOURCE_DATE_EPOCH:=$(git log -1 --format=%ct)}"
export SOURCE_DATE_EPOCH

if [ -n "$binary" ]; then
    if [ ! -f "$binary" ]; then
        printf 'Binary not found: %s\n' "$binary" >&2
        exit 1
    fi
else
    mkdir -p "$target"
    target=$(cd "$target" && pwd -P)
    host=$(rustc -vV | sed -n 's/^host: //p')
    sysroot=$(rustc --print sysroot)
    cargo_home=$(realpath -m -- "${CARGO_HOME:-$HOME/.cargo}")
    sep=$(printf '\037')
    CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$root=/src/snag"
    for map in "$cargo_home=/cargo" "$sysroot=/rust" "$target=/target"; do
        CARGO_ENCODED_RUSTFLAGS="$CARGO_ENCODED_RUSTFLAGS${sep}--remap-path-prefix=$map"
    done
    export CARGO_ENCODED_RUSTFLAGS
    cargo build --locked --release --target "$host" --target-dir "$target" -p snag-app
    binary="$target/$host/release/snag"
fi

work=$(mktemp -d "$out/.snag-tarball.XXXXXXXX")
trap 'rm -rf -- "$work"' 0
trap 'exit 1' HUP INT TERM

name="snag-${version}-linux-${arch}"
stage="$work/$name"
install -Dm755 "$binary" "$stage/snag"
install -Dm644 "$root/packaging/snag.desktop" "$stage/snag.desktop"
install -Dm644 "$root/packaging/snag.svg" "$stage/snag.svg"
uuid=snag-window-bounds@andreiilie.github.io
for file in extension.js metadata.json popupShortcuts.js; do
    install -Dm644 "$root/packaging/gnome-shell/$uuid/$file" \
        "$stage/gnome-shell/$uuid/$file"
done
install -Dm644 "$root/LICENSE" "$stage/LICENSE"

tarball="${name}.tar.gz"
tar --sort=name --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 --numeric-owner \
    -C "$work" -cf - "$name" | gzip -n -9 > "$work/$tarball"
mv -f "$work/$tarball" "$out/$tarball"
printf '%s\n' "$out/$tarball"
