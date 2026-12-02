use crate::{
    cli::{Command, Destination},
    clock::Clock,
    report,
    run::{Choice, OverlayWindow, RunError, SaveDialog, run, save_png, write_file_with},
};
use snag_core::{
    config::Config,
    export::{decode_png, encode_png},
    geometry::{PixelRect, Point, ScaleFactor},
    image::RgbaImage,
    overlay::{Key, Overlay},
    platform::{
        CaptureError, ClipboardBackend, ClipboardError, FakeCapture, MemoryClipboard, Screenshot,
    },
    toolbar::Action,
    view::View,
};
use std::{
    env, fs,
    io::{self, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

struct Unused;
impl OverlayWindow for Unused {
    fn choose(
        self,
        _: &Screenshot,
        _: Option<Action>,
    ) -> Result<Choice, Box<dyn std::error::Error>> {
        panic!("unexpected overlay")
    }
}
impl SaveDialog for Unused {
    fn path(
        self,
        _: Option<&Path>,
        _: &str,
    ) -> Result<Option<PathBuf>, Box<dyn std::error::Error>> {
        panic!("unexpected save dialog")
    }
}
impl OverlayWindow for Choice {
    fn choose(
        self,
        _: &Screenshot,
        accept_on_select: Option<Action>,
    ) -> Result<Choice, Box<dyn std::error::Error>> {
        assert_eq!(accept_on_select, None);
        Ok(self)
    }
}
fn choice(action: Action, crop: Option<PixelRect>) -> Choice {
    Choice {
        action,
        crop,
        annotations: Default::default(),
    }
}
impl SaveDialog for Option<PathBuf> {
    fn path(
        self,
        _: Option<&Path>,
        _: &str,
    ) -> Result<Option<PathBuf>, Box<dyn std::error::Error>> {
        Ok(self)
    }
}

pub(crate) struct TempDir(pub(crate) PathBuf);

impl TempDir {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!("snag-test-{}-{id}", process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("could not create test directory: {e}"),
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn screenshot() -> Screenshot {
    Screenshot {
        image: RgbaImage::new(2, 1, vec![255, 0, 0, 128, 8, 9, 10, 255]).unwrap(),
        scale: ScaleFactor::ONE,
    }
}

fn file_command(path: PathBuf, copy: bool) -> Command {
    Command::Full {
        destination: Destination::File { path, copy },
        delay_ms: None,
    }
}

#[test]
fn loads_config_with_defaults_and_reports_file_errors_by_path() {
    let dir = TempDir::new();
    let path = dir.0.join("config.toml");
    assert_eq!(Config::load(&path).unwrap().capture.delay_ms, 0);
    for (text, delay) in [
        ("", 0),
        ("[capture]\n", 0),
        ("[capture]\ndelay_ms = 25", 25),
    ] {
        fs::write(&path, text).unwrap();
        assert_eq!(Config::load(&path).unwrap().capture.delay_ms, delay);
    }
    for text in ["[capture", "other = 1", "[capture]\ndelay = 1"] {
        fs::write(&path, text).unwrap();
        let error = Config::load(&path).unwrap_err().to_string();
        assert!(error.contains(path.to_str().unwrap()), "{error}");
    }
    assert!(
        Config::load(&dir.0)
            .unwrap_err()
            .to_string()
            .contains(dir.0.to_str().unwrap())
    );
}

#[test]
fn saves_and_copies_the_same_png_and_honors_delay_precedence() {
    let dir = TempDir::new();
    let output = dir.0.join("capture.png");
    fs::write(&output, vec![0; 1000]).unwrap();
    let shot = screenshot();
    let expected = encode_png(&shot.image, None).unwrap();
    let mut capture = FakeCapture::new(Ok(shot));
    let mut clipboard = MemoryClipboard::default();
    let config = Config::parse("[capture]\ndelay_ms = 50").unwrap();
    let mut sleeps = Vec::new();
    run(
        file_command(output.clone(), false),
        &config,
        &mut capture,
        &mut clipboard,
        Unused,
        Unused,
        Clock::system(|d| sleeps.push(d)),
    )
    .unwrap();
    assert_eq!(fs::read(&output).unwrap(), expected);
    assert!(clipboard.png().is_none());

    let command = Command::parse_from(["snag", "full", "--copy", "--delay", "11"]).unwrap();
    run(
        command,
        &config,
        &mut capture,
        &mut clipboard,
        Unused,
        Unused,
        Clock::system(|d| sleeps.push(d)),
    )
    .unwrap();
    assert_eq!(clipboard.png(), Some(expected.as_slice()));
    assert_eq!(
        sleeps,
        [Duration::from_millis(50), Duration::from_millis(11)]
    );
    assert_eq!(capture.calls(), 2);
}

#[test]
fn capture_failure_preserves_destinations_and_skips_the_overlay() {
    let dir = TempDir::new();
    let output = dir.0.join("capture.png");
    let mut capture = FakeCapture::new(Err(CaptureError("capture denied".into())));
    let mut clipboard = MemoryClipboard::default();
    clipboard.set_png(b"previous").unwrap();
    let error = run(
        file_command(output.clone(), true),
        &Config::default(),
        &mut capture,
        &mut clipboard,
        Unused,
        Unused,
        Clock::system(|_| {}),
    )
    .unwrap_err();
    assert!(error.to_string().contains("capture denied"));
    assert!(!output.exists());
    assert_eq!(clipboard.png(), Some(b"previous".as_slice()));
    assert!(matches!(
        run(
            Command::parse_from(["snag"]).unwrap(),
            &Config::default(),
            &mut capture,
            &mut clipboard,
            Unused,
            Unused,
            Clock::system(|_| {})
        ),
        Err(RunError::Capture(_))
    ));
    assert_eq!(capture.calls(), 2);
}

#[test]
fn attempts_both_destinations_and_reports_each_failure() {
    let dir = TempDir::new();
    let missing = dir.0.join("missing/shot.png");
    let output = dir.0.join("shot.png");
    let shot = screenshot();
    let expected = encode_png(&shot.image, None).unwrap();
    let mut capture = FakeCapture::new(Ok(shot));
    let mut clipboard = MemoryClipboard::default();
    let mut save_and_copy = |path, clipboard: &mut MemoryClipboard| {
        run(
            file_command(path, true),
            &Config::default(),
            &mut capture,
            clipboard,
            Unused,
            Unused,
            Clock::system(|_| {}),
        )
        .unwrap_err()
        .to_string()
    };
    let error = save_and_copy(missing.clone(), &mut clipboard);
    assert!(error.contains(missing.to_str().unwrap()));
    assert_eq!(clipboard.png(), Some(expected.as_slice()));
    clipboard.error = Some(ClipboardError("clipboard unavailable".into()));
    assert!(save_and_copy(output.clone(), &mut clipboard).contains("clipboard unavailable"));
    assert_eq!(fs::read(output).unwrap(), expected);
    let error = save_and_copy(missing.clone(), &mut clipboard);
    assert!(error.contains(missing.to_str().unwrap()) && error.contains("clipboard unavailable"));
}

#[test]
fn gui_copy_encodes_the_selected_capture_pixels_and_honors_delay() {
    let shot = screenshot();
    let mut capture = FakeCapture::new(Ok(shot.clone()));
    let mut clipboard = MemoryClipboard::default();
    let config = Config::parse("[capture]\ndelay_ms = 51").unwrap();
    for (crop, delay_ms, wait) in [(PixelRect::new(0, 0, 1, 1), Some(12), 12), (None, None, 51)] {
        let mut slept = None;
        run(
            Command::Gui {
                output: None,
                copy: false,
                delay_ms,
                accept_on_select: false,
            },
            &config,
            &mut capture,
            &mut clipboard,
            choice(Action::Copy, crop),
            Unused,
            Clock::system(|d| slept = Some(d)),
        )
        .unwrap();
        assert_eq!(slept, Some(Duration::from_millis(wait)));
        let image = decode_png(clipboard.png().unwrap()).unwrap();
        assert_eq!(
            image,
            crop.map_or_else(|| shot.image.clone(), |r| shot.image.crop(r).unwrap())
        );
    }
}

#[test]
fn gui_save_uses_output_or_the_selected_path_and_can_also_copy() {
    let dir = TempDir::new();
    let file = dir.0.join("as typed");
    let shot = screenshot();
    let crop = PixelRect::new(1, 0, 2, 1);
    let png = encode_png(&shot.image, crop).unwrap();
    let mut capture = FakeCapture::new(Ok(shot));
    let mut clipboard = MemoryClipboard::default();
    let gui = |output, copy| Command::Gui {
        output,
        copy,
        delay_ms: None,
        accept_on_select: false,
    };
    let save = || choice(Action::Save, crop);
    run(
        gui(None, false),
        &Config::default(),
        &mut capture,
        &mut clipboard,
        save(),
        Some(file.clone()),
        Clock::system(|_| {}),
    )
    .unwrap();
    assert_eq!(fs::read(&file).unwrap(), png);
    assert!(clipboard.png().is_none());
    fs::remove_file(&file).unwrap();
    run(
        gui(Some(file.clone()), true),
        &Config::default(),
        &mut capture,
        &mut clipboard,
        save(),
        Unused,
        Clock::system(|_| {}),
    )
    .unwrap();
    assert_eq!(fs::read(&file).unwrap(), png);
    assert_eq!(clipboard.png(), Some(png.as_slice()));
    clipboard.error = Some(ClipboardError("lost clipboard".into()));
    let missing = dir.0.join("missing/shot");
    let error = run(
        gui(Some(missing.clone()), true),
        &Config::default(),
        &mut capture,
        &mut clipboard,
        save(),
        Unused,
        Clock::system(|_| {}),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains(missing.to_str().unwrap()) && error.contains("lost clipboard"));
}

struct PresetDialog;
impl SaveDialog for PresetDialog {
    fn path(
        self,
        directory: Option<&Path>,
        name: &str,
    ) -> Result<Option<PathBuf>, Box<dyn std::error::Error>> {
        assert_eq!(directory, Some(Path::new("/pictures")));
        assert_eq!(name, "shot-2026-04.png");
        Ok(None)
    }
}

#[test]
fn save_dialog_receives_configured_folder_and_name_at_capture_time() {
    use std::time::UNIX_EPOCH;
    let clock = Clock {
        sleep: |_| {},
        now: || UNIX_EPOCH,
        local_time: |instant| {
            assert_eq!(instant, UNIX_EPOCH);
            Ok(snag_core::filename::LocalTime {
                year: 2026,
                month: 4,
                day: 5,
                hour: 6,
                minute: 7,
                second: 8,
            })
        },
    };
    let result = run(
        Command::parse_from(["snag"]).unwrap(),
        &Config::parse("[save]\ndirectory = '/pictures'\nfilename = 'shot-%Y-%m'").unwrap(),
        &mut FakeCapture::new(Ok(screenshot())),
        &mut MemoryClipboard::default(),
        choice(Action::Save, None),
        PresetDialog,
        clock,
    );
    assert!(matches!(result, Err(RunError::Cancelled)));
}

#[test]
fn failed_local_time_conversion_still_delivers_requested_copy() {
    let mut clock = Clock::system(|_| {});
    clock.local_time = |_| Err(io::Error::other("unavailable"));
    let mut clipboard = MemoryClipboard::default();
    let result = run(
        Command::parse_from(["snag", "--copy"]).unwrap(),
        &Config::default(),
        &mut FakeCapture::new(Ok(screenshot())),
        &mut clipboard,
        choice(Action::Save, None),
        Unused,
        clock,
    );
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("local capture time")
    );
    assert_eq!(
        clipboard.png(),
        Some(encode_png(&screenshot().image, None).unwrap().as_slice())
    );
}

#[test]
fn cancelling_the_overlay_or_dialog_preserves_destinations() {
    let dir = TempDir::new();
    let path = dir.0.join("existing.png");
    fs::write(&path, b"original").unwrap();
    let mut capture = FakeCapture::new(Ok(screenshot()));
    let mut clipboard = MemoryClipboard::default();
    clipboard.set_png(b"previous").unwrap();
    for (action, output) in [(Action::Cancel, Some(path.clone())), (Action::Save, None)] {
        let error = run(
            Command::Gui {
                output,
                copy: true,
                delay_ms: None,
                accept_on_select: false,
            },
            &Config::default(),
            &mut capture,
            &mut clipboard,
            choice(action, None),
            None,
            Clock::system(|_| {}),
        )
        .unwrap_err();
        assert!(matches!(error, RunError::Cancelled));
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(clipboard.png(), Some(&b"previous"[..]));
    }
}

struct SelectRegion {
    cancel: bool,
}

impl OverlayWindow for SelectRegion {
    fn choose(
        self,
        shot: &Screenshot,
        accept_on_select: Option<Action>,
    ) -> Result<Choice, Box<dyn std::error::Error>> {
        let capture = (shot.image.width(), shot.image.height());
        let view = View::fit(capture, (160, 80)).unwrap();
        let mut overlay =
            Overlay::new(view, ScaleFactor::ONE).with_accept_on_select(accept_on_select);
        overlay.pointer_moved_at(0, Point { x: 0., y: 0. });
        overlay.press();
        overlay.pointer_moved_at(0, Point { x: 80., y: 79. });
        let (_, action) = if self.cancel {
            overlay.key(Key::Escape)
        } else {
            overlay.release()
        };
        Ok(Choice {
            action: action.expect("gesture should finish the overlay"),
            crop: overlay.crop(),
            annotations: overlay.into_document(),
        })
    }
}

#[test]
fn gui_accept_on_select_delivers_the_crop_to_the_requested_destinations() {
    let dir = TempDir::new();
    let shot = screenshot();
    let expected = encode_png(&shot.image, PixelRect::new(0, 0, 1, 1)).unwrap();
    let mut capture = FakeCapture::new(Ok(shot));
    for (save, copy) in [(false, false), (false, true), (true, false), (true, true)] {
        let path = dir.0.join(format!("shot-{save}-{copy}.png"));
        let mut clipboard = MemoryClipboard::default();
        run(
            Command::Gui {
                output: save.then(|| path.clone()),
                copy,
                delay_ms: None,
                accept_on_select: true,
            },
            &Config::default(),
            &mut capture,
            &mut clipboard,
            SelectRegion { cancel: false },
            Unused,
            Clock::system(|_| {}),
        )
        .unwrap();
        assert_eq!(
            clipboard.png(),
            (!save || copy).then_some(expected.as_slice())
        );
        if save {
            assert_eq!(fs::read(path).unwrap(), expected);
        } else {
            assert!(!path.exists());
        }
    }
}

#[test]
fn gui_accept_on_select_escape_preserves_file_and_clipboard() {
    let dir = TempDir::new();
    let path = dir.0.join("existing.png");
    fs::write(&path, b"original").unwrap();
    let mut clipboard = MemoryClipboard::default();
    clipboard.set_png(b"previous").unwrap();
    let result = run(
        Command::Gui {
            output: Some(path.clone()),
            copy: true,
            delay_ms: None,
            accept_on_select: true,
        },
        &Config::default(),
        &mut FakeCapture::new(Ok(screenshot())),
        &mut clipboard,
        SelectRegion { cancel: true },
        Unused,
        Clock::system(|_| {}),
    );
    assert!(matches!(result, Err(RunError::Cancelled)));
    assert_eq!(fs::read(path).unwrap(), b"original");
    assert_eq!(clipboard.png(), Some(&b"previous"[..]));
}

#[test]
fn launcher_delivers_full_payload_and_returns_while_helper_is_alive() {
    use crate::clipboard::launch::HelperClipboard;
    use rustix::process::{Pid, Signal, WaitOptions, kill_process, waitpid};
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    let program = dir.0.join("helper");
    fs::write(
        &program,
        r#"#!/bin/sh
test "$1" = --serve-clipboard || exit 2
cat > "$0.png" || exit 1
echo $$ > "$0.pid"
echo ready
exec sleep 10
"#,
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let mut clipboard = HelperClipboard {
        program: program.clone(),
    };
    let payload: Vec<u8> = (0..2_000_000).map(|i| (i % 251) as u8).collect();
    clipboard.set_png(&payload).unwrap();
    let pid = fs::read_to_string(program.with_extension("pid")).unwrap();
    let pid = Pid::from_raw(pid.trim().parse().unwrap()).unwrap();
    assert!(waitpid(Some(pid), WaitOptions::NOHANG).unwrap().is_none());
    kill_process(pid, Signal::TERM).unwrap();
    waitpid(Some(pid), WaitOptions::empty()).unwrap();
    assert_eq!(fs::read(program.with_extension("png")).unwrap(), payload);
}

#[test]
fn launcher_reports_helper_errors_and_silent_exit() {
    use crate::clipboard::launch::HelperClipboard;
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new();
    let mut helper = HelperClipboard {
        program: dir.0.join("helper"),
    };
    let long_error = "selection unavailable. ".repeat(512);
    let report_long_error = format!("printf 'error: %s\\n' '{long_error}'");
    for (script, expected) in [
        (
            "echo 'error: selection unavailable'",
            "selection unavailable",
        ),
        (report_long_error.as_str(), long_error.as_str()),
        ("exit 1", "before reporting ownership"),
    ] {
        fs::write(
            &helper.program,
            format!("#!/bin/sh\ncat >/dev/null\n{script}\n"),
        )
        .unwrap();
        fs::set_permissions(&helper.program, fs::Permissions::from_mode(0o700)).unwrap();
        let error = helper.set_png(b"png").unwrap_err();
        assert!(error.0.contains(expected), "{error}");
    }
}

#[test]
fn gui_copy_and_save_deliver_the_drawn_annotation_in_the_crop() {
    use snag_core::annotation::Tool;
    let image = RgbaImage::new(128, 96, [15, 25, 35, 255].repeat(128 * 96)).unwrap();
    let mut capture = FakeCapture::new(Ok(Screenshot {
        image,
        scale: ScaleFactor::ONE,
    }));
    let mut overlay = Overlay::new(View::fit((128, 96), (128, 96)).unwrap(), ScaleFactor::ONE);
    let drag = |o: &mut Overlay, start: (f64, f64), end: (f64, f64)| {
        o.pointer_moved_at(
            0,
            Point {
                x: start.0,
                y: start.1,
            },
        );
        o.press();
        o.pointer_moved_at(0, Point { x: end.0, y: end.1 });
        o.release();
    };
    drag(&mut overlay, (10., 10.), (110., 76.));
    overlay.key(Key::Tool(Tool::Line));
    drag(&mut overlay, (30., 45.), (90., 45.));
    let crop = overlay.crop();
    let doc = overlay.into_document();
    let dir = TempDir::new();
    let file = dir.0.join("annotated.png");
    let mut clipboard = MemoryClipboard::default();
    for action in [Action::Copy, Action::Save] {
        run(
            Command::Gui {
                output: Some(file.clone()),
                copy: false,
                delay_ms: None,
                accept_on_select: false,
            },
            &Config::default(),
            &mut capture,
            &mut clipboard,
            Choice {
                action,
                crop,
                annotations: doc.clone(),
            },
            Unused,
            Clock::system(|_| {}),
        )
        .unwrap();
        let bytes = match action {
            Action::Copy => clipboard.png().unwrap().to_vec(),
            _ => fs::read(&file).unwrap(),
        };
        let result = decode_png(&bytes).unwrap();
        assert_eq!((result.width(), result.height()), (100, 66));
        let i = (35 * 100 + 50) * 4;
        assert_eq!(&result.pixels()[i..i + 4], &[255, 0, 0, 255]);
    }
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn failed_save_keeps_the_existing_file_and_removes_the_temp_file() {
    let dir = TempDir::new();
    let path = dir.0.join("shot.png");
    fs::write(&path, b"old").unwrap();
    let error = write_file_with(&path, |file| {
        file.write_all(b"partial")?;
        Err(io::Error::other("disk full"))
    })
    .unwrap_err();
    assert_eq!(error.to_string(), "disk full");
    assert_eq!(fs::read(&path).unwrap(), b"old");
    assert_eq!(entries(&dir.0), ["shot.png"]);

    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    // CAP_DAC_OVERRIDE, as when tests run as root, can write read-only files.
    if fs::OpenOptions::new().write(true).open(&path).is_err() {
        let error = save_png(&path, b"new").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(mode(&path), 0o444);
        assert_eq!(entries(&dir.0), ["shot.png"]);
    }
}

#[test]
fn save_creates_and_replaces_regular_files_keeping_their_permissions() {
    let dir = TempDir::new();
    let path = dir.0.join("shot.png");
    save_png(&path, b"new").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"new");
    for permissions in [0o600, 0o666] {
        fs::set_permissions(&path, fs::Permissions::from_mode(permissions)).unwrap();
        write_file_with(&path, |file| {
            assert_eq!(file.metadata()?.permissions().mode() & 0o777, 0o600);
            file.write_all(b"replaced")
        })
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"replaced");
        assert_eq!(mode(&path), permissions);
    }
    assert_eq!(entries(&dir.0), ["shot.png"]);
}

#[test]
fn save_writes_devices_and_symlink_targets_in_place() {
    save_png(Path::new("/dev/null"), b"png").unwrap();
    let dir = TempDir::new();
    let target = dir.0.join("target.png");
    let link = dir.0.join("link.png");
    fs::write(&target, b"old").unwrap();
    symlink(&target, &link).unwrap();
    save_png(&link, b"new").unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"new");
    assert_eq!(fs::read_link(&link).unwrap(), target);
    assert_eq!(entries(&dir.0), ["link.png", "target.png"]);
}

#[test]
fn save_keeps_the_access_acl_of_the_replaced_file() {
    use rustix::{fs::XattrFlags, io::Errno};
    const ACCESS_ACL: &str = "system.posix_acl_access";
    const DEFAULT_ACL: &str = "system.posix_acl_default";
    let dir = TempDir::new();
    // Files must not inherit an access ACL from a default ACL on TMPDIR.
    match rustix::fs::removexattr(&dir.0, DEFAULT_ACL) {
        Ok(()) | Err(Errno::NODATA | Errno::NOTSUP) => {}
        Err(e) => panic!("could not clear the default ACL: {e}"),
    }
    let path = dir.0.join("shot.png");
    fs::write(&path, b"old").unwrap();
    // Permissions of user::, group::, mask:: and other:: entries.
    let encode = |perms: [u16; 4]| {
        let mut acl = 2u32.to_le_bytes().to_vec();
        for (tag, perm) in [0x01u16, 0x04, 0x10, 0x20].into_iter().zip(perms) {
            acl.extend(tag.to_le_bytes());
            acl.extend(perm.to_le_bytes());
            acl.extend(u32::MAX.to_le_bytes());
        }
        acl
    };
    // Mode 0o640 without group access.
    let acl = encode([6, 0, 4, 0]);
    match rustix::fs::setxattr(&path, ACCESS_ACL, &acl, XattrFlags::empty()) {
        Err(Errno::NOTSUP) => return,
        result => result.unwrap(),
    }
    assert_eq!(mode(&path), 0o640);
    save_png(&path, b"new").unwrap();
    let mut copied = [0; 256];
    let len = rustix::fs::getxattr(&path, ACCESS_ACL, &mut copied).unwrap();
    assert_eq!(copied[..len], acl);
    assert_eq!(mode(&path), 0o640);
    assert_eq!(fs::read(&path).unwrap(), b"new");

    let plain = dir.0.join("plain.png");
    fs::write(&plain, b"old").unwrap();
    let default = encode([6, 4, 4, 0]);
    rustix::fs::setxattr(&dir.0, DEFAULT_ACL, &default, XattrFlags::empty()).unwrap();
    save_png(&plain, b"new").unwrap();
    let inherited = rustix::fs::getxattr(&plain, ACCESS_ACL, &mut copied);
    assert_eq!(inherited, Err(Errno::NODATA));
    assert_eq!(fs::read(&plain).unwrap(), b"new");
}

#[test]
fn report_notifies_capture_failures_only_without_a_terminal() {
    let capture = RunError::Capture(CaptureError("Screenshot portal: denied".into()));
    let line = "snag: screen capture failed: Screenshot portal: denied\n";
    let mut notified = Vec::new();
    let mut stderr = Vec::new();
    report(&capture, false, &mut stderr, |summary, body| {
        notified.push((summary.to_owned(), body.to_owned()));
        Ok(())
    });
    assert_eq!(String::from_utf8(stderr).unwrap(), line);
    assert_eq!(
        notified,
        [(
            "Screen capture failed".to_owned(),
            "Screenshot portal: denied".to_owned()
        )]
    );

    let mut stderr = Vec::new();
    report(&capture, true, &mut stderr, |_, _| {
        panic!("terminal run notified")
    });
    assert_eq!(String::from_utf8(stderr).unwrap(), line);

    let mut stderr = Vec::new();
    report(&capture, false, &mut stderr, |_, _| {
        Err("no session bus".into())
    });
    assert_eq!(
        String::from_utf8(stderr).unwrap(),
        format!("{line}snag: could not show a desktop notification: no session bus\n")
    );
}

#[test]
fn report_never_notifies_cancellation_or_other_errors() {
    let errors: [Box<dyn std::error::Error>; 5] = [
        Box::new(RunError::Cancelled),
        Box::new(RunError::Overlay("no display".into())),
        Box::new(RunError::Export(decode_png(b"invalid PNG").unwrap_err())),
        Box::new(RunError::Destinations {
            save: Some("could not save shot.png: denied".into()),
            clipboard: Some(ClipboardError("helper exited".into())),
        }),
        Box::new(io::Error::other("invalid config")),
    ];
    for error in errors {
        let mut stderr = Vec::new();
        report(error.as_ref(), false, &mut stderr, |_, _| {
            panic!("{error} notified")
        });
        assert_eq!(
            String::from_utf8(stderr).unwrap(),
            format!("snag: {error}\n")
        );
    }
}
