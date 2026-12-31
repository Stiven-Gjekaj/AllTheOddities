//! The command line of AllTheOddities.
//!
//! The binary is one line that calls [`run`]. Everything else is here, so a
//! test reaches each part of it.

pub mod ask;
pub mod block;
pub mod cli;
pub mod ctx;
pub mod exit;
pub mod host;
pub mod net;
pub mod oddities;
pub mod oddity;
pub mod profile;
pub mod qr;
pub mod run;
pub mod session;
pub mod state;
#[cfg(test)]
pub mod testing;
pub mod version;
pub mod winreg;

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Run the command that the person typed, and give the exit code.
pub fn run() -> i32 {
    // odd update on Windows leaves the old binary beside the new one.
    if cfg!(windows)
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = std::fs::remove_file(exe.with_file_name("odd.old.exe"));
    }
    let argv: Vec<OsString> = std::env::args_os().collect();
    let flag = |f: &str| argv.iter().any(|a| a == f);
    let mut env = unicode(std::env::vars_os());
    let home = home_of(&env).unwrap_or_default();
    let host = host::Host::current();
    let (sudo_home, shell) = sudo_person(&env, host.os, &run::HostRunner);
    let home = sudo_home.unwrap_or(home);
    if let Some(shell) = shell {
        env.insert("SHELL".into(), shell);
    }
    let state_dir = match host.os {
        host::Os::Windows => env
            .get("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"))
            .join("odd")
            .join("state"),
        _ => home.join(".local").join("state").join("odd"),
    };
    let ask: Box<dyn ask::Ask> = if flag("--yes") {
        Box::new(ask::Defaults)
    } else {
        ask::Terminal::open()
    };
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut ctx = ctx::Ctx {
        home,
        state_dir,
        env,
        root: None,
        program: program(std::env::current_exe().ok(), host.os),
        host,
        is_admin: host::is_admin(),
        system_change: false,
        http: &net::HostHttp,
        runner: &run::HostRunner,
        ask: ask.as_ref(),
        dry_run: false,
        out: &mut out,
    };
    oddity::dispatch(argv, &mut ctx, oddity::ODDITIES) as i32
}

/// The name of this program for a command line: its full path when `sudo` does
/// not find it. On Linux, `sudo` looks only in the folders of the system.
fn program(exe: Option<PathBuf>, os: host::Os) -> String {
    const SYSTEM: [&str; 6] = [
        "/usr/local/sbin",
        "/usr/local/bin",
        "/usr/sbin",
        "/usr/bin",
        "/sbin",
        "/bin",
    ];
    match exe {
        Some(exe) if os != host::Os::Windows => {
            if SYSTEM.iter().any(|dir| exe == Path::new(dir).join("odd")) {
                "odd".into()
            } else {
                exe.to_string_lossy().into_owned()
            }
        }
        _ => "odd".into(),
    }
}

/// The variables that are Unicode text. `odd` needs no other one, and
/// `std::env::vars` stops the program at the first of them.
fn unicode(vars: impl IntoIterator<Item = (OsString, OsString)>) -> HashMap<String, String> {
    vars.into_iter()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect()
}

/// The home directory. A part of a path is not one: `odd` would write its files
/// into the present directory.
fn home_of(env: &HashMap<String, String>) -> Option<PathBuf> {
    ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(|name| env.get(*name).map(PathBuf::from))
        .find(|path| path.is_absolute())
}

/// Under sudo, the home directory and the shell of the person who ran sudo.
/// sudo sets `HOME` and `SHELL` to those of root on most hosts.
fn sudo_person(
    env: &HashMap<String, String>,
    os: host::Os,
    runner: &dyn run::Runner,
) -> (Option<PathBuf>, Option<String>) {
    let Some(user) = env.get("SUDO_USER") else {
        return (None, None);
    };
    let ask = |program: &str, args: &[&str]| {
        let out = runner.run(program, args).ok().filter(|o| o.success());
        out.map(|o| o.stdout.trim().to_owned()).unwrap_or_default()
    };
    let full = |text: Option<&str>| text.filter(|t| t.starts_with('/')).map(str::to_owned);
    if os == host::Os::MacOs {
        let home = format!("/Users/{user}");
        let line = ask("/usr/bin/dscl", &[".", "-read", &home, "UserShell"]);
        let shell = full(line.strip_prefix("UserShell:").map(str::trim));
        return (Some(home.into()), shell);
    }
    let line = ask("getent", &["passwd", user]);
    let mut fields = line.split(':').skip(5);
    let home = full(fields.next());
    (home.map(PathBuf::from), full(fields.next()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::run::Output;
    use crate::testing::FakeRunner;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        let own = |(k, v): &(&str, &str)| ((*k).to_owned(), (*v).to_owned());
        pairs.iter().map(own).collect()
    }

    #[cfg(unix)]
    #[test]
    fn a_variable_that_is_not_unicode_is_left_out() {
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(vec![0xe9]);
        let vars = [("A".into(), bad), ("B".into(), "b".into())];
        assert_eq!(unicode(vars), env(&[("B", "b")]));
    }

    #[cfg(unix)]
    #[test]
    fn the_home_is_the_first_full_path() {
        let home = |pairs: &[(&str, &str)]| home_of(&env(pairs));
        let user = ("USERPROFILE", "/u");
        assert_eq!(home(&[("HOME", "/h"), user]), Some("/h".into()));
        assert_eq!(home(&[("HOME", ""), user]), Some("/u".into()));
        assert_eq!(home(&[("HOME", "x")]), None);
        assert_eq!(home(&[]), None);
    }

    #[test]
    fn under_sudo_the_home_and_the_shell_are_of_the_person() {
        let sudo = env(&[("SUDO_USER", "ann"), ("SHELL", "/bin/bash")]);
        let runner = FakeRunner::default();
        let line = "ann:x:1000:1000:Ann:/data/ann:/usr/bin/fish\n";
        runner.answer("getent", &["passwd", "ann"], Output::ok(line));
        let read = ["/usr/bin/dscl", ".", "-read", "/Users/ann", "UserShell"];
        runner.answer(read[0], &read[1..], Output::ok("UserShell: /bin/zsh\n"));
        assert_eq!(
            sudo_person(&sudo, Os::Linux, &runner),
            (Some("/data/ann".into()), Some("/usr/bin/fish".into()))
        );
        assert_eq!(
            sudo_person(&sudo, Os::MacOs, &runner),
            (Some("/Users/ann".into()), Some("/bin/zsh".into()))
        );
    }

    #[test]
    fn without_sudo_no_command_runs() {
        let runner = FakeRunner::default();
        assert_eq!(sudo_person(&env(&[]), Os::Linux, &runner), (None, None));
        assert!(runner.calls().is_empty());
    }

    #[test]
    fn a_program_that_sudo_does_not_find_has_its_full_path() {
        let name = |exe: &str, os| program(Some(exe.into()), os);
        assert_eq!(name("/usr/local/bin/odd", Os::Linux), "odd");
        assert_eq!(name("/usr/bin/odd", Os::MacOs), "odd");
        let home = "/home/you/.local/bin/odd";
        assert_eq!(name(home, Os::Linux), home);
        assert_eq!(name("/usr/bin/odd-new", Os::Linux), "/usr/bin/odd-new");
        assert_eq!(name(home, Os::Windows), "odd");
        assert_eq!(program(None, Os::Linux), "odd");
    }
}
