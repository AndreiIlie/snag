use clap::{CommandFactory, Parser, Subcommand, error::ErrorKind};
use std::{ffi::OsString, path::PathBuf};

#[derive(Debug, Parser)]
#[command(name = "snag", about = "Capture and annotate screenshots")]
struct Args {
    #[command(subcommand)]
    mode: Option<Mode>,

    /// Write the captured PNG to this file.
    #[arg(long, global = true, value_name = "PATH")]
    output: Option<PathBuf>,

    /// Copy the captured PNG to the clipboard.
    #[arg(long, global = true)]
    copy: bool,

    /// Wait this many milliseconds before capturing.
    #[arg(long, global = true, value_name = "MS")]
    delay: Option<u64>,

    /// Copy or save the selected region on mouse release (GUI only).
    #[arg(long, global = true)]
    accept_on_select: bool,
}

#[derive(Debug, Subcommand)]
enum Mode {
    /// Open the interactive overlay.
    Gui,
    /// Capture the full screen.
    Full,
    /// Update a user install to the latest release.
    Update,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Gui {
        output: Option<PathBuf>,
        copy: bool,
        delay_ms: Option<u64>,
        accept_on_select: bool,
    },
    ServeClipboard,
    Full {
        destination: Destination,
        delay_ms: Option<u64>,
    },
    Update,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Destination {
    File { path: PathBuf, copy: bool },
    Clipboard,
}

impl Command {
    pub fn parse_from<I, T>(args: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
        if args.iter().skip(1).any(|arg| arg == "--serve-clipboard") {
            return if args.len() == 2 {
                Ok(Self::ServeClipboard)
            } else {
                Err(Args::command().error(
                    ErrorKind::ArgumentConflict,
                    "--serve-clipboard must be used alone",
                ))
            };
        }
        let args = Args::try_parse_from(args)?;
        if matches!(args.mode, Some(Mode::Update)) {
            return if args.output.is_none()
                && !args.copy
                && args.delay.is_none()
                && !args.accept_on_select
            {
                Ok(Self::Update)
            } else {
                Err(Args::command().error(
                    ErrorKind::ArgumentConflict,
                    "update takes no capture options",
                ))
            };
        }
        if !matches!(args.mode, Some(Mode::Full)) {
            return Ok(Self::Gui {
                output: args.output,
                copy: args.copy,
                delay_ms: args.delay,
                accept_on_select: args.accept_on_select,
            });
        }
        if args.accept_on_select {
            return Err(Args::command().error(
                ErrorKind::ArgumentConflict,
                "--accept-on-select requires the overlay",
            ));
        }
        let destination = match (args.output, args.copy) {
            (Some(path), copy) => Destination::File { path, copy },
            (None, true) => Destination::Clipboard,
            (None, false) => {
                let mut cli = Args::command();
                cli.build();
                return Err(cli
                    .find_subcommand_mut("full")
                    .expect("full subcommand")
                    .error(
                        ErrorKind::MissingRequiredArgument,
                        "full requires --output <PATH> or --copy",
                    ));
            }
        };
        Ok(Self::Full {
            destination,
            delay_ms: args.delay,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modes_and_flags() {
        assert_eq!(
            Command::parse_from(["snag"]).unwrap(),
            Command::Gui {
                output: None,
                copy: false,
                delay_ms: None,
                accept_on_select: false,
            }
        );
        assert_eq!(
            Command::parse_from(["snag", "gui", "--output", "shot", "--delay", "2", "--copy"])
                .unwrap(),
            Command::Gui {
                output: Some("shot".into()),
                copy: true,
                delay_ms: Some(2),
                accept_on_select: false,
            }
        );
        let cmd =
            Command::parse_from(["snag", "--copy", "full", "--output", "shot", "--delay", "0"])
                .unwrap();
        assert_eq!(
            cmd,
            Command::Full {
                destination: Destination::File {
                    path: "shot".into(),
                    copy: true
                },
                delay_ms: Some(0)
            }
        );
    }

    #[test]
    fn parses_accept_on_select_in_both_overlay_invocations() {
        for args in [
            &["snag", "--accept-on-select"][..],
            &["snag", "gui", "--accept-on-select"],
            &["snag", "--accept-on-select", "gui"],
        ] {
            assert_eq!(
                Command::parse_from(args).unwrap(),
                Command::Gui {
                    output: None,
                    copy: false,
                    delay_ms: None,
                    accept_on_select: true,
                }
            );
        }
    }

    #[test]
    fn parses_update_only_without_capture_options() {
        assert_eq!(
            Command::parse_from(["snag", "update"]).unwrap(),
            Command::Update
        );
        for args in [
            &["snag", "update", "--copy"][..],
            &["snag", "--output", "shot", "update"],
            &["snag", "update", "--delay", "0"],
            &["snag", "update", "--accept-on-select"],
        ] {
            assert_eq!(Command::parse_from(args).unwrap_err().exit_code(), 2);
        }
    }

    #[test]
    fn invalid_arguments_exit_two() {
        for args in [
            &["snag", "full"][..],
            &["snag", "--delay", "soon"],
            &["snag", "full", "--delay", "-1", "--copy"],
            &["snag", "full", "--copy", "--accept-on-select"],
        ] {
            assert_eq!(Command::parse_from(args).unwrap_err().exit_code(), 2);
        }
    }
}
