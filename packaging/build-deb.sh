#!/bin/sh
# Build a native Debian package from the workspace root.
set -eu
umask 022
export LC_ALL=C TZ=UTC

root=$(pwd -P)
# shellcheck source=packaging/common.sh
. "$root/packaging/common.sh"

target=${CARGO_TARGET_DIR:-target}
mkdir -p "$target/deb"
target=$(cd "$target" && pwd -P)
out=$target/deb
work=$(mktemp -d "$out/.snag.XXXXXXXX")
trap 'rm -rf -- "$work"' 0
trap 'exit 1' HUP INT TERM
pkg=$work/package

: "${SOURCE_DATE_EPOCH:=$(git log -1 --format=%ct)}"
export SOURCE_DATE_EPOCH
arch=$(dpkg --print-architecture)
binary=$(snag_build_release_binary "$root" "$target")
version=$(snag_workspace_version)
deb_version=$(snag_deb_version "$version")

install -d "$pkg/DEBIAN" "$work/debian"
install -Dm755 "$binary" "$pkg/usr/bin/snag"
install -Dm644 "$root/packaging/snag.desktop" "$pkg/usr/share/applications/snag.desktop"
install -Dm644 "$root/packaging/snag.svg" "$pkg/usr/share/icons/hicolor/scalable/apps/snag.svg"
snag_stage_gnome_extension "$root" "$pkg/usr/share/gnome-shell/extensions"
snag_write_copyright "$root" "$work" "$pkg/usr/share/doc/snag/copyright"

# dpkg-shlibdeps reads source package metadata from debian/control.
cat > "$work/debian/control" <<CONTROL
Source: snag
Section: graphics
Priority: optional
Maintainer: Andrei Ilie <8228685+AndreiIlie@users.noreply.github.com>

Package: snag
Architecture: any
Description: Screenshot, annotation and clipboard tool
CONTROL
substvars=$(cd "$work" && dpkg-shlibdeps -O -e"$pkg/usr/bin/snag")
shared=$(printf '%s\n' "$substvars" | sed -n 's/^shlibs:Depends=//p')
test -n "$shared"
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: snag
Version: $deb_version
Architecture: $arch
Maintainer: Andrei Ilie <8228685+AndreiIlie@users.noreply.github.com>
Section: graphics
Priority: optional
Homepage: https://github.com/AndreiIlie/snag
Depends: $shared, libwayland-client0, libxkbcommon0, libx11-6, libx11-xcb1, libxcb1, libxcursor1, libxi6, libxkbcommon-x11-0, xdg-desktop-portal
Recommends: xdg-desktop-portal-gnome | xdg-desktop-portal-kde | xdg-desktop-portal-gtk, hicolor-icon-theme
Description: Screenshot, annotation and clipboard tool
 Capture and annotate screenshots on Linux, then save or copy them as PNG.
CONTROL
find "$pkg" -exec touch -d "@$SOURCE_DATE_EPOCH" {} +
deb=snag_${deb_version}_${arch}.deb
DPKG_DEB_THREADS_MAX=1 dpkg-deb --root-owner-group --uniform-compression -Zxz -z6 -Snone \
    --build "$pkg" "$work/$deb" >&2
mv -f "$work/$deb" "$out/$deb"
printf '%s\n' "$out/$deb"
