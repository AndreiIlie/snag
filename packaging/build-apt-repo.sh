#!/bin/sh
# Update a signed APT repository directory from one or more Debian packages.
set -eu
umask 022
export LC_ALL=C TZ=UTC

usage() {
    printf 'Usage: %s --repo-dir DIR DEB [DEB ...]\n' "$0" >&2
    exit 2
}

repo_dir=""

while [ "$#" -gt 0 ]; do
    case "$1" in
        --repo-dir)
            [ "$#" -ge 2 ] || usage
            repo_dir=$2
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

if [ -z "${APT_GPG_PRIVATE_KEY:-}" ]; then
    printf 'Missing GPG signing key: set APT_GPG_PRIVATE_KEY\n' >&2
    exit 1
fi

mkdir -p "$repo_dir"
repo_dir=$(cd "$repo_dir" && pwd -P)

gnupg_home=$(mktemp -d "${TMPDIR:-/tmp}/.snag-apt-gpg.XXXXXXXX")
chmod 700 "$gnupg_home"
stage=$(mktemp -d "$repo_dir/.snag-apt-stage.XXXXXXXX")
old_dist_backup=""
cleanup() {
    gpgconf --homedir "$gnupg_home" --kill gpg-agent >/dev/null 2>&1 || true
    rm -rf -- "$gnupg_home"
    if [ -n "$old_dist_backup" ] && [ -d "$old_dist_backup" ] && [ ! -d "$repo_dir/dists/stable" ]; then
        if ! mv "$old_dist_backup" "$repo_dir/dists/stable"; then
            printf 'Failed to restore %s/dists/stable; backup preserved at %s\n' \
                "$repo_dir" "$old_dist_backup" >&2
            return
        fi
    fi
    rm -rf -- "$stage"
}
trap cleanup 0
trap 'exit 1' HUP INT TERM

export GNUPGHOME="$gnupg_home"

printf '%s\n' "$APT_GPG_PRIVATE_KEY" | gpg --batch --quiet --import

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

# Stage the complete repository update off to the side so signing failures never corrupt repo_dir.
if [ -d "$repo_dir/pool" ]; then
    cp -a "$repo_dir/pool" "$stage/pool"
fi
stage_pool_dir="$stage/pool/main/s/snag"
mkdir -p "$stage_pool_dir"

for deb in "$@"; do
    pkg_name=$(dpkg-deb --field "$deb" Package)
    pkg_ver=$(dpkg-deb --field "$deb" Version)
    pkg_arch=$(dpkg-deb --field "$deb" Architecture)
    case "$pkg_arch" in
        amd64|arm64) ;;
        *)
            printf 'Unsupported Debian package architecture %s in %s\n' "$pkg_arch" "$deb" >&2
            exit 1
            ;;
    esac
    case "$pkg_name" in
        ""|*/*|*[[:space:]]*)
            printf 'Invalid Debian Package field %s in %s\n' "$pkg_name" "$deb" >&2
            exit 1
            ;;
    esac
    case "$pkg_ver" in
        ""|*/*|*[[:space:]]*)
            printf 'Invalid Debian Version field %s in %s\n' "$pkg_ver" "$deb" >&2
            exit 1
            ;;
    esac
    # Canonical Debian filename ensures dpkg-scanpackages --arch always indexes the package.
    canonical="${pkg_name}_${pkg_ver}_${pkg_arch}.deb"
    cp -f "$deb" "$stage_pool_dir/$canonical"
done

dist_dir="$stage/dists/stable"
arches="amd64 arm64"
for arch in $arches; do
    bin_dir="$dist_dir/main/binary-$arch"
    mkdir -p "$bin_dir"
    (
        cd "$stage"
        dpkg-scanpackages --multiversion --arch "$arch" pool/main \
            > "dists/stable/main/binary-$arch/Packages"
    )
    gzip -n -9 -c "$bin_dir/Packages" > "$bin_dir/Packages.gz"
done

release_date=$(date -u '+%a, %d %b %Y %H:%M:%S UTC')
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
    --local-user "$fpr" --digest-algo SHA256 \
    --clearsign -o "$dist_dir/InRelease" "$release_file"

gpg --batch --yes --pinentry-mode loopback --passphrase-file "$pass_file" \
    --local-user "$fpr" --digest-algo SHA256 \
    --detach-sign --armor -o "$dist_dir/Release.gpg" "$release_file"

gpg --batch --yes --export "$fpr" > "$stage/snag.gpg"
if [ ! -s "$stage/snag.gpg" ]; then
    printf 'Failed to export GPG public keyring\n' >&2
    exit 1
fi

: > "$stage/.nojekyll"

# Commit staged repository into repo_dir only after signing succeeds.
mkdir -p "$repo_dir/pool/main/s/snag" "$repo_dir/dists"
for staged_deb in "$stage_pool_dir"/*.deb; do
    [ -f "$staged_deb" ] || continue
    mv -f "$staged_deb" "$repo_dir/pool/main/s/snag/$(basename "$staged_deb")"
done
trap '' HUP INT TERM
if [ -d "$repo_dir/dists/stable" ]; then
    old_dist_backup="$stage/old-stable"
    mv "$repo_dir/dists/stable" "$old_dist_backup"
fi
mv "$dist_dir" "$repo_dir/dists/stable"
old_dist_backup=""
mv -f "$stage/snag.gpg" "$repo_dir/snag.gpg"
mv -f "$stage/.nojekyll" "$repo_dir/.nojekyll"
trap 'exit 1' HUP INT TERM
