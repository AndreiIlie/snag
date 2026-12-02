#!/bin/sh
# Update a signed APT repository directory from one or more Debian packages.
set -eu
umask 022
export LC_ALL=C TZ=UTC

usage() {
    printf 'Usage: %s --repo-dir DIR [--key-file PATH] DEB [DEB ...]\n' "$0" >&2
    exit 2
}

repo_dir=""
key_file=""

while [ "$#" -gt 0 ]; do
    case "$1" in
        --repo-dir)
            [ "$#" -ge 2 ] || usage
            repo_dir=$2
            shift 2
            ;;
        --key-file)
            [ "$#" -ge 2 ] || usage
            key_file=$2
            shift 2
            ;;
        -h|--help)
            usage
            ;;
        --)
            shift
            break
            ;;
        -*)
            printf 'Unknown argument: %s\n' "$1" >&2
            usage
            ;;
        *)
            break
            ;;
    esac
done

if [ -z "$repo_dir" ] || [ "$#" -lt 1 ]; then
    usage
fi

for deb in "$@"; do
    if [ ! -f "$deb" ]; then
        printf 'Debian package not found: %s\n' "$deb" >&2
        exit 1
    fi
done

if [ -n "$key_file" ]; then
    if [ ! -f "$key_file" ]; then
        printf 'GPG key file not found: %s\n' "$key_file" >&2
        exit 1
    fi
elif [ -z "${APT_GPG_PRIVATE_KEY:-}" ]; then
    printf 'Missing GPG signing key: set APT_GPG_PRIVATE_KEY or pass --key-file\n' >&2
    exit 1
fi

mkdir -p "$repo_dir"
repo_dir=$(cd "$repo_dir" && pwd -P)

gnupg_home=$(mktemp -d "${TMPDIR:-/tmp}/.snag-apt-gpg.XXXXXXXX")
chmod 700 "$gnupg_home"
cleanup() {
    gpgconf --homedir "$gnupg_home" --kill gpg-agent >/dev/null 2>&1 || true
    rm -rf -- "$gnupg_home"
}
trap cleanup 0
trap 'exit 1' HUP INT TERM

export GNUPGHOME="$gnupg_home"

if [ -n "$key_file" ]; then
    gpg --batch --quiet --import "$key_file"
else
    printf '%s\n' "$APT_GPG_PRIVATE_KEY" | gpg --batch --quiet --import
fi

fpr=$(gpg --batch --list-secret-keys --with-colons | awk -F: '
    $1 == "sec" { in_sec = 1; next }
    in_sec && $1 == "fpr" { print $10; exit }
')
if [ -z "$fpr" ]; then
    printf 'No secret GPG key found after import\n' >&2
    exit 1
fi

pass_file="$gnupg_home/passphrase"
umask 077
if [ -n "${APT_GPG_PASSPHRASE:-}" ]; then
    printf '%s' "$APT_GPG_PASSPHRASE" > "$pass_file"
else
    : > "$pass_file"
fi
umask 022

pool_dir="$repo_dir/pool/main/s/snag"
mkdir -p "$pool_dir"
for deb in "$@"; do
    arch=$(dpkg-deb --field "$deb" Architecture)
    case "$arch" in
        amd64|arm64) ;;
        *)
            printf 'Unsupported Debian package architecture %s in %s\n' "$arch" "$deb" >&2
            exit 1
            ;;
    esac
    dest="$pool_dir/$(basename "$deb")"
    if [ "$(realpath -m -- "$deb")" != "$(realpath -m -- "$dest")" ]; then
        cp -f "$deb" "$dest"
    fi
done

dist_dir="$repo_dir/dists/stable"
arches="amd64 arm64"
for arch in $arches; do
    bin_dir="$dist_dir/main/binary-$arch"
    mkdir -p "$bin_dir"
    (
        cd "$repo_dir"
        dpkg-scanpackages --multiversion --arch "$arch" pool/main \
            > "dists/stable/main/binary-$arch/Packages"
    )
    gzip -n -9 -c "$bin_dir/Packages" > "$bin_dir/Packages.gz"
done

if [ -n "${SOURCE_DATE_EPOCH:-}" ]; then
    release_date=$(date -u -d "@$SOURCE_DATE_EPOCH" '+%a, %d %b %Y %H:%M:%S UTC')
else
    release_date=$(date -u '+%a, %d %b %Y %H:%M:%S UTC')
fi

release_file="$dist_dir/Release"
{
    printf 'Origin: Snag\n'
    printf 'Label: Snag\n'
    printf 'Suite: stable\n'
    printf 'Codename: stable\n'
    printf 'Date: %s\n' "$release_date"
    printf 'Architectures: %s\n' "$arches"
    printf 'Components: main\n'
    printf 'Description: Snag APT repository\n'
    printf 'SHA256:\n'
    for arch in $arches; do
        for file in "main/binary-$arch/Packages" "main/binary-$arch/Packages.gz"; do
            sum=$(sha256sum "$dist_dir/$file" | awk '{print $1}')
            size=$(wc -c < "$dist_dir/$file" | tr -d '[:space:]')
            printf ' %s %16s %s\n' "$sum" "$size" "$file"
        done
    done
    printf 'SHA512:\n'
    for arch in $arches; do
        for file in "main/binary-$arch/Packages" "main/binary-$arch/Packages.gz"; do
            sum=$(sha512sum "$dist_dir/$file" | awk '{print $1}')
            size=$(wc -c < "$dist_dir/$file" | tr -d '[:space:]')
            printf ' %s %16s %s\n' "$sum" "$size" "$file"
        done
    done
} > "$release_file"

gpg --batch --yes --pinentry-mode loopback --passphrase-file "$pass_file" \
    --local-user "$fpr" --digest-algo SHA512 \
    --clearsign -o "$dist_dir/InRelease" "$release_file"

gpg --batch --yes --pinentry-mode loopback --passphrase-file "$pass_file" \
    --local-user "$fpr" --digest-algo SHA512 \
    --detach-sign --armor -o "$dist_dir/Release.gpg" "$release_file"

gpg --batch --yes --export "$fpr" > "$repo_dir/snag.gpg"
if [ ! -s "$repo_dir/snag.gpg" ]; then
    printf 'Failed to export GPG public keyring\n' >&2
    exit 1
fi

: > "$repo_dir/.nojekyll"
