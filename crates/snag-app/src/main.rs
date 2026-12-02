mod capture;
mod cli;
mod clipboard;
mod clock;
mod file_uri;
mod monitors;
mod notify;
mod overlay;
mod run;
mod save_dialog;
mod session;
#[cfg(test)]
mod tests;
mod update;
mod windows;

use cli::Command;
use run::RunError;
use snag_core::config::{Config, config_path};
use std::{
    env,
    error::Error,
    io::{self, IsTerminal, Write},
    process::ExitCode,
    thread,
};

fn execute(command: Command) -> Result<(), Box<dyn Error>> {
    if command == Command::ServeClipboard {
        return clipboard::serve::run();
    }
    if command == Command::Update {
        return update::run();
    }
    let config = Config::load(&config_path()?)?;
    let session = session::Session::current();
    run::run(
        command,
        &config,
        &mut capture::Capture::from(session),
        &mut clipboard::launch::HelperClipboard {
            program: env::current_exe()?,
        },
        overlay::FullscreenOverlay(session),
        save_dialog::Portal,
        clock::Clock::system(thread::sleep),
    )?;
    Ok(())
}

fn main() -> ExitCode {
    let command = Command::parse_from(env::args_os()).unwrap_or_else(|e| e.exit());
    match execute(command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            report(
                e.as_ref(),
                io::stderr().is_terminal(),
                &mut io::stderr(),
                notify::desktop,
            );
            ExitCode::FAILURE
        }
    }
}

fn report(
    error: &(dyn Error + 'static),
    terminal: bool,
    stderr: &mut impl Write,
    notify: impl FnOnce(&str, &str) -> Result<(), Box<dyn Error>>,
) {
    let _ = writeln!(stderr, "snag: {error}");
    if !terminal
        && let Some(RunError::Capture(e)) = error.downcast_ref()
        && let Err(e) = notify("Screen capture failed", &e.0)
    {
        let _ = writeln!(stderr, "snag: could not show a desktop notification: {e}");
    }
}
