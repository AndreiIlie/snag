#!/bin/sh
# Headless regressions for release tarball, signed APT repository, workflow YAML, and install.sh.
# Run from the repository root:
#     sh packaging/tests/distribution.test.sh
set -eu
export LC_ALL=C TZ=UTC

root=$(pwd -P)
# shellcheck source=packaging/common.sh
. "$root/packaging/common.sh"

work=$(mktemp -d "${TMPDIR:-/tmp}/.snag-dist-test.XXXXXXXX")
gnupg_homes=""

cleanup() {
    for home in $gnupg_homes; do
        gpgconf --homedir "$home" --kill gpg-agent >/dev/null 2>&1 || true
    done
    rm -rf -- "$work"
}
trap cleanup 0
trap 'exit 1' HUP INT TERM

fail() {
    printf 'FAIL: %s\n' "$1" >&2
    exit 1
}

assert_eq() {
    if [ "$1" != "$2" ]; then
        fail "$3 (expected '$2', got '$1')"
    fi
}

assert_file_eq() {
    cmp -s "$1" "$2" || fail "file mismatch: $1 != $2"
}

version=$(snag_workspace_version)
[ -n "$version" ] || fail "could not read version from Cargo"

# Verify SemVer pre-release and +build metadata Debian version mapping.
rc_deb_ver=$(snag_deb_version "1.0.0-rc.1")
assert_eq "$rc_deb_ver" "1.0.0~rc.1" "pre-release Debian version mapping"
dpkg --validate-version "$rc_deb_ver" || fail "invalid Debian version $rc_deb_ver"
dpkg --compare-versions "$rc_deb_ver" lt "1.0.0" || fail "pre-release must sort below 1.0.0"

build1_ver=$(snag_deb_version "0.1.0+build.1")
build2_ver=$(snag_deb_version "0.1.0+build.2")
assert_eq "$build1_ver" "0.1.0+build.1" "build metadata preserved"
dpkg --validate-version "$build1_ver" || fail "invalid Debian version $build1_ver"
dpkg --compare-versions "0.1.0" lt "$build1_ver" || fail "0.1.0 must sort below 0.1.0+build.1"
dpkg --compare-versions "$build1_ver" lt "$build2_ver" || fail "0.1.0+build.1 must sort below 0.1.0+build.2"

rc_build_ver=$(snag_deb_version "1.0.0-rc.1+build.1")
assert_eq "$rc_build_ver" "1.0.0~rc.1+build.1" "pre-release + build metadata mapping"
dpkg --compare-versions "$rc_build_ver" lt "1.0.0" || fail "1.0.0~rc.1+build.1 must sort below 1.0.0"
assert_eq "$(snag_deb_version "0.1.0")" "0.1.0" "stable Debian version mapping"

# Verify snag_stage_gnome_extension uses curated inventory: ignores stray files and fails if required file missing.
fake_root="$work/fake-root"
uuid="$SNAG_GNOME_EXT_UUID"
mkdir -p "$fake_root/packaging/gnome-shell/$uuid"
for f in $SNAG_GNOME_EXT_FILES; do
    cp "$root/packaging/gnome-shell/$uuid/$f" "$fake_root/packaging/gnome-shell/$uuid/$f"
done
printf 'stray backup\n' > "$fake_root/packaging/gnome-shell/$uuid/extension.js.bak"
stage_ok="$work/stage-ext-ok"
snag_stage_gnome_extension "$fake_root" "$stage_ok"
[ ! -e "$stage_ok/$uuid/extension.js.bak" ] || fail "snag_stage_gnome_extension must not bundle stray files"
for f in $SNAG_GNOME_EXT_FILES; do
    [ -f "$stage_ok/$uuid/$f" ] || fail "snag_stage_gnome_extension omitted required file $f"
done
rm -f "$fake_root/packaging/gnome-shell/$uuid/popupShortcuts.js"
if snag_stage_gnome_extension "$fake_root" "$work/stage-ext-bad" >/dev/null 2>&1; then
    fail "snag_stage_gnome_extension should fail when popupShortcuts.js is missing"
fi

# 1. Shell syntax and workflow YAML validation.
for script in \
    packaging/common.sh \
    packaging/build-deb.sh \
    packaging/build-tarball.sh \
    packaging/build-apt-repo.sh \
    install.sh
do
    sh -n "$root/$script" || fail "sh -n failed on $script"
done

python3 - "$root/.github/workflows/release.yml" <<'PY'
import sys, yaml
with open(sys.argv[1], "r", encoding="utf-8") as fh:
    doc = yaml.safe_load(fh)
assert doc["name"] == "Release"
assert doc["permissions"] == {"contents": "read"}
on_block = doc.get("on", doc.get(True))
assert "v*" in on_block["push"]["tags"]
jobs = doc["jobs"]
assert set(jobs.keys()) == {"build", "release", "apt-repo"}
assert "permissions" not in jobs["build"]
build_checkouts = [
    step for step in jobs["build"]["steps"] if step.get("uses", "").startswith("actions/checkout@")
]
assert len(build_checkouts) == 1
assert build_checkouts[0].get("with", {}).get("persist-credentials") is False
runners = {entry["runner"] for entry in jobs["build"]["strategy"]["matrix"]["include"]}
assert runners == {"ubuntu-22.04", "ubuntu-22.04-arm"}
assert any("build-tarball.sh --binary" in step.get("run", "") for step in jobs["build"]["steps"])
assert jobs["release"]["permissions"] == {"contents": "write"}
assert any("sed -E" in step.get("run", "") and "SHA256SUMS" in step.get("run", "") for step in jobs["release"]["steps"])
assert any("--json assets" in step.get("run", "") for step in jobs["release"]["steps"])
apt_job = jobs["apt-repo"]
assert apt_job["concurrency"] == {
    "group": "gh-pages",
    "cancel-in-progress": False,
    "queue": "max",
}
assert apt_job["permissions"] == {"contents": "write", "pages": "write"}
apt_checkouts = [
    step for step in apt_job["steps"] if step.get("uses", "").startswith("actions/checkout@")
]
assert len(apt_checkouts) == 1
assert apt_checkouts[0].get("with", {}).get("persist-credentials") is not False
assert any("pages/builds" in step.get("run", "") for step in apt_job["steps"])
PY
printf 'ok: shell syntax, version mapping, extension inventory, and release workflow YAML\n'

# 2. Reproducible tarball build, permissions, third-party notices, cross-host prebuilt, and arch guard.
dummy_bin="$work/snag-dummy"
cat > "$dummy_bin" <<'EOF'
#!/bin/sh
printf 'snag-dummy-v1\n'
EOF
chmod 755 "$dummy_bin"

tb1=$(SOURCE_DATE_EPOCH=1700000000 sh "$root/packaging/build-tarball.sh" \
    --binary "$dummy_bin" --arch x86_64 --out-dir "$work/tb1")
tb2=$(SOURCE_DATE_EPOCH=1700000000 sh "$root/packaging/build-tarball.sh" \
    --binary "$dummy_bin" --arch x86_64 --out-dir "$work/tb2")

# Prebuilt --binary with explicit --arch must work even on a non-x86_64/aarch64 host.
other_host_bin="$work/other-host-bin"
mkdir -p "$other_host_bin"
cat > "$other_host_bin/uname" <<'EOF'
#!/bin/sh
if [ "${1:-}" = "-m" ]; then
    printf 'riscv64\n'
else
    printf 'Linux\n'
fi
EOF
chmod 755 "$other_host_bin/uname"
tb_arm=$(PATH="$other_host_bin:$PATH" SOURCE_DATE_EPOCH=1700000000 \
    sh "$root/packaging/build-tarball.sh" \
    --binary "$dummy_bin" --arch aarch64 --out-dir "$work/tb_arm")

assert_eq "$(basename "$tb1")" "snag-${version}-linux-x86_64.tar.gz" "x86_64 tarball name"
assert_eq "$(basename "$tb_arm")" "snag-${version}-linux-aarch64.tar.gz" "aarch64 tarball name"
sum1=$(sha256sum "$tb1" | awk '{print $1}')
sum2=$(sha256sum "$tb2" | awk '{print $1}')
assert_eq "$sum1" "$sum2" "tarball reproducibility"

expected_entries="snag-${version}-linux-x86_64/
snag-${version}-linux-x86_64/LICENSE
snag-${version}-linux-x86_64/THIRD_PARTY_NOTICES
snag-${version}-linux-x86_64/gnome-shell/
snag-${version}-linux-x86_64/gnome-shell/${uuid}/
snag-${version}-linux-x86_64/gnome-shell/${uuid}/extension.js
snag-${version}-linux-x86_64/gnome-shell/${uuid}/metadata.json
snag-${version}-linux-x86_64/gnome-shell/${uuid}/popupShortcuts.js
snag-${version}-linux-x86_64/snag
snag-${version}-linux-x86_64/snag.desktop
snag-${version}-linux-x86_64/snag.svg"
actual_entries=$(tar -tzf "$tb1")
assert_eq "$actual_entries" "$expected_entries" "tarball contents"

tar_list=$(tar -tvzf "$tb1")
printf '%s\n' "$tar_list" | grep -q "^-rwxr-xr-x 0/0 .* snag-${version}-linux-x86_64/snag$" \
    || fail "archived snag binary must be 0755 owned by 0/0"
printf '%s\n' "$tar_list" | grep -q "^-rw-r--r-- 0/0 .* snag-${version}-linux-x86_64/snag.desktop$" \
    || fail "archived snag.desktop must be 0644 owned by 0/0"
printf '%s\n' "$tar_list" | grep -q "^-rw-r--r-- 0/0 .* snag-${version}-linux-x86_64/THIRD_PARTY_NOTICES$" \
    || fail "archived THIRD_PARTY_NOTICES must be 0644 owned by 0/0"

tar -xOzf "$tb1" "snag-${version}-linux-x86_64/THIRD_PARTY_NOTICES" | grep -q "tiny-skia" \
    || fail "THIRD_PARTY_NOTICES must include tiny-skia notice"
tar -xOzf "$tb_arm" "snag-${version}-linux-aarch64/THIRD_PARTY_NOTICES" | grep -q "tiny-skia" \
    || fail "aarch64 THIRD_PARTY_NOTICES must include tiny-skia notice"

# Passing --arch different from host without --binary must fail cleanly.
host_arch=$(snag_host_arch)
if [ "$host_arch" = "x86_64" ]; then
    other_arch="aarch64"
else
    other_arch="x86_64"
fi
if sh "$root/packaging/build-tarball.sh" --arch "$other_arch" --out-dir "$work/tb-bad" >/dev/null 2>&1; then
    fail "build-tarball.sh should reject --arch $other_arch without --binary on $host_arch"
fi
printf 'ok: reproducible release tarballs, permissions, third-party notices, and arch guard\n'

# 3. Signed APT repository generation, canonical naming, SHA256 digest, atomic failure safety, and apt-get.
make_mock_deb() {
    deb_ver=$1
    deb_arch=$2
    deb_out=$3
    pkg_dir="$work/mock-deb-${deb_ver}-${deb_arch}"
    mkdir -p "$pkg_dir/DEBIAN" "$pkg_dir/usr/bin"
    cp "$dummy_bin" "$pkg_dir/usr/bin/snag"
    chmod 755 "$pkg_dir/usr/bin/snag"
    cat > "$pkg_dir/DEBIAN/control" <<EOF
Package: snag
Version: ${deb_ver}
Architecture: ${deb_arch}
Maintainer: Snag Maintainers <maintainers@example.com>
Section: graphics
Priority: optional
Description: Screenshot tool test package
EOF
    DPKG_DEB_THREADS_MAX=1 dpkg-deb --root-owner-group --uniform-compression -Zxz -z6 -Snone \
        --build "$pkg_dir" "$deb_out" >/dev/null
}

# Intentionally use a non-canonical input filename (snag.deb) to verify canonical pool naming.
deb_v1_amd64="$work/snag.deb"
deb_v1_arm64="$work/snag_0.1.0_arm64.deb"
deb_v2_amd64="$work/snag_0.2.0_amd64.deb"
deb_v2_arm64="$work/snag_0.2.0_arm64.deb"
make_mock_deb "0.1.0" "amd64" "$deb_v1_amd64"
make_mock_deb "0.1.0" "arm64" "$deb_v1_arm64"
make_mock_deb "0.2.0" "amd64" "$deb_v2_amd64"
make_mock_deb "0.2.0" "arm64" "$deb_v2_arm64"

# Generate passphrase-less Ed25519 signing key.
gpg_nopass="$work/gpg-nopass"
mkdir -p "$gpg_nopass"
chmod 700 "$gpg_nopass"
gnupg_homes="$gnupg_homes $gpg_nopass"
GNUPGHOME="$gpg_nopass" gpg --batch --quiet --gen-key <<'EOF'
%no-protection
Key-Type: eddsa
Key-Curve: ed25519
Key-Usage: cert,sign
Name-Real: Snag APT Test Key
Name-Email: test@example.com
Expire-Date: 1y
%commit
EOF
nopass_key=$(GNUPGHOME="$gpg_nopass" gpg --batch --armor --export-secret-keys)

apt_repo="$work/apt-repo"
# Inherited SOURCE_DATE_EPOCH must not override Release Date:.
SOURCE_DATE_EPOCH=0 APT_GPG_PRIVATE_KEY="$nopass_key" sh "$root/packaging/build-apt-repo.sh" \
    --repo-dir "$apt_repo" "$deb_v1_amd64" "$deb_v1_arm64"
if grep -q '^Date: .* 1970 ' "$apt_repo/dists/stable/Release"; then
    fail "build-apt-repo.sh must not use SOURCE_DATE_EPOCH for Release Date"
fi

# Second release preserves prior .deb in pool/ and Packages.
APT_GPG_PRIVATE_KEY="$nopass_key" sh "$root/packaging/build-apt-repo.sh" \
    --repo-dir "$apt_repo" "$deb_v2_amd64" "$deb_v2_arm64"

[ -f "$apt_repo/.nojekyll" ] || fail "missing .nojekyll"
[ -s "$apt_repo/snag.gpg" ] || fail "missing snag.gpg"
[ -f "$apt_repo/pool/main/s/snag/snag_0.1.0_amd64.deb" ] || fail "v1 amd64 deb missing canonical name in pool"
[ -f "$apt_repo/pool/main/s/snag/snag_0.2.0_amd64.deb" ] || fail "v2 amd64 deb missing from pool"
[ -f "$apt_repo/pool/main/s/snag/snag_0.1.0_arm64.deb" ] || fail "v1 arm64 deb missing from pool"
[ -f "$apt_repo/pool/main/s/snag/snag_0.2.0_arm64.deb" ] || fail "v2 arm64 deb missing from pool"

grep -q '^Hash: SHA256$' "$apt_repo/dists/stable/InRelease" \
    || fail "InRelease must be signed with SHA256 digest"

gpgv --keyring "$apt_repo/snag.gpg" \
    "$apt_repo/dists/stable/Release.gpg" "$apt_repo/dists/stable/Release" >/dev/null 2>&1 \
    || fail "gpgv failed on Release.gpg"
gpgv --keyring "$apt_repo/snag.gpg" \
    "$apt_repo/dists/stable/InRelease" >/dev/null 2>&1 \
    || fail "gpgv failed on InRelease"

grep -q '^Version: 0\.1\.0$' "$apt_repo/dists/stable/main/binary-amd64/Packages" \
    || fail "0.1.0 missing from amd64 Packages"
grep -q '^Version: 0\.2\.0$' "$apt_repo/dists/stable/main/binary-amd64/Packages" \
    || fail "0.2.0 missing from amd64 Packages"
grep -q '^Version: 0\.1\.0$' "$apt_repo/dists/stable/main/binary-arm64/Packages" \
    || fail "0.1.0 missing from arm64 Packages"

# Run install.sh's APT path twice under umask 077 with stub sudo, curl and apt-get and
# /etc/apt redirected to a sandbox, then run apt-get update against the configured source.
apt_sandbox="$work/apt-sandbox"
mkdir -p \
    "$apt_sandbox/etc/apt/sources.list.d" \
    "$apt_sandbox/etc/apt/preferences.d" \
    "$apt_sandbox/var/lib/apt/lists/partial" \
    "$apt_sandbox/var/cache/apt/archives/partial" \
    "$apt_sandbox/var/lib/dpkg"
: > "$apt_sandbox/var/lib/dpkg/status"
: > "$apt_sandbox/etc/apt/sources.list"

apt_install="$work/install-apt.sh"
sed "s|/etc/apt|$apt_sandbox/etc/apt|g" "$root/install.sh" > "$apt_install"

apt_stubs="$work/apt-stubs"
mkdir -p "$apt_stubs"
cat > "$apt_stubs/sudo" <<'EOF'
#!/bin/sh
exec "$@"
EOF
cat > "$apt_stubs/curl" <<'EOF'
#!/bin/sh
set -eu
out=""
url=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o) out=$2; shift 2 ;;
        -*) shift ;;
        *) url=$1; shift ;;
    esac
done
if [ "$url" != "https://andreiilie.github.io/snag/snag.gpg" ]; then
    printf 'unexpected url: %s\n' "$url" >&2
    exit 1
fi
cp "$APT_REPO_DIR/snag.gpg" "$out"
EOF
cat > "$apt_stubs/apt-get" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >> "$APT_GET_LOG"
EOF
chmod 755 "$apt_stubs/sudo" "$apt_stubs/curl" "$apt_stubs/apt-get"

apt_home="$work/apt-home"
apt_log="$work/apt-get.log"
mkdir -p "$apt_home"
# Prints the installer's standard error; its standard output is discarded.
run_apt_install() {
    (
        umask 077
        env -u XDG_BIN_HOME -u XDG_DATA_HOME HOME="$apt_home" APT_REPO_DIR="$apt_repo" \
            APT_GET_LOG="$apt_log" PATH="$apt_stubs:$PATH" sh < "$apt_install" 2>&1 >/dev/null
    )
}

first_err=$(run_apt_install)
assert_eq "$first_err" "" "APT install output on standard error without a user install"

# An earlier user install is named with its removal command, and nothing is deleted.
mkdir -p "$apt_home/.local/bin" "$apt_home/.local/share/applications"
printf 'old\n' > "$apt_home/.local/bin/snag"
printf 'old\n' > "$apt_home/.local/share/applications/snag.desktop"
second_err=$(run_apt_install)
assert_eq "$second_err" "An earlier user install of Snag runs instead of the APT package. Remove it with:
  rm -rf '$apt_home/.local/bin/snag' '$apt_home/.local/share/applications/snag.desktop'" \
    "APT install warning about an earlier user install"
[ -f "$apt_home/.local/bin/snag" ] && [ -f "$apt_home/.local/share/applications/snag.desktop" ] \
    || fail "APT install must not delete user install files"

assert_eq "$(cat "$apt_log")" "update
install -y snag
update
install -y snag" "install.sh apt-get calls"
assert_eq "$(stat -c '%a' "$apt_sandbox/etc/apt/keyrings/snag.gpg")" "644" \
    "install.sh keyring mode under umask 077"
assert_eq "$(stat -c '%a' "$apt_sandbox/etc/apt/sources.list.d/snag.list")" "644" \
    "install.sh APT source list mode under umask 077"
assert_file_eq "$apt_sandbox/etc/apt/keyrings/snag.gpg" "$apt_repo/snag.gpg"
host_deb_arch=$(dpkg --print-architecture)
assert_eq "$(cat "$apt_sandbox/etc/apt/sources.list.d/snag.list")" \
    "deb [arch=$host_deb_arch signed-by=$apt_sandbox/etc/apt/keyrings/snag.gpg] https://andreiilie.github.io/snag stable main" \
    "install.sh APT source list"

# Without root or sudo, the APT path stops and suggests --user.
if [ "$(id -u)" -ne 0 ]; then
    nosudo_bin="$work/nosudo-bin"
    mkdir -p "$nosudo_bin"
    for tool in sh id dpkg; do
        ln -s "$(command -v "$tool")" "$nosudo_bin/$tool"
    done
    ln -s "$apt_stubs/apt-get" "$nosudo_bin/apt-get"
    nosudo_err=$(HOME="$apt_home" PATH="$nosudo_bin" sh < "$apt_install" 2>&1 >/dev/null || true)
    assert_eq "$nosudo_err" \
        "snag install: installing with APT needs root or sudo; rerun as root, or pass --user for a user install" \
        "APT install without root or sudo"
fi

sed -i "s|https://andreiilie.github.io/snag|file://$apt_repo|g" \
    "$apt_sandbox/etc/apt/sources.list.d/snag.list"

apt-get \
    -o "Dir::Etc=$apt_sandbox/etc/apt" \
    -o "Dir::Etc::sourcelist=$apt_sandbox/etc/apt/sources.list" \
    -o "Dir::Etc::sourceparts=$apt_sandbox/etc/apt/sources.list.d" \
    -o "Dir::State=$apt_sandbox/var/lib/apt" \
    -o "Dir::State::status=$apt_sandbox/var/lib/dpkg/status" \
    -o "Dir::Cache=$apt_sandbox/var/cache/apt" \
    -o "APT::Architecture=$host_deb_arch" \
    -o "Acquire::AllowInsecureRepositories=false" \
    update >/dev/null 2>&1 || fail "apt-get update failed on signed APT repo"

policy=$(apt-cache \
    -o "Dir::Etc=$apt_sandbox/etc/apt" \
    -o "Dir::Etc::sourcelist=$apt_sandbox/etc/apt/sources.list" \
    -o "Dir::Etc::sourceparts=$apt_sandbox/etc/apt/sources.list.d" \
    -o "Dir::State=$apt_sandbox/var/lib/apt" \
    -o "Dir::State::status=$apt_sandbox/var/lib/dpkg/status" \
    -o "Dir::Cache=$apt_sandbox/var/cache/apt" \
    -o "APT::Architecture=$host_deb_arch" \
    policy snag)
printf '%s\n' "$policy" | grep -q 'Candidate: 0\.2\.0' || fail "apt-cache did not select 0.2.0"
printf '%s\n' "$policy" | grep -q '0\.1\.0' || fail "apt-cache did not retain 0.1.0"

# Passphrase-protected key test + failed update leaves existing signed repo intact.
gpg_pass="$work/gpg-pass"
mkdir -p "$gpg_pass"
chmod 700 "$gpg_pass"
gnupg_homes="$gnupg_homes $gpg_pass"
GNUPGHOME="$gpg_pass" gpg --batch --quiet --pinentry-mode loopback --passphrase "test-secret-pass" \
    --gen-key <<'EOF'
Key-Type: eddsa
Key-Curve: ed25519
Key-Usage: cert,sign
Name-Real: Snag Protected Test Key
Name-Email: protected@example.com
Expire-Date: 1y
Passphrase: test-secret-pass
%commit
EOF
pass_key=$(GNUPGHOME="$gpg_pass" gpg --batch --pinentry-mode loopback \
    --passphrase "test-secret-pass" --armor --export-secret-keys)

apt_repo_pass="$work/apt-repo-pass"
APT_GPG_PRIVATE_KEY="$pass_key" APT_GPG_PASSPHRASE="test-secret-pass" \
    sh "$root/packaging/build-apt-repo.sh" --repo-dir "$apt_repo_pass" "$deb_v1_amd64"
gpgv --keyring "$apt_repo_pass/snag.gpg" "$apt_repo_pass/dists/stable/InRelease" >/dev/null 2>&1 \
    || fail "gpgv failed on passphrase-signed InRelease"

if APT_GPG_PRIVATE_KEY="$pass_key" APT_GPG_PASSPHRASE="wrong-pass" \
    sh "$root/packaging/build-apt-repo.sh" --repo-dir "$apt_repo_pass" "$deb_v2_amd64" \
    >/dev/null 2>&1; then
    fail "build-apt-repo.sh should fail with wrong passphrase"
fi
gpgv --keyring "$apt_repo_pass/snag.gpg" "$apt_repo_pass/dists/stable/InRelease" >/dev/null 2>&1 \
    || fail "existing InRelease corrupted after failed signing"
gpgv --keyring "$apt_repo_pass/snag.gpg" \
    "$apt_repo_pass/dists/stable/Release.gpg" "$apt_repo_pass/dists/stable/Release" >/dev/null 2>&1 \
    || fail "existing Release corrupted after failed signing"
[ ! -f "$apt_repo_pass/pool/main/s/snag/snag_0.2.0_amd64.deb" ] \
    || fail "failed update leaked v2 deb into existing pool"

# Reject unrequested --key-file flag even when given a valid regular key file.
valid_key_file="$work/valid-signing.key"
printf '%s\n' "$nopass_key" > "$valid_key_file"
key_file_err=$(
    APT_GPG_PRIVATE_KEY="$nopass_key" sh "$root/packaging/build-apt-repo.sh" \
        --repo-dir "$work/apt-bad-opt" --key-file "$valid_key_file" "$deb_v1_amd64" 2>&1 || true
)
printf '%s\n' "$key_file_err" | grep -q 'Unknown argument: --key-file' \
    || fail "expected unknown --key-file error, got: $key_file_err"

if (unset APT_GPG_PRIVATE_KEY; sh "$root/packaging/build-apt-repo.sh" \
    --repo-dir "$work/apt-nokey" "$deb_v1_amd64" >/dev/null 2>&1); then
    fail "build-apt-repo.sh should fail without signing key"
fi
printf 'ok: signed APT repository, atomic signing safety, install.sh APT path, and apt-get verification\n'

# 4. install.sh --user end-to-end (fresh install, atomic upgrade, dir guard, checksum, arch guard), and the
#    user install without --user where apt-get is missing (wget [following]).
if [ "$host_arch" = "x86_64" ]; then
    tb_host=$tb1
else
    tb_host=$tb_arm
fi

release_dir="$work/fake-release"
mkdir -p "$release_dir"
cp "$tb_host" "$release_dir/"
(cd "$release_dir" && sha256sum "$(basename "$tb_host")" > SHA256SUMS)

stub_bin="$work/stub-bin"
mkdir -p "$stub_bin"
cat > "$stub_bin/curl" <<'EOF'
#!/bin/sh
set -eu
out=""
write_out=""
url=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o) out=$2; shift 2 ;;
        -w) write_out=$2; shift 2 ;;
        -*) shift ;;
        *) url=$1; shift ;;
    esac
done
case "$url" in
    */releases/latest)
        if [ -n "$write_out" ]; then
            printf 'https://github.com/AndreiIlie/snag/releases/tag/v%s' "$FAKE_RELEASE_VERSION"
        fi
        ;;
    */releases/download/*)
        name=${url##*/}
        cp "$FAKE_RELEASE_DIR/$name" "$out"
        ;;
    *)
        printf 'unexpected url: %s\n' "$url" >&2
        exit 1
        ;;
esac
EOF
chmod 755 "$stub_bin/curl"

user_home="$work/user-home"
user_tmp="$work/user-tmp"
mkdir -p "$user_home" "$user_tmp"

# Simulate `curl ... | sh -s -- --user` via stdin.
HOME="$user_home" \
XDG_BIN_HOME="$user_home/.local/bin" \
XDG_DATA_HOME="$user_home/.local/share" \
TMPDIR="$user_tmp" \
FAKE_RELEASE_DIR="$release_dir" \
FAKE_RELEASE_VERSION="$version" \
PATH="$stub_bin:$PATH" \
sh -s -- --user < "$root/install.sh" >/dev/null

[ -x "$user_home/.local/bin/snag" ] || fail "snag binary not installed or not executable"
assert_eq "$("$user_home/.local/bin/snag")" "snag-dummy-v1" "installed binary execution"
assert_file_eq "$user_home/.local/share/applications/snag.desktop" "$root/packaging/snag.desktop"
assert_file_eq "$user_home/.local/share/icons/hicolor/scalable/apps/snag.svg" "$root/packaging/snag.svg"
for f in $SNAG_GNOME_EXT_FILES; do
    assert_file_eq \
        "$user_home/.local/share/gnome-shell/extensions/$uuid/$f" \
        "$root/packaging/gnome-shell/$uuid/$f"
done

leftovers=$(find "$user_tmp" -mindepth 1)
assert_eq "$leftovers" "" "install.sh left temporary files behind"

# Atomic upgrade test: keep a hard link to the v1 inode to prove it is NOT overwritten in place.
ln "$user_home/.local/bin/snag" "$user_home/.local/bin/snag-v1-hardlink"
old_inode=$(stat -c '%i' "$user_home/.local/bin/snag")

dummy_bin_v2="$work/snag-dummy-v2"
cat > "$dummy_bin_v2" <<'EOF'
#!/bin/sh
printf 'snag-dummy-v2\n'
EOF
chmod 755 "$dummy_bin_v2"
tb_v2=$(SOURCE_DATE_EPOCH=1700000001 sh "$root/packaging/build-tarball.sh" \
    --binary "$dummy_bin_v2" --arch "$host_arch" --out-dir "$work/tb_v2")
cp -f "$tb_v2" "$release_dir/"
(cd "$release_dir" && sha256sum "$(basename "$tb_v2")" > SHA256SUMS)

HOME="$user_home" \
XDG_BIN_HOME="$user_home/.local/bin" \
XDG_DATA_HOME="$user_home/.local/share" \
TMPDIR="$user_tmp" \
FAKE_RELEASE_DIR="$release_dir" \
FAKE_RELEASE_VERSION="$version" \
PATH="$stub_bin:$PATH" \
sh -s -- --user < "$root/install.sh" >/dev/null

new_inode=$(stat -c '%i' "$user_home/.local/bin/snag")
[ "$old_inode" != "$new_inode" ] || fail "upgrade overwrote binary in place instead of atomic rename"
assert_eq "$("$user_home/.local/bin/snag-v1-hardlink")" "snag-dummy-v1" "old inode modified during upgrade"
assert_eq "$("$user_home/.local/bin/snag")" "snag-dummy-v2" "upgraded binary execution"

# Verify install.sh discovers extension UUID dynamically and reads tarball name from SHA256SUMS.
custom_uuid="custom-ext@example.invalid"
custom_ver="1.0.0-rc--1"
custom_norm_tb="snag-1.0.0.rc.1-linux-${host_arch}.tar.gz"
custom_stage="$work/custom-ext/snag-${custom_ver}-linux-${host_arch}"
mkdir -p "$custom_stage/gnome-shell/$custom_uuid"
cp "$dummy_bin_v2" "$custom_stage/snag"
cp "$root/packaging/snag.desktop" "$custom_stage/snag.desktop"
cp "$root/packaging/snag.svg" "$custom_stage/snag.svg"
for f in $SNAG_GNOME_EXT_FILES; do
    cp "$root/packaging/gnome-shell/$uuid/$f" "$custom_stage/gnome-shell/$custom_uuid/$f"
done
cat > "$custom_stage/gnome-shell/$custom_uuid/metadata.json" <<EOF
{
    "uuid": "$custom_uuid",
    "name": "Custom Snag Extension",
    "shell-version": ["50"]
}
EOF

custom_rel="$work/custom-release"
mkdir -p "$custom_rel"
tar -C "$work/custom-ext" -czf "$custom_rel/$custom_norm_tb" "snag-${custom_ver}-linux-${host_arch}"
(cd "$custom_rel" && sha256sum "$custom_norm_tb" > SHA256SUMS)
custom_home="$work/custom-home"
mkdir -p "$custom_home"
custom_out=$(
    HOME="$custom_home" \
    TMPDIR="$user_tmp" \
    FAKE_RELEASE_DIR="$custom_rel" \
    FAKE_RELEASE_VERSION="$custom_ver" \
    PATH="$stub_bin:$PATH" \
    sh -s -- --user < "$root/install.sh"
)
[ -f "$custom_home/.local/share/gnome-shell/extensions/$custom_uuid/extension.js" ] \
    || fail "install.sh did not discover extension UUID from archive"
printf '%s\n' "$custom_out" | grep -q "gnome-extensions enable $custom_uuid" \
    || fail "install.sh enable hint did not use discovered extension UUID"

# Existing directory at destination path must fail cleanly without dropping temp files inside it.
dir_home="$work/dir-dest-home"
mkdir -p "$dir_home/.local/bin/snag"
if HOME="$dir_home" \
    XDG_BIN_HOME="$dir_home/.local/bin" \
    XDG_DATA_HOME="$dir_home/.local/share" \
    TMPDIR="$user_tmp" \
    FAKE_RELEASE_DIR="$release_dir" \
    FAKE_RELEASE_VERSION="$version" \
    PATH="$stub_bin:$PATH" \
    sh -s -- --user < "$root/install.sh" >/dev/null 2>&1; then
    fail "install.sh should fail when destination binary path is a directory"
fi
dir_contents=$(find "$dir_home/.local/bin/snag" -mindepth 1)
assert_eq "$dir_contents" "" "install.sh placed a file inside destination directory"

# Checksum mismatch must fail and leave existing binary intact.
printf '0000000000000000000000000000000000000000000000000000000000000000  %s\n' \
    "$(basename "$tb_v2")" > "$release_dir/SHA256SUMS"
if HOME="$user_home" \
    XDG_BIN_HOME="$user_home/.local/bin" \
    XDG_DATA_HOME="$user_home/.local/share" \
    TMPDIR="$user_tmp" \
    FAKE_RELEASE_DIR="$release_dir" \
    FAKE_RELEASE_VERSION="$version" \
    PATH="$stub_bin:$PATH" \
    sh -s -- --user < "$root/install.sh" >/dev/null 2>&1; then
    fail "install.sh should reject SHA-256 mismatch"
fi
assert_eq "$("$user_home/.local/bin/snag")" "snag-dummy-v2" "binary preserved after checksum failure"

# Restore valid SHA256SUMS and test wget fallback including GNU Wget's "[following]" status line.
# Without apt-get on PATH and without --user, install.sh still installs for the user.
(cd "$release_dir" && sha256sum "$(basename "$tb_v2")" > SHA256SUMS)
wget_bin="$work/wget-bin"
mkdir -p "$wget_bin"
for tool in sh awk chmod cp dirname mkdir mktemp mv rm sha256sum tar tr uname gzip; do
    ln -s "$(command -v "$tool")" "$wget_bin/$tool"
done
cat > "$wget_bin/wget" <<'EOF'
#!/bin/sh
set -eu
out=""
spider=0
url=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        -qO) out=$2; shift 2 ;;
        -O) out=$2; shift 2 ;;
        --spider) spider=1; shift ;;
        --max-redirect=*|-S|-q) shift ;;
        *) url=$1; shift ;;
    esac
done
if [ "$spider" -eq 1 ]; then
    printf '  Location: https://github.com/AndreiIlie/snag/releases/tag/v%s\r\n' \
        "$FAKE_RELEASE_VERSION" >&2
    printf 'Location: https://github.com/AndreiIlie/snag/releases/tag/v%s [following]\n' \
        "$FAKE_RELEASE_VERSION" >&2
    exit 0
fi
name=${url##*/}
cp "$FAKE_RELEASE_DIR/$name" "$out"
EOF
chmod 755 "$wget_bin/wget"

wget_home="$work/wget-home"
mkdir -p "$wget_home"
HOME="$wget_home" \
TMPDIR="$user_tmp" \
FAKE_RELEASE_DIR="$release_dir" \
FAKE_RELEASE_VERSION="$version" \
PATH="$wget_bin" \
sh < "$root/install.sh" >/dev/null
assert_eq "$("$wget_home/.local/bin/snag")" "snag-dummy-v2" "wget fallback install"

# Unsupported architecture must fail specifically at the architecture check.
bad_arch_bin="$work/bad-arch-bin"
mkdir -p "$bad_arch_bin"
cat > "$bad_arch_bin/uname" <<'EOF'
#!/bin/sh
if [ "${1:-}" = "-s" ]; then
    printf 'Linux\n'
else
    printf 'i686\n'
fi
EOF
chmod 755 "$bad_arch_bin/uname"
arch_err=$(
    HOME="$user_home" \
    FAKE_RELEASE_DIR="$release_dir" \
    FAKE_RELEASE_VERSION="$version" \
    PATH="$bad_arch_bin:$stub_bin:$PATH" \
    sh -s -- --user < "$root/install.sh" 2>&1 >/dev/null || true
)
printf '%s\n' "$arch_err" | grep -q 'unsupported architecture: i686' \
    || fail "expected unsupported architecture error, got: $arch_err"

printf 'ok: install.sh --user fresh install, atomic upgrade, dynamic UUID, dir guard, checksum, arch guard, non-Debian wget install\n'
printf 'ALL DISTRIBUTION TESTS PASSED\n'
