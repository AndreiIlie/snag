#!/bin/sh
# Shared packaging helpers for Debian package and release tarball scripts.

SNAG_GNOME_EXT_UUID="snag-window-bounds@andreiilie.github.io"
SNAG_GNOME_EXT_FILES="extension.js metadata.json popupShortcuts.js"

snag_host_triple() {
    rustc -vV | sed -n 's/^host: //p'
}

snag_host_arch() {
    case "$(uname -m)" in
        x86_64|amd64) printf 'x86_64\n' ;;
        aarch64|arm64) printf 'aarch64\n' ;;
        *)
            printf 'Unsupported architecture: %s\n' "$(uname -m)" >&2
            return 1
            ;;
    esac
}

snag_target_triple() {
    case "$1" in
        x86_64) printf 'x86_64-unknown-linux-gnu\n' ;;
        aarch64) printf 'aarch64-unknown-linux-gnu\n' ;;
        *)
            printf 'Unsupported architecture: %s (expected x86_64 or aarch64)\n' "$1" >&2
            return 1
            ;;
    esac
}

snag_workspace_version() {
    _pkgid=$(cargo pkgid --locked -p snag-app)
    _ver=${_pkgid##*#}
    _ver=${_ver##*@}
    if [ -z "$_ver" ]; then
        printf 'Could not determine snag-app version from Cargo\n' >&2
        return 1
    fi
    printf '%s\n' "$_ver"
}

snag_deb_version() {
    # Map SemVer hyphens to Debian '~' while preserving '+build' metadata so
    # pre-releases sort below the final release and build-tagged releases stay distinct.
    printf '%s\n' "$1" | sed 's/-/~/g'
}

snag_release_binary_path() {
    _target=$1
    _host=$(snag_host_triple)
    printf '%s\n' "$_target/$_host/release/snag"
}

snag_build_release_binary() {
    _root=$1
    _target=$2
    _host=$(snag_host_triple)
    _sysroot=$(rustc --print sysroot)
    _cargo_home=$(realpath -m -- "${CARGO_HOME:-$HOME/.cargo}")
    # Cargo accepts ASCII unit separators between flags, including paths with spaces.
    _sep=$(printf '\037')
    CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$_root=/src/snag"
    for _map in "$_cargo_home=/cargo" "$_sysroot=/rust" "$_target=/target"; do
        CARGO_ENCODED_RUSTFLAGS="$CARGO_ENCODED_RUSTFLAGS${_sep}--remap-path-prefix=$_map"
    done
    export CARGO_ENCODED_RUSTFLAGS
    cargo build --locked --release --target "$_host" --target-dir "$_target" -p snag-app >&2
    snag_release_binary_path "$_target"
}

snag_stage_gnome_extension() {
    _root=$1
    _dest_parent=$2
    _ext_src="$_root/packaging/gnome-shell/$SNAG_GNOME_EXT_UUID"
    _ext_dst="$_dest_parent/$SNAG_GNOME_EXT_UUID"
    for _file in $SNAG_GNOME_EXT_FILES; do
        if [ ! -f "$_ext_src/$_file" ]; then
            printf 'Required GNOME Shell extension file not found: %s\n' "$_ext_src/$_file" >&2
            return 1
        fi
        install -Dm644 "$_ext_src/$_file" "$_ext_dst/$_file"
    done
}

snag_write_copyright() {
    _root=$1
    _work=$2
    _dest=$3
    _target_triple=${4:-$(snag_host_triple)}
    _sysroot=$(rustc --print sysroot)

    # Use Cargo's resolved source paths so vendored crates and registry mirrors work.
    cargo tree --locked --target "$_target_triple" -p snag-app -e normal --prefix none > "$_work/tree"
    cargo metadata --locked --format-version 1 --filter-platform "$_target_triple" > "$_work/metadata"
    # JSON::PP is part of the Perl installation required by dpkg-dev.
    perl -MJSON::PP -e '
        use strict;
        use warnings;
        binmode STDOUT, ":encoding(UTF-8)";
        my ($tree, $metadata) = @ARGV;
        open my $list, "<", $tree or die "$tree: $!";
        my %used;
        while (<$list>) {
            my ($name, $version) = /^(\S+) v(\S+)/ or die "unexpected Cargo tree entry: $_";
            $used{"$name $version"} = 1;
        }
        open my $json, "<", $metadata or die "$metadata: $!";
        my $packages = decode_json(do { local $/; <$json> })->{packages};
        for my $p (@$packages) {
            next unless $p->{source} && $used{"$p->{name} $p->{version}"};
            print join("\t", $p->{name}, $p->{version}, $p->{manifest_path},
                $p->{license} // $p->{license_file}), "\n";
        }
    ' "$_work/tree" "$_work/metadata" > "$_work/crates"
    sort -u "$_work/crates" -o "$_work/crates"

    install -d "$(dirname "$_dest")"
    {
        printf 'Upstream: https://github.com/AndreiIlie/snag\n\n'
        cat "$_root/LICENSE"
        while IFS="$(printf '\t')" read -r _name _ver _manifest _license; do
            printf '\n%s %s (%s)\n' "$_name" "$_ver" "$_license"
            _dir=${_manifest%/*}
            # Some crates carry additional notices in subdirectories.
            (cd "$_dir" && find . -type f \( -iname '*license*' -o -iname 'copying*' \
                -o -iname 'copyright*' -o -iname 'notice*' \) > "$_work/files")
            sort "$_work/files" -o "$_work/files"
            while IFS= read -r _notice_file; do
                printf '\n%s\n' "$_notice_file"
                cat "$_dir/$_notice_file"
            done < "$_work/files"
        done < "$_work/crates"
        printf '\nRust standard library (%s, MIT OR Apache-2.0)\n' "$(rustc --version)"
        _rust_doc=$_sysroot/share/doc/rust
        if [ -f "$_rust_doc/COPYRIGHT-library.html" ]; then
            cat "$_rust_doc/COPYRIGHT-library.html"
        elif [ -f "$_rust_doc/COPYRIGHT" ]; then
            cat "$_rust_doc/COPYRIGHT"
        elif [ -f "$_rust_doc/COPYRIGHT.html" ]; then
            cat "$_rust_doc/COPYRIGHT.html"
        else
            # Distribution toolchains install notices alongside the standard library package.
            _libdir=$(rustc --print target-libdir)
            _owner=$(dpkg-query -S "$_libdir/libstd-*.rlib")
            cat "/usr/share/doc/${_owner%%:*}/copyright"
        fi
    } > "$_dest"
}
