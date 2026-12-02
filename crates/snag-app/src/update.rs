//! `snag update`: reinstalls the latest release over a user install with the
//! installer bundled at build time, and leaves package installs to their
//! package manager.

use std::{
    env,
    error::Error,
    ffi::OsStr,
    io::{self, Write},
    path::Path,
    process::Command,
};

/// The installer this binary was built with. It downloads the release with
/// curl or wget and checks it against the release's SHA256SUMS.
const INSTALLER: &str = include_str!("../../../install.sh");

pub fn run() -> Result<(), Box<dyn Error>> {
    let exe = env::current_exe()?;
    if package_managed(&exe) {
        writeln!(
            io::stdout(),
            "{} belongs to a system package. Update it with your package manager, \
             for example: sudo apt update && sudo apt upgrade",
            exe.display()
        )?;
        return Ok(());
    }
    // The installer writes `<folder>/snag`, which replaces this binary only when
    // it has that name. A symlink to it already resolved to its target here.
    if exe.file_name() != Some(OsStr::new("snag")) {
        return Err(format!(
            "update only replaces an executable named snag, and this one is {}",
            exe.display()
        )
        .into());
    }
    let status = installer(&exe).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("update failed ({status})").into())
    }
}

/// Executables under `/usr`, outside `/usr/local`, belong to the system's
/// packages.
fn package_managed(exe: &Path) -> bool {
    exe.starts_with("/usr") && !exe.starts_with("/usr/local")
}

/// Runs the bundled installer in user mode, installing over `exe`'s folder.
fn installer(exe: &Path) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", INSTALLER, "sh", "--user"]);
    if let Some(dir) = exe.parent() {
        command.env("XDG_BIN_HOME", dir);
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_binaries_under_usr_outside_usr_local_are_package_managed() {
        assert!(package_managed(Path::new("/usr/bin/snag")));
        assert!(!package_managed(Path::new("/usr/local/bin/snag")));
        assert!(!package_managed(Path::new("/home/user/.local/bin/snag")));
    }
}
