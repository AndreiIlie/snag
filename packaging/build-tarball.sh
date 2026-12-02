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
# shellcheck source=packaging/common.sh
. "$root/packaging/common.sh"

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
    arch=$(snag_host_arch)
else
    case "$arch" in
        x86_64|aarch64) ;;
        *)
            printf 'Unsupported architecture: %s (expected x86_64 or aarch64)\n' "$arch" >&2
            exit 1
            ;;
    esac
fi

target_triple=$(snag_target_triple "$arch")
version=$(snag_workspace_version)
: "${SOURCE_DATE_EPOCH:=$(git log -1 --format=%ct)}"
export SOURCE_DATE_EPOCH

if [ -n "$binary" ]; then
    if [ ! -f "$binary" ]; then
        printf 'Binary not found: %s\n' "$binary" >&2
        exit 1
    fi
else
    host_arch=$(snag_host_arch)
    if [ "$arch" != "$host_arch" ]; then
        printf 'Cannot build %s binary natively on %s host; pass --binary for a prebuilt executable\n' \
            "$arch" "$host_arch" >&2
        exit 1
    fi
    mkdir -p "$target"
    target=$(cd "$target" && pwd -P)
    binary=$(snag_build_release_binary "$root" "$target")
fi

work=$(mktemp -d "$out/.snag-tarball.XXXXXXXX")
trap 'rm -rf -- "$work"' 0
trap 'exit 1' HUP INT TERM

name="snag-${version}-linux-${arch}"
stage="$work/$name"
install -Dm755 "$binary" "$stage/snag"
install -Dm644 "$root/packaging/snag.desktop" "$stage/snag.desktop"
install -Dm644 "$root/packaging/snag.svg" "$stage/snag.svg"
snag_stage_gnome_extension "$root" "$stage/gnome-shell"
install -Dm644 "$root/LICENSE" "$stage/LICENSE"
snag_write_copyright "$root" "$work" "$stage/THIRD_PARTY_NOTICES" "$target_triple"

tarball="${name}.tar.gz"
tar --sort=name --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 --numeric-owner \
    -C "$work" -cf - "$name" | gzip -n -9 > "$work/$tarball"
mv -f "$work/$tarball" "$out/$tarball"
printf '%s\n' "$out/$tarball"
