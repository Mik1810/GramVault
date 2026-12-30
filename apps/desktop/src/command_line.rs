//! `gramvault cli …` on Linux (#128): the command line program beside this one
//! takes over, and no window opens. The AppImage is one file that starts only
//! this program, so there it is the way in; it works in the other packages too.
//! On Windows this program has no console to answer in.
use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::Command,
};

const WORD: &str = "cli";
const PROGRAM: &str = "gramvault-cli";

/// What to run in place of the window, for the command line `args`, this
/// program first. `started_in` is where the user was: the launcher of an
/// AppImage moves elsewhere, and relative paths must still mean the same.
fn asked(
    mut args: impl Iterator<Item = OsString>,
    exe: &Path,
    started_in: Option<PathBuf>,
) -> Option<Command> {
    if args.nth(1)? != OsStr::new(WORD) {
        return None;
    }
    let mut command = Command::new(exe.with_file_name(PROGRAM));
    command.args(args);
    if let Some(folder) = started_in {
        command.current_dir(folder);
    }
    Some(command)
}

/// Returns only when the window is to be opened.
pub fn take_over() {
    use std::os::unix::process::CommandExt;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    // Set by the AppImage runtime.
    let started_in = std::env::var_os("APPIMAGE")
        .and_then(|_| std::env::var_os("OWD"))
        .map(PathBuf::from);
    if let Some(mut command) = asked(std::env::args_os(), &exe, started_in) {
        let error = command.exec();
        eprintln!("GramVault: {PROGRAM} cannot be started: {error}");
        std::process::exit(4);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(args: &[&str], started_in: Option<&str>) -> Option<Command> {
        asked(
            args.iter().map(OsString::from),
            Path::new("/usr/bin/gramvault"),
            started_in.map(PathBuf::from),
        )
    }

    #[test]
    fn only_the_first_word_hands_over_to_the_program_beside() {
        assert!(command(&["gramvault"], None).is_none());
        assert!(command(&["gramvault", "--quit"], None).is_none());
        assert!(command(&["gramvault", "--quit", "cli"], None).is_none());
        let found = command(&["gramvault", "cli", "list", "--path", "/a b"], None).unwrap();
        assert_eq!(found.get_program(), "/usr/bin/gramvault-cli");
        assert!(found.get_args().eq(["list", "--path", "/a b"]));
        assert_eq!(found.get_current_dir(), None);
    }

    #[test]
    fn relative_paths_start_where_the_user_was() {
        let found = command(&["gramvault", "cli", "archives"], Some("/home/me")).unwrap();
        assert_eq!(found.get_current_dir(), Some(Path::new("/home/me")));
    }
}
