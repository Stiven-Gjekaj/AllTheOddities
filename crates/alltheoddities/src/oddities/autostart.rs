//! `odd autostart`: start a command when the user logs in.

use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Arg, ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::{self, Undo};

const NAME: &str = "autostart";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// `odd autostart`.
pub struct Autostart;

impl Oddity for Autostart {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Start a command when you log in: a launch agent, a systemd user unit, or a Run value."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.subcommand(
            Command::new("add")
                .about(
                    "Start a command at each login: odd autostart add <name> -- <command> [args]",
                )
                .arg(Arg::new("name").required(true))
                .arg(
                    Arg::new("command")
                        .required(true)
                        .num_args(1..)
                        .trailing_var_arg(true)
                        .allow_hyphen_values(true),
                ),
        )
        .subcommand(
            Command::new("remove")
                .about("Stop a command that odd added")
                .arg(Arg::new("name").required(true)),
        )
        .subcommand(Command::new("list").about("List the commands that odd added"))
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        let changes = matches!(m.subcommand_name(), Some("add" | "remove"));
        if changes && ctx.env.contains_key("SUDO_USER") {
            ctx.say("A login belongs to one person, and sudo changes the one of root.");
            ctx.say("Run odd autostart without sudo.");
            return Ok(Exit::Usage);
        }
        match m.subcommand() {
            Some(("add", a)) => {
                let name = a.get_one::<String>("name").cloned().unwrap_or_default();
                if !valid(&name) {
                    ctx.say(&format!(
                        "{name} is not a name for odd autostart. Use letters, digits, - and _."
                    ));
                    return Ok(Exit::Usage);
                }
                let command: Vec<String> = a
                    .get_many::<String>("command")
                    .map(|v| v.cloned().collect())
                    .unwrap_or_default();
                add(ctx, &name, &command)?;
                Ok(Exit::Done)
            }
            Some(("remove", a)) => {
                let name = a.get_one::<String>("name").cloned().unwrap_or_default();
                if !valid(&name) {
                    return Ok(Exit::Usage);
                }
                remove(ctx, &name)?;
                Ok(Exit::Done)
            }
            _ => {
                list(ctx)?;
                Ok(Exit::Done)
            }
        }
    }
}

fn valid(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn agent_path(ctx: &Ctx<'_>, name: &str) -> PathBuf {
    ctx.home
        .join("Library")
        .join("LaunchAgents")
        .join(format!("com.odd.{name}.plist"))
}

fn unit_name(name: &str) -> String {
    format!("odd-{name}.service")
}

fn unit_path(ctx: &Ctx<'_>, name: &str) -> PathBuf {
    ctx.home
        .join(".config")
        .join("systemd")
        .join("user")
        .join(unit_name(name))
}

/// The start of each unit that odd writes.
fn unit_head(name: &str) -> String {
    format!("[Unit]\nDescription=odd autostart {name}\n")
}

/// The start of each launch agent that odd writes.
fn agent_head(name: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key>\n  <string>com.odd.{name}</string>\n  <key>ProgramArguments</key>\n"
    )
}

/// Who made the entry with this name.
#[derive(PartialEq)]
enum Entry {
    None,
    Odd,
    Other,
}

fn entry(ctx: &Ctx<'_>, name: &str) -> Result<Entry> {
    let (path, head) = match ctx.host.os {
        Os::MacOs => (agent_path(ctx, name), agent_head(name)),
        Os::Linux => (unit_path(ctx, name), unit_head(name)),
        Os::Windows => {
            // A Run value has no place for a mark, so the record tells.
            let value = format!("odd-{name}");
            if crate::winreg::read(ctx, RUN_KEY, &value)?.is_none() {
                return Ok(Entry::None);
            }
            let recorded = state::steps(ctx, NAME)?
                .iter()
                .any(|s| belongs(s, name, ctx));
            return Ok(if recorded { Entry::Odd } else { Entry::Other });
        }
    };
    if path.symlink_metadata().is_err() {
        return Ok(Entry::None);
    }
    let made = matches!(state::read_text(&path), Ok(Some(text)) if text.starts_with(&head));
    Ok(if made { Entry::Odd } else { Entry::Other })
}

/// True for a recorded step of the command with this name.
fn belongs(step: &Undo, name: &str, ctx: &Ctx<'_>) -> bool {
    let path = match ctx.host.os {
        Os::MacOs => agent_path(ctx, name),
        _ => unit_path(ctx, name),
    };
    let ids = [
        path.to_string_lossy().into_owned(),
        unit_name(name),
        format!("odd-{name}"),
    ];
    match step {
        Undo::RestoreFile { path: p, .. } => *p == path,
        Undo::Run { args, .. } | Undo::SetValue { args, .. } => {
            args.iter().any(|a| ids.contains(a))
        }
        _ => false,
    }
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The ExecStart of systemd: each argument in double quotes, with `\` and
/// `"` escaped, and `$` and `%`, which systemd expands, doubled.
pub fn systemd_line(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            let e = a
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('$', "$$")
                .replace('%', "%%");
            format!("\"{e}\"")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A command line of Windows: an argument with a space or a quote goes in
/// double quotes, with each quote as `\"`. Windows reads `\\` as one backslash
/// only before a quote, so each backslash there is doubled.
pub fn windows_line(args: &[String]) -> String {
    let quoted = |a: &str| {
        let mut line = String::from("\"");
        let mut slashes = 0;
        for c in a.chars() {
            if c == '"' {
                line.push_str(&"\\".repeat(slashes + 1));
            }
            slashes = if c == '\\' { slashes + 1 } else { 0 };
            line.push(c);
        }
        line.push_str(&"\\".repeat(slashes));
        line.push('"');
        line
    };
    args.iter()
        .map(|a| match a.is_empty() || a.contains([' ', '\t', '"']) {
            true => quoted(a),
            false => a.clone(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn ok(ctx: &mut Ctx<'_>, program: &str, args: &[&str]) -> Result<()> {
    let out = ctx.change(program, args)?;
    if !out.success() {
        bail!("{program} failed: {}", out.reason());
    }
    Ok(())
}

fn undo_run(ctx: &mut Ctx<'_>, program: &str, args: &[&str]) -> Result<()> {
    state::record(
        ctx,
        NAME,
        Undo::Run {
            program: program.into(),
            args: args.iter().map(|s| (*s).to_owned()).collect(),
        },
    )
}

/// Writes a new file, and records that undo deletes it.
fn write_new(ctx: &mut Ctx<'_>, path: &std::path::Path, text: &str) -> Result<()> {
    let before = state::read_text(path)?;
    state::record(
        ctx,
        NAME,
        Undo::RestoreFile {
            path: path.to_owned(),
            before,
            after_sha256: state::sha256_hex(text.as_bytes()),
        },
    )?;
    ctx.write_file(path, text)
}

fn add(ctx: &mut Ctx<'_>, name: &str, command: &[String]) -> Result<()> {
    // The login starts the command in another folder than this one.
    let program = std::path::Path::new(&command[0]);
    if program.components().count() > 1 && !command[0].starts_with(['/', '\\', '%']) {
        let full = program.is_absolute() || command[0].get(1..2) == Some(":");
        if !full {
            bail!("{} is a relative path. Give the full path", command[0]);
        }
    }
    let old = entry(ctx, name)?;
    if old == Entry::Other {
        bail!("this computer has an entry {name} that odd did not make. Use another name");
    }
    match ctx.host.os {
        Os::MacOs => {
            let path = agent_path(ctx, name);
            let args: String = command
                .iter()
                .map(|a| format!("    <string>{}</string>\n", xml(a)))
                .collect();
            let text = format!(
                "{}  <array>\n{args}  </array>\n  <key>RunAtLoad</key>\n  <true/>\n</dict>\n</plist>\n",
                agent_head(name)
            );
            let p = path.to_string_lossy().into_owned();
            if old == Entry::Odd {
                // launchd keeps the old command of a label that is loaded. A
                // label that is not loaded gives an error, which is no fault.
                ctx.change("launchctl", &["unload", "-w", &p])?;
            }
            // Undo runs newest first: unload, then delete the file.
            write_new(ctx, &path, &text)?;
            undo_run(ctx, "launchctl", &["unload", "-w", &p])?;
            ok(ctx, "launchctl", &["load", "-w", &p])?;
            // `launchctl load` can fail with exit code 0.
            let label = format!("com.odd.{name}");
            if !ctx.dry_run && !ctx.query("launchctl", &["list", &label])?.success() {
                bail!("launchd did not take {p}");
            }
        }
        Os::Linux => {
            let path = unit_path(ctx, name);
            let text = format!(
                "{}\n[Service]\nExecStart={}\n\n[Install]\nWantedBy=default.target\n",
                unit_head(name),
                systemd_line(command)
            );
            let unit = unit_name(name);
            // Undo runs newest first: disable, delete the file, reload.
            undo_run(ctx, "systemctl", &["--user", "daemon-reload"])?;
            write_new(ctx, &path, &text)?;
            undo_run(ctx, "systemctl", &["--user", "disable", "--now", &unit])?;
            ok(ctx, "systemctl", &["--user", "daemon-reload"])?;
            if old == Entry::Odd {
                // `enable --now` keeps an old command that runs. With both, a
                // command that ended starts two times.
                ok(ctx, "systemctl", &["--user", "enable", &unit])?;
                ok(ctx, "systemctl", &["--user", "restart", &unit])?;
            } else {
                ok(ctx, "systemctl", &["--user", "enable", "--now", &unit])?;
            }
        }
        Os::Windows => {
            let value = format!("odd-{name}");
            let line = windows_line(command);
            crate::winreg::set(ctx, NAME, RUN_KEY, &value, "REG_SZ", &line)?;
        }
    }
    ctx.done(&match ctx.host.os {
        Os::Windows => format!("{name} starts at each login."),
        _ => format!("{name} runs now, and starts at each login."),
    });
    Ok(())
}

/// Stops a command that runs now. When it fails, the command does not start at
/// the next login, because its file goes. So that is not an error.
fn stop(ctx: &mut Ctx<'_>, name: &str, program: &str, args: &[&str]) -> Result<()> {
    let out = ctx.change(program, args)?;
    if !out.success() {
        let why = out.reason();
        ctx.say(&format!(
            "{name} can run until you log out, because {program} failed: {why}"
        ));
    }
    Ok(())
}

/// Drops the undo steps of a command that is gone. The reload of systemd stays
/// while another command needs it.
fn forget(ctx: &mut Ctx<'_>, name: &str) -> Result<()> {
    let is_reload = |s: &Undo| matches!(s, Undo::Run { args, .. } if args.last().is_some_and(|a| a == "daemon-reload"));
    let mine: Vec<Undo> = state::steps(ctx, NAME)?
        .into_iter()
        .filter(|s| belongs(s, name, ctx))
        .collect();
    state::forget(ctx, NAME, &|s| mine.contains(s))?;
    if state::steps(ctx, NAME)?.iter().all(is_reload) {
        state::forget(ctx, NAME, &is_reload)?;
    }
    Ok(())
}

fn remove(ctx: &mut Ctx<'_>, name: &str) -> Result<()> {
    match entry(ctx, name)? {
        Entry::Odd => {}
        Entry::Other => bail!("odd did not make the entry {name}, so odd keeps it"),
        Entry::None => bail!("odd autostart has no command {name}. odd autostart list shows them"),
    }
    match ctx.host.os {
        Os::MacOs => {
            let path = agent_path(ctx, name);
            let p = path.to_string_lossy().into_owned();
            stop(ctx, name, "launchctl", &["unload", "-w", &p])?;
            ctx.remove_file(&path)?;
            forget(ctx, name)?;
        }
        Os::Linux => {
            let unit = unit_name(name);
            let disable = ["--user", "disable", "--now", &unit];
            stop(ctx, name, "systemctl", &disable)?;
            ctx.remove_file(&unit_path(ctx, name))?;
            forget(ctx, name)?;
            ok(ctx, "systemctl", &["--user", "daemon-reload"])?;
        }
        Os::Windows => {
            let value = format!("odd-{name}");
            ok(ctx, "reg", &["delete", RUN_KEY, "/v", &value, "/f"])?;
            forget(ctx, name)?;
        }
    }
    ctx.done(&format!("{name} no longer starts at login."));
    Ok(())
}

fn list(ctx: &mut Ctx<'_>) -> Result<()> {
    let names: Vec<String> = match ctx.host.os {
        Os::MacOs | Os::Linux => {
            let (dir, prefix, suffix) = if ctx.host.os == Os::MacOs {
                (ctx.home.join("Library/LaunchAgents"), "com.odd.", ".plist")
            } else {
                (ctx.home.join(".config/systemd/user"), "odd-", ".service")
            };
            let mut v: Vec<String> = std::fs::read_dir(dir)
                .map(|rd| {
                    rd.flatten()
                        .filter_map(|e| {
                            let n = e.file_name().to_string_lossy().into_owned();
                            n.strip_prefix(prefix)?
                                .strip_suffix(suffix)
                                .map(str::to_owned)
                        })
                        .collect()
                })
                .unwrap_or_default();
            v.sort();
            v
        }
        Os::Windows => {
            let out = ctx.query("reg", &["query", RUN_KEY])?;
            out.stdout
                .lines()
                .filter_map(|l| {
                    l.trim_start()
                        .strip_prefix("odd-")?
                        .split_whitespace()
                        .next()
                        .map(str::to_owned)
                })
                .collect()
        }
    };
    let mut ours = Vec::new();
    for name in names {
        if entry(ctx, &name)? == Entry::Odd {
            ours.push(name);
        }
    }
    let names = ours;
    if names.is_empty() {
        ctx.say("odd autostart has added no command.");
    }
    for n in names {
        ctx.say(&n);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::oddity::dispatch;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd", "autostart"]
            .iter()
            .chain(args)
            .map(Into::into)
            .collect();
        dispatch(argv, &mut t.ctx(), &[&Autostart])
    }

    fn host(os: Os) -> TestCtx {
        let t = TestCtx::new(os);
        for p in ["launchctl", "systemctl", "reg"] {
            t.runner.answer(p, &[], Output::ok(""));
        }
        t.runner
            .answer("reg", &["query"], Output::fail(1, "not found"));
        t
    }

    const ARGS: [&str; 6] = [
        "add",
        "sync",
        "--",
        "/opt/my tools/sync",
        "--dir",
        "a \"b\" $HOME 50%",
    ];

    #[test]
    fn macos_writes_a_launch_agent() {
        let mut t = host(Os::MacOs);
        assert_eq!(odd(&mut t, &ARGS), Exit::Done);
        let path = agent_path(&t.ctx(), "sync");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("<string>/opt/my tools/sync</string>"),
            "{text}"
        );
        assert!(
            text.contains("<string>a &quot;b&quot; $HOME 50%</string>"),
            "{text}"
        );
        assert!(text.contains("<key>RunAtLoad</key>"), "{text}");
        assert!(
            t.runner.calls().contains(
                &["launchctl", "load", "-w", &path.to_string_lossy()]
                    .map(String::from)
                    .to_vec()
            )
        );
    }

    #[test]
    fn linux_writes_a_user_unit() {
        let mut t = host(Os::Linux);
        assert_eq!(odd(&mut t, &ARGS), Exit::Done);
        let text = std::fs::read_to_string(t.home().join(".config/systemd/user/odd-sync.service"))
            .unwrap();
        assert!(
            text.contains(r#"ExecStart="/opt/my tools/sync" "--dir" "a \"b\" $$HOME 50%%""#),
            "{text}"
        );
        assert!(text.contains("WantedBy=default.target"), "{text}");
        let calls = t.runner.calls();
        assert!(
            calls.contains(
                &["systemctl", "--user", "enable", "--now", "odd-sync.service"]
                    .map(String::from)
                    .to_vec()
            )
        );
    }

    #[test]
    fn windows_writes_the_run_value() {
        let mut t = host(Os::Windows);
        assert_eq!(odd(&mut t, &ARGS), Exit::Done);
        let add = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c[1] == "add")
            .unwrap();
        assert_eq!(add[4], "odd-sync");
        assert_eq!(add[8], r#""/opt/my tools/sync" --dir "a \"b\" $HOME 50%""#);
    }

    #[test]
    fn a_command_with_spaces_stays_whole() {
        assert_eq!(
            windows_line(&["C:\\Program Files\\x.exe".into(), "-v".into()]),
            r#""C:\Program Files\x.exe" -v"#
        );
        assert_eq!(systemd_line(&["a b".into()]), r#""a b""#);
    }

    #[test]
    fn a_bad_name_exits_2() {
        let mut t = host(Os::Linux);
        assert_eq!(odd(&mut t, &["add", "my sync", "--", "x"]), Exit::Usage);
        assert_eq!(odd(&mut t, &["add", "../x", "--", "x"]), Exit::Usage);
        assert!(t.runner.calls().is_empty());
    }

    #[test]
    fn remove_undoes_add() {
        let mut t = host(Os::Linux);
        odd(&mut t, &ARGS);
        assert_eq!(odd(&mut t, &["remove", "sync"]), Exit::Done);
        assert!(
            !t.home()
                .join(".config/systemd/user/odd-sync.service")
                .exists()
        );
        assert!(
            t.runner.calls().contains(
                &[
                    "systemctl",
                    "--user",
                    "disable",
                    "--now",
                    "odd-sync.service"
                ]
                .map(String::from)
                .to_vec()
            )
        );
    }

    #[test]
    fn undo_undoes_add() {
        let mut t = host(Os::MacOs);
        odd(&mut t, &ARGS);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert!(
            !t.home()
                .join("Library/LaunchAgents/com.odd.sync.plist")
                .exists()
        );
        assert_eq!(t.runner.calls().last().unwrap()[1], "unload");
    }

    #[test]
    fn list_shows_the_names() {
        let mut t = host(Os::Linux);
        odd(&mut t, &ARGS);
        t.out.clear();
        odd(&mut t, &["list"]);
        assert_eq!(t.output().trim(), "sync");
    }

    #[test]
    fn a_dry_run_does_not_say_that_the_program_starts() {
        let mut t = host(Os::Linux);
        odd(&mut t, &["add", "x", "--dry-run", "--", "/bin/x"]);
        assert!(!t.output().contains("at each login."), "{}", t.output());
        odd(&mut t, &["add", "x", "--", "/bin/x"]);
        t.out.clear();
        assert_eq!(odd(&mut t, &["remove", "x", "--dry-run"]), Exit::Done);
        assert!(!t.output().contains("no longer"), "{}", t.output());
    }

    #[test]
    fn windows_doubles_a_backslash_only_before_a_quote() {
        let line = |a: &str| windows_line(&[a.into()]);
        assert_eq!(line(r"C:\my dir\"), r#""C:\my dir\\""#);
        assert_eq!(line(r#"say \"hi""#), r#""say \\\"hi\"""#);
        assert_eq!(line(r"C:\dir\"), r"C:\dir\");
    }

    #[test]
    fn an_entry_of_the_person_stays() {
        for (os, rel) in [
            (Os::Linux, ".config/systemd/user/odd-jobs.service"),
            (Os::MacOs, "Library/LaunchAgents/com.odd.jobs.plist"),
        ] {
            let mut t = host(os);
            let path = t.home().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "mine").unwrap();
            assert_eq!(odd(&mut t, &["remove", "jobs"]), Exit::Failed);
            assert_eq!(odd(&mut t, &["add", "jobs", "--", "/x"]), Exit::Failed);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
            assert!(t.runner.calls().is_empty(), "{:?}", t.runner.calls());
            t.out.clear();
            odd(&mut t, &["list"]);
            assert!(!t.output().contains("jobs"), "{}", t.output());
        }
    }

    /// The answer of `reg` for the Run key with one value in it.
    fn run_value(t: &TestCtx, name: &str) {
        let out = Output::ok(&format!(
            "\r\n{RUN_KEY}\r\n    {name}    REG_SZ    C:\\x.exe\r\n"
        ));
        t.runner.answer("reg", &["query", RUN_KEY], out.clone());
        t.runner.answer("reg", &["query", RUN_KEY, "/v", name], out);
    }

    #[test]
    fn a_run_value_of_the_person_stays() {
        let mut t = host(Os::Windows);
        run_value(&t, "odd-jobs");
        assert_eq!(odd(&mut t, &["remove", "jobs"]), Exit::Failed);
        assert_eq!(odd(&mut t, &["add", "jobs", "--", "x"]), Exit::Failed);
        odd(&mut t, &["list"]);
        assert!(t.output().contains("no command"), "{}", t.output());
        let calls = t.runner.calls();
        assert!(calls.iter().all(|c| c[1] == "query"), "{calls:?}");
    }

    #[test]
    fn list_shows_the_run_value_of_odd() {
        let mut t = host(Os::Windows);
        odd(&mut t, &ARGS);
        run_value(&t, "odd-sync");
        t.out.clear();
        odd(&mut t, &["list"]);
        assert_eq!(t.output().trim(), "sync");
    }

    #[test]
    fn remove_of_an_unknown_name_fails() {
        for os in [Os::MacOs, Os::Linux, Os::Windows] {
            let mut t = host(os);
            assert_eq!(odd(&mut t, &["remove", "typo"]), Exit::Failed);
            assert!(!t.output().contains("no longer"), "{}", t.output());
        }
    }

    #[test]
    fn remove_says_why_the_host_refused() {
        let mut t = host(Os::Windows);
        odd(&mut t, &ARGS);
        run_value(&t, "odd-sync");
        let denied = Output::fail(1, "ERROR: Access is denied.");
        t.runner.answer("reg", &["delete"], denied);
        assert_eq!(odd(&mut t, &["remove", "sync"]), Exit::Failed);
        assert!(t.output().contains("Access is denied"), "{}", t.output());

        let mut t = host(Os::Linux);
        odd(&mut t, &ARGS);
        let disable = ["--user", "disable"];
        t.runner
            .answer("systemctl", &disable, Output::fail(1, "no bus"));
        assert_eq!(odd(&mut t, &["remove", "sync"]), Exit::Done);
        assert!(t.output().contains("until you log out"), "{}", t.output());
        assert!(!unit_path(&t.ctx(), "sync").exists());
    }

    #[test]
    fn undo_after_remove_has_only_the_other_commands() {
        for os in [Os::MacOs, Os::Linux, Os::Windows] {
            let mut t = host(os);
            odd(&mut t, &["add", "keep", "--", "/bin/keep"]);
            let one = state::steps(&t.ctx(), NAME).unwrap();
            odd(&mut t, &ARGS);
            if os == Os::Windows {
                run_value(&t, "odd-sync");
            }
            assert_eq!(odd(&mut t, &["remove", "sync"]), Exit::Done);
            assert_eq!(state::steps(&t.ctx(), NAME).unwrap(), one);
            if os == Os::Windows {
                run_value(&t, "odd-keep");
            }
            assert_eq!(odd(&mut t, &["remove", "keep"]), Exit::Done);
            t.out.clear();
            assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
            assert!(t.output().contains("no recorded change"));
        }
    }

    #[test]
    fn a_second_add_starts_the_new_command() {
        let changes = |t: &TestCtx| -> Vec<String> {
            let calls = t.runner.calls();
            let last = |c: &Vec<String>| match c[0].as_str() {
                "launchctl" => c[1].clone(),
                _ => c[2].clone(),
            };
            calls.iter().map(last).filter(|c| c != "list").collect()
        };
        let mut t = host(Os::MacOs);
        odd(&mut t, &["add", "sync", "--", "/bin/a"]);
        odd(&mut t, &["add", "sync", "--", "/bin/b"]);
        assert_eq!(changes(&t), ["load", "unload", "load"]);

        let mut t = host(Os::Linux);
        odd(&mut t, &["add", "sync", "--", "/bin/a"]);
        assert_eq!(changes(&t), ["daemon-reload", "enable"]);
        odd(&mut t, &["add", "sync", "--", "/bin/b"]);
        assert_eq!(changes(&t)[2..], ["daemon-reload", "enable", "restart"]);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert!(!unit_path(&t.ctx(), "sync").exists());
    }

    #[test]
    fn a_launch_agent_that_does_not_load_is_a_failure() {
        let mut t = host(Os::MacOs);
        let gone = Output::fail(113, "Could not find service");
        t.runner.answer("launchctl", &["list"], gone);
        assert_eq!(odd(&mut t, &ARGS), Exit::Failed);
        assert!(!t.output().contains("runs now"), "{}", t.output());
    }

    #[test]
    fn undo_keeps_a_run_value_that_changed_later() {
        let mut t = host(Os::Windows);
        // The value is not there, and then it is.
        let read = ["query", RUN_KEY, "/v", "odd-sync"];
        t.runner
            .effect("reg", |args| assert_ne!(args.get(1), Some(&"HKLM")));
        run_value(&t, "odd-sync");
        for _ in 0..3 {
            t.runner
                .answer_once("reg", &read, Output::fail(1, "not found"));
        }
        assert_eq!(odd(&mut t, &ARGS), Exit::Done);
        let mine = Output::ok("\r\n    odd-sync    REG_SZ    C:\\mine.exe\r\n");
        t.runner.answer("reg", &read, mine);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Failed);
        assert!(!t.runner.calls().iter().any(|c| c[1] == "delete"));
    }

    #[test]
    fn a_relative_path_is_refused() {
        for os in [Os::MacOs, Os::Linux, Os::Windows] {
            let mut t = host(os);
            let args = ["add", "x", "--", "./sync.sh"];
            assert_eq!(odd(&mut t, &args), Exit::Failed);
            assert!(t.output().contains("full path"), "{}", t.output());
        }
        let mut t = host(Os::Windows);
        let args = ["add", "x", "--", r"C:\tools\sync.exe"];
        assert_eq!(odd(&mut t, &args), Exit::Done);
    }

    #[test]
    fn under_sudo_it_changes_nothing() {
        for os in [Os::MacOs, Os::Linux] {
            let mut t = host(os);
            t.env.insert("SUDO_USER".into(), "you".into());
            assert_eq!(odd(&mut t, &ARGS), Exit::Usage);
            assert_eq!(odd(&mut t, &["remove", "sync"]), Exit::Usage);
            assert!(t.runner.calls().is_empty());
        }
    }

    #[test]
    fn a_record_of_an_older_version_still_undoes() {
        let mut t = host(Os::Windows);
        run_value(&t, "odd-sync");
        let old = serde_json::json!({ "steps": [
            { "kind": "run", "program": "reg",
              "args": ["delete", RUN_KEY, "/v", "odd-sync", "/f"] },
        ]});
        std::fs::create_dir_all(t.state_dir()).unwrap();
        std::fs::write(t.state_dir().join("autostart.json"), old.to_string()).unwrap();
        assert_eq!(odd(&mut t, &["list"]), Exit::Done);
        assert!(t.output().contains("sync"), "{}", t.output());
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert!(t.runner.calls().iter().any(|c| c[1] == "delete"));
    }

    #[test]
    fn a_second_add_runs_the_command_one_time() {
        let mut t = host(Os::Linux);
        odd(&mut t, &["add", "sync", "--", "/bin/a"]);
        let first = t.runner.calls().len();
        odd(&mut t, &["add", "sync", "--", "/bin/b"]);
        let calls = t.runner.calls();
        // `enable --now` and `restart` each start a command that ended.
        let starts = |c: &&Vec<String>| c.iter().any(|a| a == "--now" || a == "restart");
        let starts: Vec<_> = calls[first..].iter().filter(starts).collect();
        assert_eq!(starts.len(), 1, "{starts:?}");
    }

    #[test]
    fn undo_goes_on_when_the_file_of_a_command_is_gone() {
        for (os, program, args, rel) in [
            (
                Os::Linux,
                "systemctl",
                ["--user", "disable"],
                ".config/systemd/user/odd-sync.service",
            ),
            (
                Os::MacOs,
                "launchctl",
                ["unload", "-w"],
                "Library/LaunchAgents/com.odd.sync.plist",
            ),
        ] {
            let mut t = host(os);
            odd(&mut t, &ARGS);
            let refused = Output::fail(1, "it does not exist");
            t.runner.answer(program, &args, refused);
            // The file is there, so the error counts.
            let record = t.state_dir().join("autostart.json");
            let steps = std::fs::read(&record).unwrap();
            assert_eq!(odd(&mut t, &["--undo"]), Exit::Failed);
            // Version 2026.12.1 left the steps of a command that it removed.
            std::fs::write(&record, steps).unwrap();
            assert!(!t.home().join(rel).exists());
            t.out.clear();
            assert_eq!(odd(&mut t, &["--undo"]), Exit::Done, "{}", t.output());
        }
    }
}
