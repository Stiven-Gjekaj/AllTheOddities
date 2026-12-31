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
pub mod state;
#[cfg(test)]
pub mod testing;
pub mod version;
pub mod winreg;

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;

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
    let env = unicode(std::env::vars_os());
    let home = home_of(&env).unwrap_or_default();
    let host = host::Host::current();
    let home = sudo_home(&env, host.os).unwrap_or(home);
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
        host,
        home,
        state_dir,
        env,
        root: None,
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

/// Under sudo, the home directory of the person who ran sudo, not of root.
fn sudo_home(env: &HashMap<String, String>, os: host::Os) -> Option<PathBuf> {
    let user = env.get("SUDO_USER")?;
    if os == host::Os::MacOs {
        return Some(PathBuf::from("/Users").join(user));
    }
    let out = std::process::Command::new("getent")
        .args(["passwd", user])
        .output()
        .ok()?;
    let line = String::from_utf8_lossy(&out.stdout).into_owned();
    line.trim()
        .split(':')
        .nth(5)
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
