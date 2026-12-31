//! Run the commands of the host.

use std::io::ErrorKind;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

/// What a command gave back.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Output {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    /// A command that succeeded and wrote `stdout`.
    pub fn ok(stdout: &str) -> Output {
        Output {
            status: 0,
            stdout: stdout.to_owned(),
            stderr: String::new(),
        }
    }

    /// A command that failed with `status` and wrote `stderr`.
    pub fn fail(status: i32, stderr: &str) -> Output {
        Output {
            status,
            stdout: String::new(),
            stderr: stderr.to_owned(),
        }
    }

    pub fn success(&self) -> bool {
        self.status == 0
    }

    /// Why a command failed, for an error message: its stderr, or its stdout
    /// when stderr is empty, as `sc.exe` and other Windows tools write their
    /// errors to stdout. With no text at all, the status.
    pub fn reason(&self) -> String {
        let err = self.stderr.trim();
        let out = self.stdout.trim();
        if !err.is_empty() {
            err.to_owned()
        } else if !out.is_empty() {
            out.to_owned()
        } else {
            format!("it ended with status {}", self.status)
        }
    }
}

/// Runs a program of the host. The tests use a fake.
pub trait Runner {
    fn run(&self, program: &str, args: &[&str]) -> Result<Output>;
    /// Runs a program on the terminal of the person, so it can ask its own
    /// questions, such as the passphrase of `ssh-keygen`. Gives the status.
    fn interactive(&self, program: &str, args: &[&str]) -> Result<i32>;
    /// True when a program with this name is in a directory of PATH.
    fn on_path(&self, program: &str) -> bool;
}

/// Makes a command write its messages in English, because `odd` reads them.
/// `lc_all` is the present `LC_ALL`, which wins over each other variable. Its
/// character set stays, so a name that is not ASCII stays whole.
#[cfg(unix)]
fn in_english(command: &mut Command, lc_all: Option<std::ffi::OsString>) {
    if let Some(all) = lc_all.filter(|all| !all.is_empty()) {
        command.env("LC_CTYPE", all);
    }
    command.env_remove("LC_ALL").env_remove("LANGUAGE");
    command.env("LC_MESSAGES", "C");
}

/// The runner of the real host.
pub struct HostRunner;

impl Runner for HostRunner {
    fn run(&self, program: &str, args: &[&str]) -> Result<Output> {
        let mut command = Command::new(program);
        command.args(args).stdin(Stdio::null());
        #[cfg(unix)]
        in_english(&mut command, std::env::var_os("LC_ALL"));
        let result = command.output();
        let out = match result {
            Ok(out) => out,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                bail!("this host has no `{program}`")
            }
            Err(e) => return Err(e).with_context(|| format!("could not start `{program}`")),
        };
        Ok(Output {
            status: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    fn interactive(&self, program: &str, args: &[&str]) -> Result<i32> {
        let status = match Command::new(program).args(args).status() {
            Ok(s) => s,
            Err(e) if e.kind() == ErrorKind::NotFound => bail!("this host has no `{program}`"),
            Err(e) => return Err(e).with_context(|| format!("could not start `{program}`")),
        };
        Ok(status.code().unwrap_or(-1))
    }

    fn on_path(&self, program: &str) -> bool {
        let Some(path) = std::env::var_os("PATH") else {
            return false;
        };
        let suffixes: Vec<String> = if cfg!(windows) {
            std::env::var("PATHEXT")
                .unwrap_or_else(|_| ".EXE;.CMD;.BAT".to_owned())
                .split(';')
                .map(str::to_owned)
                .chain(std::iter::once(String::new()))
                .collect()
        } else {
            vec![String::new()]
        };
        std::env::split_paths(&path).any(|dir| {
            suffixes
                .iter()
                .any(|s| dir.join(format!("{program}{s}")).is_file())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Output;

    #[test]
    fn reason_prefers_stderr() {
        let out = Output {
            status: 1,
            stdout: "noise\n".into(),
            stderr: " broken \n".into(),
        };
        assert_eq!(out.reason(), "broken");
    }

    #[test]
    fn reason_falls_back_to_stdout() {
        let out = Output {
            status: 1067,
            stdout: "[SC] StartService FAILED 1067:\n\nThe process terminated unexpectedly.\n"
                .into(),
            stderr: String::new(),
        };
        assert!(out.reason().contains("FAILED 1067"));
    }

    #[test]
    fn reason_gives_the_status_with_no_text() {
        assert_eq!(Output::fail(5, "").reason(), "it ended with status 5");
    }

    #[cfg(unix)]
    #[test]
    fn a_command_answers_in_english_and_keeps_utf8() {
        let show = "echo $LC_ALL,$LANGUAGE,$LC_MESSAGES,$LC_CTYPE,$LANG";
        let run = |all: Option<&str>| {
            let mut command = super::Command::new("sh");
            command.args(["-c", show]).env("LANG", "de_DE.UTF-8");
            command.env("LANGUAGE", "de").env_remove("LC_CTYPE");
            if let Some(all) = all {
                command.env("LC_ALL", all);
            }
            super::in_english(&mut command, all.map(Into::into));
            let out = command.output().unwrap().stdout;
            String::from_utf8(out).unwrap().trim().to_owned()
        };
        assert_eq!(run(None), ",,C,,de_DE.UTF-8");
        let all = Some("de_DE.UTF-8");
        assert_eq!(run(all), ",,C,de_DE.UTF-8,de_DE.UTF-8");
    }
}
