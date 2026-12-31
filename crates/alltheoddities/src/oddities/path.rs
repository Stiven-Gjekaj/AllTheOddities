//! `odd path`: add a directory to the PATH of the user for good.

use anyhow::{Result, bail};
use clap::{Arg, ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::{self, Undo};

const NAME: &str = "path";

/// `odd path`.
pub struct Path;

impl Oddity for Path {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Add a directory to the PATH of the user for good, and list the PATH."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.subcommand(
            Command::new("add")
                .about("Add a directory to the PATH of the user")
                .arg(
                    Arg::new("dir")
                        .required(true)
                        .help("The full path of the directory"),
                ),
        )
        .subcommand(
            Command::new("remove")
                .about("Take out a directory that odd added")
                .arg(
                    Arg::new("dir")
                        .required(true)
                        .help("The full path of the directory"),
                ),
        )
        .subcommand(
            Command::new("list")
                .about("List each entry of PATH, and mark repeats and missing ones"),
        )
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        match m.subcommand() {
            Some(("add", a)) => {
                let dir = a
                    .get_one::<String>("dir")
                    .map(String::as_str)
                    .unwrap_or_default();
                add(dir, ctx)?;
                Ok(Exit::Done)
            }
            Some(("remove", a)) => {
                let dir = a
                    .get_one::<String>("dir")
                    .map(String::as_str)
                    .unwrap_or_default();
                self.remove(dir, ctx)?;
                Ok(Exit::Done)
            }
            Some(("list", _)) => {
                list(ctx);
                Ok(Exit::Done)
            }
            _ => {
                ctx.say(
                    "Give a command: odd path add <dir>, odd path remove <dir>, or odd path list.",
                );
                Ok(Exit::Usage)
            }
        }
    }
    fn undo_call(&self, action: &str, arg: &str, ctx: &mut Ctx<'_>) -> Result<()> {
        match action {
            "remove-entry" if ctx.host.os == Os::Windows => windows_remove(arg, ctx),
            "remove-entry" => fish_remove(arg, ctx),
            _ => bail!("odd path has no undo step named {action}"),
        }
    }
}

impl Path {
    /// Takes out a directory that `odd` added, and keeps the others.
    fn remove(&self, dir: &str, ctx: &mut Ctx<'_>) -> Result<()> {
        let os = ctx.host.os;
        let same = |e: &str| same_entry(e, dir, os);
        // Windows and fish have a step for each directory.
        let mut call =
            |action: &str, arg: &str, ctx: &mut Ctx<'_>| self.undo_call(action, arg, ctx);
        let steps = state::undo_some(ctx, NAME, &mut call, &|s: &Undo| {
            matches!(s, Undo::Call { arg, .. }
                if same(arg) || (os != Os::Windows && *arg == fish_form(dir)))
        })?;
        let lines = os != Os::Windows
            && crate::profile::edit_blocks(ctx, NAME, &|body: &str| {
                let keep = |l: &&str| !line_dir(l).is_some_and(|d| same(&d));
                body.lines().filter(keep).collect::<Vec<_>>().join("\n")
            })?;
        if steps == 0 && !lines {
            ctx.say(&format!("odd did not add {dir}, so it changes nothing."));
        } else {
            ctx.done(&format!(
                "odd took {dir} out. A new shell or window does not have it."
            ));
        }
        Ok(())
    }
}

/// True when two PATH entries name the same directory: a trailing slash
/// does not count, and on Windows the letter case and the kind of slash do
/// not count.
pub fn same_entry(a: &str, b: &str, os: Os) -> bool {
    fn norm(s: &str, os: Os) -> String {
        let s = if os == Os::Windows {
            s.replace('/', "\\").to_lowercase()
        } else {
            s.to_owned()
        };
        let trimmed = s.trim_end_matches(['/', '\\']);
        if trimmed.is_empty() && !s.is_empty() {
            s[..1].to_owned()
        } else {
            trimmed.to_owned()
        }
    }
    norm(a, os) == norm(b, os)
}

/// True when `dir` is a full path on `os`: it starts with `/` on macOS and
/// Linux, and with a drive, such as `C:\`, or a share, such as `\\server`, on
/// Windows. It follows the system that `odd` serves, not the system that
/// runs a test.
pub fn is_full_path(dir: &str, os: Os) -> bool {
    match os {
        Os::Windows => {
            let b = dir.as_bytes();
            let drive = b.len() >= 3
                && b[0].is_ascii_alphabetic()
                && b[1] == b':'
                && matches!(b[2], b'\\' | b'/');
            drive || dir.starts_with(r"\\")
        }
        _ => dir.starts_with('/'),
    }
}

fn separator(os: Os) -> char {
    if os == Os::Windows { ';' } else { ':' }
}

fn entries(ctx: &Ctx<'_>) -> Vec<String> {
    let path = ctx.var("PATH").unwrap_or("");
    path.split(separator(ctx.host.os))
        .filter(|e| !e.is_empty())
        .map(str::to_owned)
        .collect()
}

fn add(dir: &str, ctx: &mut Ctx<'_>) -> Result<()> {
    let os = ctx.host.os;
    if !is_full_path(dir, os) {
        bail!("give the full path of the directory, not {dir}");
    }
    if let Some(c) = dir
        .chars()
        .find(|c| *c == separator(os) || c.is_control() || (os == Os::Windows && *c == '"'))
    {
        bail!("PATH cannot hold a directory with {c:?} in its name");
    }
    if entries(ctx).iter().any(|e| same_entry(e, dir, os)) {
        ctx.say(&format!("{dir} is already on PATH. odd changes nothing."));
        return Ok(());
    }
    if os == Os::Windows {
        return windows_add(dir, ctx);
    }
    let shell = ctx.env.get("SHELL").cloned().unwrap_or_default();
    if shell.ends_with("fish") {
        return fish_add(dir, ctx);
    }
    for file in crate::profile::profiles(ctx, &shell) {
        add_to_profile(&file, dir, ctx)?;
    }
    ctx.done(&format!("{dir} is on PATH in each new shell."));
    Ok(())
}

/// The line of a profile that puts `dir` on PATH. A `\` goes before each
/// character that the shell reads in double quotes, so the name is only text.
fn export_line(dir: &str) -> String {
    let mut name = String::new();
    for c in dir.chars() {
        if SPECIAL.contains(c) {
            name.push('\\');
        }
        name.push(c);
    }
    format!(r#"export PATH="{name}:$PATH""#)
}

const SPECIAL: &str = "\\\"$`";

/// The directory of an [`export_line`]. Version 2026.12.1 and older wrote the
/// line with no `\`, and it gives the directory of such a line too.
fn line_dir(line: &str) -> Option<String> {
    let name = line
        .strip_prefix(r#"export PATH=""#)?
        .strip_suffix(r#":$PATH""#)?;
    let mut dir = String::new();
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.next_if(|n| c == '\\' && SPECIAL.contains(*n));
        dir.push(next.unwrap_or(c));
    }
    Some(dir)
}

fn add_to_profile(file: &std::path::Path, dir: &str, ctx: &mut Ctx<'_>) -> Result<()> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let mut lines: Vec<String> = crate::block::body(&text, NAME, "#")
        .map(|b| b.lines().map(str::to_owned).collect())
        .unwrap_or_default();
    let line = export_line(dir);
    let same = |l: &String| line_dir(l).is_some_and(|d| same_entry(&d, dir, Os::Linux));
    match lines.iter().position(same) {
        // An older odd wrote this directory with no `\`.
        Some(at) if line_dir(&lines[at]).is_some_and(|d| export_line(&d) != lines[at]) => {
            lines[at] = line;
        }
        Some(_) => return Ok(()),
        None => lines.push(line),
    }
    state::upsert_block(ctx, NAME, file, NAME, &lines.join("\n"), &|_: &str| false)?;
    Ok(())
}

/// The form in which fish keeps a full path: `fish_add_path` takes out `.`,
/// `..`, and each slash that is not needed, and follows no link.
fn fish_form(dir: &str) -> String {
    let mut parts = Vec::new();
    for part in dir.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            _ => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

fn fish_add(dir: &str, ctx: &mut Ctx<'_>) -> Result<()> {
    if !std::path::Path::new(dir).is_dir() {
        bail!("fish takes only a directory that exists, and {dir} does not exist");
    }
    let dir = fish_form(dir);
    let q = crate::profile::fish_quote(&dir);
    // The PATH of this run can be older than the variable of fish. A directory
    // that the person added gets no step, because undo would take it out.
    let read = format!(
        "set -eg fish_user_paths; contains -- {q} $fish_user_paths; and echo odd-has; true"
    );
    let has = ctx.query("fish", &["-c", &read])?;
    if !has.success() {
        bail!("fish could not read its PATH: {}", has.reason());
    }
    if has.stdout.lines().any(|l| l == "odd-has") {
        ctx.say(&format!(
            "{dir} is in the PATH of fish already. Open a new shell to see it."
        ));
        return Ok(());
    }
    state::record(
        ctx,
        NAME,
        Undo::Call {
            action: "remove-entry".into(),
            arg: dir.clone(),
        },
    )?;
    let out = ctx.change("fish", &["-c", &format!("fish_add_path -U -- {q}")])?;
    if !out.success() {
        bail!("fish_add_path failed: {}", out.reason());
    }
    ctx.done(&format!("{dir} is on PATH in each new fish shell."));
    Ok(())
}

fn fish_remove(dir: &str, ctx: &mut Ctx<'_>) -> Result<()> {
    // `set` gives the status of the command before it, so `true` comes first.
    // A global variable of the config hides the universal one.
    let script = format!(
        "set -eg fish_user_paths; set -l keep; \
         for p in $fish_user_paths; test \"$p\" = {}; or set -a keep $p; end; \
         true; set -U fish_user_paths $keep",
        crate::profile::fish_quote(&fish_form(dir))
    );
    let out = ctx.change("fish", &["-c", &script])?;
    if !out.success() {
        bail!("fish could not remove {dir}: {}", out.reason());
    }
    Ok(())
}

const ENV_KEY: &str = r"HKCU\Environment";

/// The user Path of Windows, as the registry keeps it, with %VARIABLES%.
fn windows_read(ctx: &Ctx<'_>) -> Result<String> {
    Ok(crate::winreg::read_exact(ctx, ENV_KEY, "Path")?
        .map(|(_, data)| data)
        .unwrap_or_default())
}

fn windows_write(value: &str, ctx: &mut Ctx<'_>) -> Result<()> {
    crate::winreg::write(ctx, ENV_KEY, "Path", "REG_EXPAND_SZ", value)?;
    if !ctx.dry_run {
        crate::winreg::broadcast_change();
    }
    Ok(())
}

fn windows_add(dir: &str, ctx: &mut Ctx<'_>) -> Result<()> {
    let now = windows_read(ctx)?;
    if now.split(';').any(|e| same_entry(e, dir, Os::Windows)) {
        ctx.say(&format!(
            "{dir} is in the user Path already. Open a new window to see it."
        ));
        return Ok(());
    }
    state::record(
        ctx,
        NAME,
        Undo::Call {
            action: "remove-entry".into(),
            arg: dir.into(),
        },
    )?;
    let value = if now.is_empty() {
        dir.to_owned()
    } else {
        format!("{now};{dir}")
    };
    windows_write(&value, ctx)?;
    ctx.done(&format!(
        "{dir} is in the user Path. Open a new window to use it."
    ));
    Ok(())
}

fn windows_remove(dir: &str, ctx: &mut Ctx<'_>) -> Result<()> {
    let now = windows_read(ctx)?;
    let kept: Vec<&str> = now
        .split(';')
        .filter(|e| !same_entry(e, dir, Os::Windows))
        .collect();
    let kept = kept.join(";");
    if kept == now {
        return Ok(());
    }
    windows_write(&kept, ctx)
}

fn list(ctx: &mut Ctx<'_>) {
    let os = ctx.host.os;
    let all = entries(ctx);
    for (i, entry) in all.iter().enumerate() {
        let mut marks = Vec::new();
        if !std::path::Path::new(entry).is_dir() {
            marks.push("missing");
        }
        if all[..i].iter().any(|e| same_entry(e, entry, os)) {
            marks.push("repeat");
        }
        if marks.is_empty() {
            ctx.say(entry);
        } else {
            ctx.say(&format!("{entry}  ({})", marks.join(", ")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exit::Exit;
    use crate::host::Os;
    use crate::oddity::dispatch;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd"].iter().chain(args).map(Into::into).collect();
        dispatch(argv, &mut t.ctx(), &[&Path])
    }

    fn unix(shell: &str) -> TestCtx {
        let mut t = TestCtx::new(Os::Linux);
        t.env.insert("PATH".into(), "/usr/bin:/bin".into());
        t.env.insert("SHELL".into(), shell.into());
        t
    }

    #[test]
    fn same_entry_ignores_a_trailing_slash() {
        assert!(same_entry("/a/b/", "/a/b", Os::Linux));
        assert!(!same_entry("/", "", Os::Linux));
    }

    #[test]
    fn same_entry_ignores_case_on_windows_only() {
        assert!(same_entry(r"C:\Tools", r"c:\tools\", Os::Windows));
        assert!(same_entry(r"C:\Tools", "C:/Tools", Os::Windows));
        assert!(!same_entry("/Tools", "/tools", Os::Linux));
    }

    #[test]
    fn a_full_path_follows_the_system_of_odd_not_of_the_test() {
        assert!(is_full_path("/opt/x", Os::Linux));
        assert!(!is_full_path("opt/x", Os::Linux));
        assert!(is_full_path(r"C:\Tools", Os::Windows));
        assert!(is_full_path("c:/Tools", Os::Windows));
        assert!(is_full_path(r"\\server\share", Os::Windows));
        assert!(!is_full_path(r"Tools\bin", Os::Windows));
        assert!(!is_full_path("/opt/x", Os::Windows));
    }

    #[test]
    fn same_entry_keeps_spaces() {
        assert!(!same_entry("/a b", "/a  b", Os::Linux));
        assert!(same_entry("/a b/", "/a b", Os::Linux));
    }

    #[test]
    fn add_writes_the_profile() {
        let mut t = unix("/bin/bash");
        assert_eq!(odd(&mut t, &["path", "add", "/opt/x"]), Exit::Done);
        let text = std::fs::read_to_string(t.home().join(".profile")).unwrap();
        assert!(text.contains(r#"export PATH="/opt/x:$PATH""#), "{text}");
    }

    #[test]
    fn a_special_character_in_a_dir_is_only_text() {
        let dir = r#"/opt/$(id)`id`"\$HOME\x"#;
        let mut t = unix("/bin/bash");
        for _ in 0..2 {
            assert_eq!(odd(&mut t, &["path", "add", dir]), Exit::Done);
        }
        let text = std::fs::read_to_string(t.home().join(".profile")).unwrap();
        let line = r#"export PATH="/opt/\$(id)\`id\`\"\\\$HOME\\x:$PATH""#;
        assert_eq!(text.lines().filter(|l| *l == line).count(), 1, "{text}");
        assert_eq!(line_dir(line).as_deref(), Some(dir));
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_reads_the_name_of_the_dir() {
        let dir = r#"/opt/$(echo x)`echo y`"\$HOME\x 'é"#;
        let script = format!("PATH=/bin; {}; printf %s \"$PATH\"", export_line(dir));
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        let path = String::from_utf8(out.stdout).unwrap();
        assert_eq!(path, format!("{dir}:/bin"));
    }

    #[test]
    fn add_again_corrects_the_line_of_an_older_odd() {
        let mut t = unix("/bin/bash");
        let old = "export PATH=\"/opt/$A:$PATH\"\nexport PATH=\"$HOME/b:$PATH\"";
        let file = t.home().join(".profile");
        std::fs::create_dir_all(t.home()).unwrap();
        std::fs::write(&file, crate::block::upsert("", NAME, old, "#")).unwrap();
        odd(&mut t, &["path", "add", "/opt/$A"]);
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            crate::block::body(&text, NAME, "#").unwrap(),
            "export PATH=\"/opt/\\$A:$PATH\"\nexport PATH=\"$HOME/b:$PATH\""
        );
    }

    #[test]
    fn a_dir_that_path_cannot_hold_is_refused() {
        let mut t = unix("/bin/bash");
        for dir in ["/opt/a:b", "/opt/a\nb"] {
            assert_eq!(odd(&mut t, &["path", "add", dir]), Exit::Failed);
        }
        assert!(!t.home().join(".profile").exists());
        let mut t = windows();
        assert_eq!(odd(&mut t, &["path", "add", r"C:\a;b"]), Exit::Failed);
        assert!(written(&t).is_empty());
    }

    #[test]
    fn add_twice_writes_one_line() {
        let mut t = unix("/bin/zsh");
        odd(&mut t, &["path", "add", "/opt/x"]);
        odd(&mut t, &["path", "add", "/opt/x/"]);
        let text = std::fs::read_to_string(t.home().join(".zprofile")).unwrap();
        assert_eq!(text.matches("/opt/x").count(), 1, "{text}");
    }

    #[test]
    fn a_second_dir_joins_the_same_block() {
        let mut t = unix("/bin/bash");
        odd(&mut t, &["path", "add", "/opt/x"]);
        odd(&mut t, &["path", "add", "/opt/y"]);
        let text = std::fs::read_to_string(t.home().join(".profile")).unwrap();
        assert_eq!(text.matches(">>> odd path >>>").count(), 1);
        assert!(text.contains("/opt/x") && text.contains("/opt/y"), "{text}");
    }

    #[test]
    fn add_of_a_dir_already_on_path_changes_nothing() {
        let mut t = unix("/bin/bash");
        t.env.insert("PATH".into(), "/usr/bin:/opt/x/".into());
        assert_eq!(odd(&mut t, &["path", "add", "/opt/x"]), Exit::Done);
        assert!(!t.home().join(".profile").exists());
        assert!(t.output().contains("already"), "{}", t.output());
    }

    #[test]
    fn dry_run_after_add_changes_nothing() {
        let mut t = unix("/bin/bash");
        assert_eq!(
            odd(&mut t, &["path", "add", "/opt/x", "--dry-run"]),
            Exit::Done
        );
        assert!(!t.home().join(".profile").exists());
        assert!(t.output().contains("would write:"), "{}", t.output());
        assert!(!t.output().contains("is on PATH"), "{}", t.output());
    }

    #[test]
    fn a_relative_dir_is_refused() {
        let mut t = unix("/bin/bash");
        assert_eq!(odd(&mut t, &["path", "add", "opt/x"]), Exit::Failed);
    }

    #[test]
    fn bash_with_a_bash_profile_writes_there_too() {
        let mut t = unix("/bin/bash");
        std::fs::create_dir_all(t.home()).unwrap();
        std::fs::write(t.home().join(".bash_profile"), "# mine\n").unwrap();
        odd(&mut t, &["path", "add", "/opt/x"]);
        let text = std::fs::read_to_string(t.home().join(".bash_profile")).unwrap();
        assert!(
            text.starts_with("# mine\n") && text.contains("/opt/x"),
            "{text}"
        );
    }

    #[test]
    fn undo_removes_the_block() {
        let mut t = unix("/bin/zsh");
        std::fs::create_dir_all(t.home()).unwrap();
        std::fs::write(t.home().join(".zprofile"), "# mine\n").unwrap();
        odd(&mut t, &["path", "add", "/opt/x"]);
        assert_eq!(odd(&mut t, &["path", "--undo"]), Exit::Done);
        assert_eq!(
            std::fs::read_to_string(t.home().join(".zprofile")).unwrap(),
            "# mine\n"
        );
        assert!(!t.home().join(".profile").exists());
    }

    #[cfg(unix)]
    #[test]
    fn fish_adds_and_removes_the_form_that_fish_keeps() {
        let mut t = unix("/usr/bin/fish");
        t.runner.answer("fish", &[], Output::ok(""));
        let dir = t.dir.path().to_string_lossy().into_owned();
        let q = crate::profile::fish_quote(&fish_form(&dir));
        assert_eq!(
            odd(&mut t, &["path", "add", &format!("{dir}/./")]),
            Exit::Done
        );
        assert_eq!(t.runner.calls()[1][2], format!("fish_add_path -U -- {q}"));
        assert_eq!(odd(&mut t, &["path", "--undo"]), Exit::Done);
        let script = t.runner.calls()[2][2].clone();
        assert!(script.contains(&format!("= {q};")), "{script}");
        assert!(
            script.ends_with("true; set -U fish_user_paths $keep"),
            "{script}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn fish_under_sudo_changes_nothing() {
        let mut t = unix("/usr/bin/fish");
        t.env.insert("SUDO_USER".into(), "you".into());
        t.runner.answer("fish", &[], Output::ok(""));
        t.runner.answer("chown", &[], Output::ok(""));
        let dir = t.dir.path().to_string_lossy().into_owned();
        assert_eq!(odd(&mut t, &["path", "add", &dir]), Exit::Failed);
        assert!(t.runner.calls().is_empty(), "{:?}", t.runner.calls());
        assert!(t.output().contains("without sudo"), "{}", t.output());
        assert!(state::steps(&t.ctx(), NAME).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn fish_undo_keeps_a_dir_that_the_person_added() {
        let mut t = unix("/usr/bin/fish");
        t.runner
            .answer("fish", &[], Output::ok("Hello!\nodd-has\n"));
        let dir = t.dir.path().to_string_lossy().into_owned();
        assert_eq!(odd(&mut t, &["path", "add", &dir]), Exit::Done);
        assert!(t.output().contains("already"), "{}", t.output());
        let before = t.runner.calls().len();
        assert_eq!(odd(&mut t, &["path", "--undo"]), Exit::Done);
        assert_eq!(t.runner.calls().len(), before, "{:?}", t.runner.calls());
    }

    #[test]
    fn fish_refuses_a_dir_that_does_not_exist() {
        let mut t = unix("/usr/bin/fish");
        let dir = format!("{}/no", t.dir.path().display());
        assert_eq!(odd(&mut t, &["path", "add", &dir]), Exit::Failed);
        assert!(t.runner.calls().is_empty());
    }

    #[test]
    fn fish_form_is_the_shortest_path() {
        assert_eq!(fish_form("/a//b/./c/../d/"), "/a/b/d");
        assert_eq!(fish_form("/"), "/");
    }

    #[test]
    fn undo_of_an_older_record_with_fish_removes_the_dir() {
        let mut t = unix("/usr/bin/fish");
        t.runner.answer("fish", &[], Output::ok(""));
        let old = r"set -U fish_user_paths (string match -v -- '/it\'s/' $fish_user_paths)";
        let step = Undo::Run {
            program: "fish".into(),
            args: vec!["-c".into(), old.into()],
        };
        state::record(&mut t.ctx(), NAME, step).unwrap();
        assert_eq!(odd(&mut t, &["path", "--undo"]), Exit::Done);
        let script = t.runner.calls()[0][2].clone();
        assert!(script.contains(r"= '/it\'s';"), "{script}");
    }

    const USER_PATH: &str = r"%USERPROFILE%\bin;C:\Tools";

    /// The user Path that Windows now has.
    fn user_path(t: &TestCtx, value: &str) {
        let answer = crate::winreg::exact("ExpandString", value);
        t.runner.answer("powershell", &[], answer);
    }

    /// Each value that `odd` wrote to the user Path.
    fn written(t: &TestCtx) -> Vec<String> {
        t.runner
            .calls()
            .into_iter()
            .filter(|c| c[0] == "reg" && c[1] == "add")
            .map(|c| c[c.iter().position(|a| a == "/d").unwrap() + 1].clone())
            .collect()
    }

    fn windows() -> TestCtx {
        let mut t = TestCtx::new(Os::Windows);
        t.env.insert("PATH".into(), r"C:\Windows;C:\Tools".into());
        user_path(&t, USER_PATH);
        t.runner.answer("reg", &["add"], Output::ok(""));
        t
    }

    #[test]
    fn windows_appends_to_the_user_path_and_keeps_variables() {
        let mut t = windows();
        assert_eq!(odd(&mut t, &["path", "add", r"C:\Odd"]), Exit::Done);
        let add = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c[1] == "add")
            .unwrap();
        let value = &add[add.iter().position(|a| a == "/d").unwrap() + 1];
        assert_eq!(value, r"%USERPROFILE%\bin;C:\Tools;C:\Odd");
        assert!(add.contains(&"REG_EXPAND_SZ".to_owned()));
    }

    #[test]
    fn windows_undo_removes_only_that_entry() {
        let mut t = windows();
        odd(&mut t, &["path", "add", r"C:\Odd"]);
        user_path(&t, &format!(r"{USER_PATH};c:\odd\"));
        assert_eq!(odd(&mut t, &["path", "--undo"]), Exit::Done);
        assert_eq!(written(&t).last().unwrap(), USER_PATH);
    }

    #[test]
    fn windows_keeps_a_letter_outside_of_ascii() {
        let mut t = windows();
        user_path(&t, "C:\\Users\\Jos\u{e9}\\bin");
        odd(&mut t, &["path", "add", r"C:\Odd"]);
        assert_eq!(written(&t), ["C:\\Users\\Jos\u{e9}\\bin;C:\\Odd"]);
    }

    #[test]
    fn windows_writes_nothing_when_it_cannot_read_the_path() {
        let mut t = windows();
        let denied = Output::fail(1, "Requested registry access is not allowed.");
        t.runner.answer("powershell", &[], denied.clone());
        assert_eq!(odd(&mut t, &["path", "add", r"C:\Odd"]), Exit::Failed);
        user_path(&t, USER_PATH);
        assert_eq!(odd(&mut t, &["path", "add", r"C:\Odd"]), Exit::Done);
        t.runner.answer("powershell", &[], denied);
        assert_eq!(odd(&mut t, &["path", "--undo"]), Exit::Failed);
        assert_eq!(written(&t).len(), 1, "only the add wrote");
    }

    #[test]
    fn windows_undo_of_an_entry_that_is_gone_writes_nothing() {
        let mut t = windows();
        odd(&mut t, &["path", "add", r"C:\Odd"]);
        user_path(&t, "C:\\Tools;;");
        assert_eq!(odd(&mut t, &["path", "--undo"]), Exit::Done);
        assert_eq!(written(&t).len(), 1);
    }

    #[test]
    fn windows_names_the_variable_path() {
        let mut t = TestCtx::new(Os::Windows);
        t.env.insert("Path".into(), r"C:\Windows;C:\Tools".into());
        odd(&mut t, &["path", "list"]);
        assert!(t.output().contains(r"C:\Tools"), "{}", t.output());
        assert_eq!(odd(&mut t, &["path", "add", r"C:\tools"]), Exit::Done);
        assert!(t.output().contains("already on PATH"), "{}", t.output());
    }

    #[test]
    fn remove_takes_out_one_dir_and_then_the_block() {
        let mut t = unix("/bin/zsh");
        std::fs::create_dir_all(t.home()).unwrap();
        std::fs::write(t.home().join(".zprofile"), "# mine\n").unwrap();
        odd(&mut t, &["path", "add", "/opt/$x"]);
        odd(&mut t, &["path", "add", "/opt/y"]);
        let read = |t: &TestCtx| std::fs::read_to_string(t.home().join(".zprofile")).unwrap();
        assert_eq!(odd(&mut t, &["path", "remove", "/opt/$x/"]), Exit::Done);
        let text = read(&t);
        assert!(!text.contains("$x") && text.contains("/opt/y"), "{text}");
        odd(&mut t, &["path", "remove", "/opt/y", "--dry-run"]);
        assert_eq!(read(&t), text);
        odd(&mut t, &["path", "remove", "/opt/y"]);
        assert_eq!(read(&t), "# mine\n");
        assert!(!t.home().join(".profile").exists());
    }

    #[test]
    fn remove_of_a_dir_of_the_person_changes_nothing() {
        let mut t = unix("/bin/bash");
        assert_eq!(odd(&mut t, &["path", "remove", "/usr/bin"]), Exit::Done);
        assert!(t.output().contains("did not add"), "{}", t.output());
        let mut t = windows();
        assert_eq!(odd(&mut t, &["path", "remove", r"C:\Tools"]), Exit::Done);
        assert!(t.output().contains("did not add"), "{}", t.output());
        assert!(written(&t).is_empty());
    }

    #[test]
    fn windows_remove_takes_out_one_entry_and_its_step() {
        let mut t = windows();
        odd(&mut t, &["path", "add", r"C:\Odd"]);
        user_path(&t, &format!(r"{USER_PATH};C:\Odd"));
        odd(&mut t, &["path", "add", r"C:\Two"]);
        user_path(&t, &format!(r"{USER_PATH};C:\Odd;C:\Two"));
        assert_eq!(odd(&mut t, &["path", "remove", "c:/odd/"]), Exit::Done);
        assert_eq!(*written(&t).last().unwrap(), format!(r"{USER_PATH};C:\Two"));
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn fish_remove_takes_out_one_dir() {
        let mut t = unix("/usr/bin/fish");
        t.runner.answer("fish", &[], Output::ok(""));
        let dir = t.dir.path().to_string_lossy().into_owned();
        odd(&mut t, &["path", "add", &dir]);
        let again = format!("{dir}/.//");
        assert_eq!(odd(&mut t, &["path", "remove", &again]), Exit::Done);
        assert!(t.runner.calls()[2][2].contains("set -U fish_user_paths $keep"));
        assert!(state::steps(&t.ctx(), NAME).unwrap().is_empty());
    }

    #[test]
    fn list_marks_repeats_and_missing_dirs() {
        let mut t = unix("/bin/bash");
        let real = t.dir.path().to_string_lossy().into_owned();
        t.env
            .insert("PATH".into(), format!("{real}:/no/such/dir:{real}/"));
        assert_eq!(odd(&mut t, &["path", "list"]), Exit::Done);
        let out = t.output();
        assert!(
            out.lines()
                .any(|l| l.contains("/no/such/dir") && l.contains("missing")),
            "{out}"
        );
        assert!(out.lines().any(|l| l.contains("repeat")), "{out}");
    }
}
