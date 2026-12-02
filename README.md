# Snag

Snag captures your Linux desktop and lets you crop and annotate the image before saving or copying a PNG. A background helper keeps the image available to paste after the overlay closes.

## Installation

### Quick install (Linux, no sudo)

```sh
curl -fsSL https://raw.githubusercontent.com/AndreiIlie/snag/main/install.sh | sh
```

This downloads the latest Linux release (`x86_64` or `aarch64`), verifies its SHA-256 checksum, and installs `snag` to `~/.local/bin/snag` along with the desktop launcher, icon, and optional GNOME Shell extension under `~/.local/share/`. Include `~/.local/bin` in your desktop session's `PATH` so launchers and shortcuts can find `snag`.

### Debian or Ubuntu (APT repository)

```sh
sudo install -dm755 /etc/apt/keyrings
(key=$(mktemp); trap 'rm -f "$key"' 0; curl -fsSL https://andreiilie.github.io/snag/snag.gpg -o "$key" && sudo install -m644 "$key" /etc/apt/keyrings/snag.gpg)
(list=$(mktemp); trap 'rm -f "$list"' 0; printf 'deb [arch=%s signed-by=/etc/apt/keyrings/snag.gpg] https://andreiilie.github.io/snag stable main\n' "$(dpkg --print-architecture)" > "$list" && sudo install -m644 "$list" /etc/apt/sources.list.d/snag.list)
sudo apt update && sudo apt install snag
```

The package installs the binary, Snag launcher, icon, copyright notices, and optional Snag Window Bounds extension for GNOME Shell 50, and receives updates through `apt upgrade`.

### Build from source

Build from a checkout with a current stable Rust toolchain (including Cargo) and a C linker.

```sh
git clone https://github.com/AndreiIlie/snag.git
cd snag
```

#### Debian or Ubuntu package

Install Git, a C toolchain and `dpkg-dev` on the build machine. With Rust installed, run the following from the checkout.

```sh
sudo apt install build-essential dpkg-dev
deb=$(packaging/build-deb.sh) && sudo apt install "$deb"
```

The script prints the exact package path under `target/deb/` (or `$CARGO_TARGET_DIR/deb/`). The package installs the binary, Snag launcher, icon, copyright notices and optional Snag Window Bounds extension for GNOME Shell 50.

Two builds from the same commit produce byte-identical packages with the same architecture, toolchain, system libraries, packaging tools and `SOURCE_DATE_EPOCH`, even when the checkout and target directories differ. By default the script uses the commit timestamp. Build on the oldest release you intend to support because the package records its required glibc version. For example, a package requiring glibc 2.43 from Ubuntu 26.04 cannot run on Ubuntu 24.04 with glibc 2.39.

#### Single binary

```sh
cargo build --release --locked
install -Dm755 target/release/snag ~/.local/bin/snag
```

Include `~/.local/bin` in your desktop session's `PATH` so launchers and shortcuts can find `snag`. To add the launcher and icon for your account, run these commands.

```sh
install -Dm644 packaging/snag.desktop "${XDG_DATA_HOME:-$HOME/.local/share}/applications/snag.desktop"
install -Dm644 packaging/snag.svg "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps/snag.svg"
```

### Desktop requirements

Wayland capture uses the Screenshot portal. Install `xdg-desktop-portal` and the backend for your session.

| Desktop | Portal packages |
| --- | --- |
| GNOME | `xdg-desktop-portal-gnome` |
| KDE Plasma | `xdg-desktop-portal-kde` |
| Sway | `xdg-desktop-portal-wlr` and `grim` for capture, `xdg-desktop-portal-gtk` for the save dialog |
| Hyprland | `xdg-desktop-portal-hyprland` and `grim` for capture, `xdg-desktop-portal-gtk` for the save dialog |

X11 captures directly. The interactive save dialog uses the FileChooser portal on both X11 and Wayland.

Window selection works directly on X11, Sway, Hyprland and Niri. On Niri, a window needs a reported viewport position. Niri 26.04 reports these for floating windows. Drag to select in Niri Overview or on an output where a fullscreen window makes visibility uncertain. On other desktops, or whenever Snag cannot identify the window under the pointer, drag to select.

On GNOME Wayland, enable **Snag Window Bounds** for your account in **Extensions** after installing with `install.sh` or the Debian package. It provides window selection and lets [Snag's shortcut](#gnome) capture open Shell menus. If it is missing, sign out and back in. To enable it from a terminal in your session, run this command.

```sh
gnome-extensions enable snag-window-bounds@andreiilie.github.io
```

While the extension is enabled, apps permitted to contact GNOME Shell on your session bus can request window positions and sizes in stacking order. The reply contains geometry only. To recognize Snag's shortcut, the extension also reads your keyboard shortcuts from GNOME Settings and keeps them within GNOME Shell. Disable the extension in **Extensions** to withdraw access.

## Usage

| Command | Result |
| --- | --- |
| `snag` or `snag gui` | Open the annotation overlay. |
| `snag --delay 1500` | Wait 1.5 seconds before capturing and opening the overlay. |
| `snag gui --output shot.png --copy` | Save writes to the given path and also copies the PNG. |
| `snag full --copy` | Copy the full screen without opening the overlay. |
| `snag full --output shot.png` | Write the full screen to a PNG. Add `--copy` to copy it too. |

Hover over a window to see its blue outline. Click the window button to select its whole frame from the screenshot, including anything covering it. You can also drag a custom rectangle. With `--accept-on-select`, releasing the button or finishing the drag immediately copies or saves the crop.

The bottom-center bar appears before you select a region, including with `--accept-on-select`. **All screens** copies the full screenshot. When Snag displays separate monitor windows, **Monitor** copies the active monitor. Both buttons copy and close the overlay even when you supply `--output`. **Cancel** closes the overlay without copying or saving.

Use **Enter** or **Ctrl+C** to copy, **Ctrl+S** to save and **Esc** to cancel. **Ctrl+M** copies the whole monitor under the pointer when Snag can identify its part of the screenshot. **Ctrl+A** copies all screens. Both shortcuts close the overlay after copying. While editing a text annotation, Enter finishes editing first. Save opens a file chooser unless you supplied `--output`. Full-screen capture requires `--output` or `--copy`.

When Snag runs without a terminal, such as from a launcher or shortcut, a failed capture also shows a desktop notification.

## Configuration

Create `$XDG_CONFIG_HOME/snag/config.toml`, or `~/.config/snag/config.toml` when using the default config directory. All settings are optional.

```toml
[capture]
delay_ms = 0

[save]
directory = "~/Pictures/Screenshots"
filename = "screenshot-%Y%m%d-%H%M%S"
```

`--delay` overrides `delay_ms`. The save directory presets the chooser's folder. Use an absolute path or one beginning with `~/`, and create the folder beforehand. Omit it to let the chooser pick its folder.

The filename template presets the suggested name using local time at capture. The default shown above produces names like `screenshot-20260709-140503.png`. Snag appends `.png`. Use `%Y` for year, `%m` for month, `%d` for day, `%H` for 24-hour hour, `%M` for minutes, `%S` for seconds and `%%` for a literal percent sign.

## Global Print shortcut

### GNOME

Open **Settings → Keyboard → View and Customize Shortcuts → Custom Shortcuts**. Add a shortcut named **Snag** with command `snag`. Choose **Set Shortcut**, press **Print**, confirm reassignment from the built-in screenshot tool if prompted, then choose **Add**. [GNOME shortcut guide](https://help.gnome.org/gnome-help/keyboard-shortcuts-set.html)

GNOME ignores custom shortcuts while a Shell menu is open. With [Snag Window Bounds](#desktop-requirements) enabled, Snag's shortcut also works while a top bar or desktop menu, an app folder or GNOME's screenshot tool is open. The screenshot includes the open menu, which closes when Snag's overlay appears so your first click goes to Snag. The shortcut's command must run Snag directly, such as `snag` or `/usr/bin/snag --accept-on-select`. When the extension can't confirm that the keys belong to Snag alone, for example because another shortcut uses them too, GNOME handles the key press as usual. The first capture may show a permission prompt that closes the menu. After allowing it, reopen the menu and press the shortcut again.

If GNOME denies a capture from the shortcut, check that the Snag desktop entry is installed. On systems where the portal identifies the app as `snag`, you can grant that app screenshot access for your account and retry. Run this in your desktop session if you want that persistent permission. [Portal permission store](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.impl.portal.PermissionStore.html)

```sh
dbus-send --session --print-reply --dest=org.freedesktop.impl.portal.PermissionStore \
  /org/freedesktop/impl/portal/PermissionStore org.freedesktop.impl.portal.PermissionStore.SetPermission \
  string:screenshot boolean:true string:screenshot string:snag array:string:yes
```

### KDE Plasma

In Plasma 6 open **System Settings → Keyboard → Shortcuts**. Find Spectacle and clear its **Print** shortcut. Choose **Add New → Application** and select Snag, or choose **Command or Script** and enter `snag`. Assign **Print** and apply. In Plasma 5.27, open **System Settings → Shortcuts** and use **Add Application** or **Add Command**.

### Sway

Add this binding to `~/.config/sway/config`, replacing any existing Print binding, then run `swaymsg reload`.

```text
bindsym Print exec snag
```

### Hyprland

In a Lua configuration (Hyprland 0.55 and later), bind Print to Snag as follows. [Hyprland bindings](https://wiki.hypr.land/0.55.0/configuring/basics/binds/)

```lua
hl.bind("Print", hl.dsp.exec_cmd("snag"))
```

For a hyprlang configuration, use this line in `hyprland.conf`.

```ini
bind = , Print, exec, snag
```

Snag is released under the [MIT license](LICENSE).
