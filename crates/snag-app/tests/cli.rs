use std::{path::Path, process::Command};

#[test]
fn full_requires_a_destination_before_reading_config() {
    let result = Command::new(env!("CARGO_BIN_EXE_snag"))
        .arg("full")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("HOME")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("--output") && stderr.contains("--copy"),
        "{stderr}"
    );
}

#[test]
fn reports_missing_display_for_gui_and_full_capture() {
    let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    for args in [&[][..], &["gui"], &["full", "--copy"]] {
        let result = Command::new(env!("CARGO_BIN_EXE_snag"))
            .args(args)
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent/snag-test-bus",
            )
            .env("XDG_CONFIG_HOME", &config)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains("WAYLAND_DISPLAY and DISPLAY"), "{stderr}");
    }
}

#[test]
fn clipboard_helper_reports_no_display_before_loading_config() {
    use snag_core::{export::encode_png, image::RgbaImage};
    use std::{io::Write, os::unix::process::CommandExt, process::Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_snag"))
        .process_group(0)
        .arg("--serve-clipboard")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("HOME")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let png = encode_png(&RgbaImage::new(1, 1, vec![255; 4]).unwrap(), None).unwrap();
    child.stdin.take().unwrap().write_all(&png).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let status = String::from_utf8(output.stdout).unwrap();
    assert!(
        status.starts_with("error: ") && status.contains("WAYLAND_DISPLAY"),
        "{status}"
    );
    assert_eq!(status.lines().count(), 1);
}

#[test]
fn clipboard_helper_rejects_truncated_png_before_checking_display() {
    use snag_core::{export::encode_png, image::RgbaImage};
    use std::{io::Write, os::unix::process::CommandExt, process::Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_snag"))
        .process_group(0)
        .arg("--serve-clipboard")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("HOME")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let png = encode_png(&RgbaImage::new(1, 1, vec![255; 4]).unwrap(), None).unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&png[..png.len() - 1])
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let status = String::from_utf8(output.stdout).unwrap();
    assert_eq!(status, "error: incomplete or invalid PNG input\n");
}

#[test]
fn clipboard_helper_must_run_alone() {
    for flag in ["full", "--copy", "--delay", "--help"] {
        let result = Command::new(env!("CARGO_BIN_EXE_snag"))
            .args(["--serve-clipboard", flag])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2));
    }
}

/// Serves a fake v9.9.9 release from `FAKE_RELEASE_DIR` the way install.sh
/// calls curl.
const CURL_STUB: &str = r#"#!/bin/sh
set -eu
out=""
url=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o) out=$2; shift 2 ;;
        -w) shift 2 ;;
        -*) shift ;;
        *) url=$1; shift ;;
    esac
done
case "$url" in
    */releases/latest) printf 'https://github.com/AndreiIlie/snag/releases/tag/v9.9.9' ;;
    */releases/download/v9.9.9/*) cp "$FAKE_RELEASE_DIR/${url##*/}" "$out" ;;
    *) printf 'unexpected url: %s\n' "$url" >&2; exit 1 ;;
esac
"#;

struct TestDir(std::path::PathBuf);

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn update_replaces_a_user_install_with_the_latest_release() {
    use std::{env, fs, os::unix::fs::PermissionsExt};
    let dir = TestDir(env::temp_dir().join(format!("snag-update-test-{}", std::process::id())));
    let [bin, home, stubs, release, stage, tmp] =
        ["bin", "home", "stubs", "release", "stage", "tmp"].map(|name| dir.0.join(name));
    let name = format!("snag-9.9.9-linux-{}", env::consts::ARCH);
    let ext = stage
        .join(&name)
        .join("gnome-shell/snag-window-bounds@andreiilie.github.io");
    for path in [&bin, &home, &stubs, &release, &ext, &tmp] {
        fs::create_dir_all(path).unwrap();
    }
    let executable = |path: &Path, text: &str| {
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    let snag = bin.join("snag");
    fs::copy(env!("CARGO_BIN_EXE_snag"), &snag).unwrap();
    executable(&stage.join(&name).join("snag"), "#!/bin/sh\necho updated\n");
    for file in ["snag.desktop", "snag.svg"] {
        fs::write(stage.join(&name).join(file), file).unwrap();
    }
    for file in ["metadata.json", "extension.js"] {
        fs::write(ext.join(file), file).unwrap();
    }
    let packed = Command::new("sh")
        .args([
            "-c",
            r#"tar -C "$1" -czf "$2/$3.tar.gz" "$3" && cd "$2" && sha256sum "$3.tar.gz" > SHA256SUMS"#,
            "sh",
        ])
        .args([&stage, &release])
        .arg(&name)
        .status()
        .unwrap();
    assert!(packed.success());
    executable(&stubs.join("curl"), CURL_STUB);

    let result = Command::new(&snag)
        .arg("update")
        .env(
            "PATH",
            format!("{}:{}", stubs.display(), env::var("PATH").unwrap()),
        )
        .env("HOME", &home)
        .env("TMPDIR", &tmp)
        .env("FAKE_RELEASE_DIR", &release)
        .env_remove("XDG_BIN_HOME")
        .env_remove("XDG_DATA_HOME")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(Command::new(&snag).output().unwrap().stdout, b"updated\n");
    let data = home.join(".local/share");
    assert!(data.join("applications/snag.desktop").is_file());
    assert!(
        data.join("gnome-shell/extensions/snag-window-bounds@andreiilie.github.io/extension.js")
            .is_file()
    );
}

#[test]
fn update_refuses_a_binary_not_named_snag() {
    use std::{env, fs, os::unix::fs::symlink};
    let dir =
        TestDir(env::temp_dir().join(format!("snag-update-name-test-{}", std::process::id())));
    let [renamed, opt, linked] = ["renamed", "opt", "linked"].map(|name| dir.0.join(name));
    for path in [&renamed, &opt, &linked] {
        fs::create_dir_all(path).unwrap();
    }
    fs::copy(env!("CARGO_BIN_EXE_snag"), renamed.join("snag-portable")).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_snag"), opt.join("snag-0.1.0")).unwrap();
    symlink(opt.join("snag-0.1.0"), linked.join("snag")).unwrap();
    for (run, folder) in [
        (renamed.join("snag-portable"), &renamed),
        (linked.join("snag"), &opt),
    ] {
        let result = Command::new(&run)
            .arg("update")
            .env("PATH", &dir.0)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains("named snag"), "{stderr}");
        assert!(!folder.join("snag").exists());
    }
}
