//! `odd env`: set an environment variable of the user for good.

use anyhow::{Result, bail};
use clap::{Arg, ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::{self, Undo};

const NAME: &str = "env";
const ENV_KEY: &str = r"HKCU\Environment";

/// `odd env`.
pub struct Env;

impl Oddity for Env {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Set an environment variable of the user for good."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.subcommand(
            Command::new("set")
                .about("Set a variable for each new shell or window")
                .arg(Arg::new("name").required(true))
                .arg(Arg::new("value").required(true).allow_hyphen_values(true)),
        )
        .subcommand(
            Command::new("unset")
                .about("Take out a variable that odd set, and put back the value before")
                .arg(Arg::new("name").required(true)),
        )
        .subcommand(Command::new("list").about("List the variables that odd set"))
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        match m.subcommand() {
            Some(("set", a)) => {
                let name = a.get_one::<String>("name").cloned().unwrap_or_default();
                let value = a.get_one::<String>("value").cloned().unwrap_or_default();
                if !valid_name(&name) {
                    ctx.say(&format!(
                        "{name} is not a name for a variable. Use letters, digits and _, and not a digit first."
                    ));
                    return Ok(Exit::Usage);
                }
                set(ctx, &name, &value)?;
                Ok(Exit::Done)
            }
            Some(("unset", a)) => {
                let name = a.get_one::<String>("name").cloned().unwrap_or_default();
                unset(ctx, &name)?;
                Ok(Exit::Done)
            }
            Some(("list", _)) => {
                list(ctx)?;
                Ok(Exit::Done)
            }
            _ => {
                ctx.say("Give a command: odd env set <NAME> <value>, odd env unset <NAME>, or odd env list.");
                Ok(Exit::Usage)
            }
        }
    }
}

/// `[A-Za-z_][A-Za-z0-9_]*`.
pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn set(ctx: &mut Ctx<'_>, name: &str, value: &str) -> Result<()> {
    if ctx.host.os == Os::Windows {
        let before = crate::winreg::read_exact(ctx, ENV_KEY, name)?;
        if before.as_ref().is_some_and(|(_, d)| d == value) {
            ctx.say(&format!("{name} has this value already."));
            return Ok(());
        }
        crate::winreg::set_from(ctx, NAME, ENV_KEY, name, before, ("REG_SZ", value))?;
        if !ctx.dry_run {
            crate::winreg::broadcast_change();
        }
        ctx.done(&format!("{name} is set for each new window."));
        return Ok(());
    }
    let shell = ctx.env.get("SHELL").cloned().unwrap_or_default();
    if shell.ends_with("fish") {
        let q = crate::profile::fish_quote(value);
        let read = fish_read(name);
        let out = ctx.query("fish", &["-c", &read])?;
        let undo = out.stdout.lines().find_map(|l| l.strip_prefix(FISH_UNDO));
        let Some(undo) = undo.filter(|_| out.success()) else {
            bail!("fish could not read {name}: {}", out.reason());
        };
        let undo = ("fish", vec!["-c".into(), undo.to_owned()]);
        state::change_value(ctx, NAME, &["fish", "-c", &read], undo, &mut |ctx| {
            let out = ctx.change("fish", &["-c", &format!("set -Ux {name} {q}")])?;
            if !out.success() {
                bail!("fish could not set {name}: {}", out.reason());
            }
            Ok(())
        })?;
        ctx.done(&format!("{name} is set for each new fish shell."));
        return Ok(());
    }
    if value.contains('\n') {
        bail!("a value for this shell cannot have a line break. odd changes nothing");
    }
    let line = format!("export {name}={}", crate::profile::sh_quote(value));
    for file in crate::profile::profiles(ctx, &shell) {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let body = crate::block::body(&text, NAME, "#").unwrap_or_default();
        let mut lines: Vec<String> = statements(&body)
            .into_iter()
            .filter(|s| name_of(s) != Some(name))
            .collect();
        lines.push(line.clone());
        state::upsert_block(ctx, NAME, &file, NAME, &lines.join("\n"), &|_: &str| false)?;
    }
    ctx.done(&format!("{name} is set for each new shell."));
    Ok(())
}

/// The start of the line that [`fish_read`] prints. The config of the person
/// can print other lines.
const FISH_UNDO: &str = "odd-undo:";

/// A fish script that prints the command that puts back the universal
/// variable: its items and its export, or its removal. fish gets each variable
/// of the environment as a global one, and that one hides the universal one.
fn fish_read(name: &str) -> String {
    let print = |flags: &str| {
        format!("echo {FISH_UNDO}(string escape -- set {flags} {name} ${name} | string join ' ')")
    };
    format!(
        "set -eg {name}; if set -qUx {name}; {}; else if set -qU {name}; {}; \
         else; echo '{FISH_UNDO}set -Ue {name}'; end",
        print("-Ux"),
        print("-Uu"),
    )
}

/// The statements of a block. An older `odd` wrote a value with a line break,
/// so a statement goes on until its last quote is closed. When a quote stays
/// open, for example after a line of the person, each line is a statement.
fn statements(body: &str) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    let mut open = false;
    for line in body.lines() {
        match all.last_mut() {
            Some(last) if open => {
                last.push('\n');
                last.push_str(line);
            }
            _ => all.push(line.to_owned()),
        }
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            match c {
                '\'' => open = !open,
                '\\' if !open => drop(chars.next()),
                _ => {}
            }
        }
    }
    if open {
        return body.lines().map(str::to_owned).collect();
    }
    all
}

/// The name of the variable that a statement sets.
fn name_of(statement: &str) -> Option<&str> {
    Some(statement.strip_prefix("export ")?.split_once('=')?.0)
}

/// The name of the variable that a step of Windows or of fish puts back.
fn name_of_step(step: &Undo) -> Option<String> {
    let (Undo::Run { program, args } | Undo::SetValue { program, args, .. }) = step else {
        return None;
    };
    match program.as_str() {
        // reg add <key> /v <name>
        "reg" => args.get(3).cloned(),
        // fish -c "set -Ux <name> <value>"
        _ => args.get(1)?.split_whitespace().nth(2).map(str::to_owned),
    }
}

/// Takes out one variable that `odd` set, and keeps the others.
fn unset(ctx: &mut Ctx<'_>, name: &str) -> Result<()> {
    let windows = ctx.host.os == Os::Windows;
    let same = |n: &str| n == name || (windows && n.eq_ignore_ascii_case(name));
    // Windows and fish have steps for each variable.
    let mut call = |_: &str, _: &str, _: &mut Ctx<'_>| Ok(());
    let steps = state::undo_some(ctx, NAME, &mut call, &|s: &Undo| {
        name_of_step(s).is_some_and(|n| same(&n))
    })?;
    if windows && steps > 0 && !ctx.dry_run {
        crate::winreg::broadcast_change();
    }
    let lines = !windows
        && crate::profile::edit_blocks(ctx, NAME, &|body: &str| {
            let mut all = statements(body);
            all.retain(|s| name_of(s) != Some(name));
            all.join("\n")
        })?;
    if steps == 0 && !lines {
        ctx.say(&format!("odd did not set {name}, so it changes nothing."));
    } else {
        ctx.done(&format!(
            "odd took its value of {name} out. A new shell or window has the value before, if there was one."
        ));
    }
    Ok(())
}

fn list(ctx: &mut Ctx<'_>) -> Result<()> {
    // Windows and fish keep the variables, so only the record has the names.
    let steps = state::steps(ctx, NAME)?;
    let mut names: Vec<String> = steps.iter().filter_map(name_of_step).collect();
    if ctx.host.os != Os::Windows {
        let text = std::fs::read_to_string(ctx.home.join(".profile")).unwrap_or_default();
        let body = crate::block::body(&text, NAME, "#").unwrap_or_default();
        let statements = statements(&body);
        names.extend(statements.iter().filter_map(|s| name_of(s)).map(Into::into));
    }
    if names.is_empty() {
        ctx.say("odd env has set no variable.");
    }
    let mut seen = Vec::new();
    for n in names {
        if !seen.contains(&n) {
            ctx.say(&n);
            seen.push(n);
        }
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
        let argv = ["odd", "env"].iter().chain(args).map(Into::into).collect();
        dispatch(argv, &mut t.ctx(), &[&Env])
    }

    fn unix() -> TestCtx {
        let mut t = TestCtx::new(Os::Linux);
        t.env.insert("SHELL".into(), "/bin/bash".into());
        t
    }

    fn profile(t: &TestCtx) -> String {
        std::fs::read_to_string(t.home().join(".profile")).unwrap()
    }

    #[test]
    fn set_writes_an_export_line() {
        let mut t = unix();
        assert_eq!(odd(&mut t, &["set", "EDITOR", "nvim"]), Exit::Done);
        assert!(
            profile(&t).contains("export EDITOR='nvim'"),
            "{}",
            profile(&t)
        );
    }

    #[test]
    fn a_dry_run_does_not_say_that_the_variable_is_set() {
        let mut t = unix();
        odd(&mut t, &["set", "EDITOR", "nvim", "--dry-run"]);
        assert!(t.output().contains("would write:"), "{}", t.output());
        assert!(!t.output().contains("is set"), "{}", t.output());
    }

    #[test]
    fn a_second_set_replaces_the_line() {
        let mut t = unix();
        odd(&mut t, &["set", "EDITOR", "nvim"]);
        odd(&mut t, &["set", "EDITOR", "hx"]);
        let text = profile(&t);
        assert!(
            text.contains("export EDITOR='hx'") && !text.contains("nvim"),
            "{text}"
        );
    }

    #[test]
    fn a_quote_in_the_value_survives() {
        let mut t = unix();
        odd(&mut t, &["set", "GREETING", "it's $HOME \"x\""]);
        assert!(
            profile(&t).contains(r#"export GREETING='it'\''s $HOME "x"'"#),
            "{}",
            profile(&t)
        );
    }

    #[test]
    fn a_value_with_a_line_break_is_refused() {
        let mut t = unix();
        assert_eq!(odd(&mut t, &["set", "A", "one\ntwo"]), Exit::Failed);
        assert!(!t.home().join(".profile").exists());
    }

    #[test]
    fn a_line_break_of_an_older_odd_goes_with_its_value() {
        let mut t = unix();
        let old = "export A='it'\\''s\nexport B=x'\nexport B='b'";
        std::fs::create_dir_all(t.home()).unwrap();
        let text = crate::block::upsert("", NAME, old, "#");
        std::fs::write(t.home().join(".profile"), text).unwrap();
        odd(&mut t, &["set", "B", "2"]);
        odd(&mut t, &["set", "A", "1"]);
        let body = crate::block::body(&profile(&t), NAME, "#").unwrap();
        assert_eq!(body, "export B='2'\nexport A='1'");
    }

    #[test]
    fn a_line_of_the_person_with_one_quote_hides_no_variable() {
        let body = "# don't\nexport A='1'\nexport B='2'";
        assert_eq!(statements(body).len(), 3);
    }

    #[test]
    fn a_bad_name_exits_2() {
        let mut t = unix();
        assert_eq!(odd(&mut t, &["set", "1BAD", "x"]), Exit::Usage);
        assert_eq!(odd(&mut t, &["set", "A-B", "x"]), Exit::Usage);
        assert!(!t.home().join(".profile").exists());
    }

    /// Windows with a value for EDITOR, or with none.
    fn windows(before: Option<&str>) -> TestCtx {
        let t = TestCtx::new(Os::Windows);
        t.runner.answer("reg", &["add"], Output::ok(""));
        t.runner.answer("reg", &["delete"], Output::ok(""));
        editor(&t, before);
        t
    }

    /// The answer of `reg query` for the value of EDITOR.
    fn reg(value: Option<&str>) -> Output {
        match value {
            Some(v) => Output::ok(&format!("\r\nK\r\n    EDITOR    REG_SZ    {v}\r\n")),
            None => Output::fail(1, "ERROR: not found"),
        }
    }

    /// The value of EDITOR that Windows now has.
    fn editor(t: &TestCtx, value: Option<&str>) {
        let exact = value.map(|v| crate::winreg::exact("String", v));
        let exact = exact.unwrap_or_else(|| Output::ok("None\r\n"));
        t.runner.answer("powershell", &[], exact);
        t.runner.answer("reg", &["query"], reg(value));
    }

    /// Runs `odd env set EDITOR <value>`, and Windows then has the value.
    fn windows_set(t: &mut TestCtx, before: Option<&str>, value: &str) {
        editor(t, before);
        t.runner.answer("reg", &["query"], reg(Some(value)));
        t.runner.answer_once("reg", &["query"], reg(before));
        assert_eq!(odd(t, &["set", "EDITOR", value]), Exit::Done);
        editor(t, Some(value));
    }

    fn calls(t: &TestCtx, verb: &str) -> Vec<Vec<String>> {
        t.runner
            .calls()
            .into_iter()
            .filter(|c| c[0] == "reg" && c[1] == verb)
            .collect()
    }

    #[test]
    fn windows_sets_the_user_value() {
        let mut t = windows(None);
        odd(&mut t, &["set", "EDITOR", "code -w"]);
        let add = &calls(&t, "add")[0];
        assert_eq!(
            add[2..],
            [
                "HKCU\\Environment",
                "/v",
                "EDITOR",
                "/t",
                "REG_SZ",
                "/d",
                "code -w",
                "/f"
            ]
        );
    }

    #[test]
    fn windows_undo_deletes_a_new_value() {
        let mut t = windows(None);
        windows_set(&mut t, None, "nvim");
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert_eq!(calls(&t, "delete").len(), 1);
    }

    #[test]
    fn windows_undo_puts_back_the_old_value() {
        let mut t = windows(Some("vim"));
        windows_set(&mut t, Some("vim"), "nvim");
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert_eq!(calls(&t, "add").last().unwrap()[8], "vim");
        assert!(calls(&t, "delete").is_empty());
    }

    #[test]
    fn windows_undo_keeps_a_value_that_the_person_set_later() {
        let mut t = windows(None);
        windows_set(&mut t, None, "nvim");
        editor(&t, Some("code"));
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Failed);
        assert!(calls(&t, "delete").is_empty(), "{}", t.output());
    }

    #[test]
    fn windows_does_not_change_a_value_that_it_cannot_read() {
        let mut t = windows(None);
        t.runner
            .answer("powershell", &[], Output::fail(1, "denied"));
        assert_eq!(odd(&mut t, &["set", "EDITOR", "nvim"]), Exit::Failed);
        assert!(calls(&t, "add").is_empty());
    }

    #[test]
    fn windows_list_shows_the_names() {
        let mut t = windows(None);
        windows_set(&mut t, None, "nvim");
        t.out.clear();
        odd(&mut t, &["list"]);
        assert_eq!(t.output(), "EDITOR\n");
    }

    fn fish(old: &str) -> TestCtx {
        let mut t = unix();
        t.env.insert("SHELL".into(), "/usr/bin/fish".into());
        t.runner.answer("fish", &[], Output::ok(""));
        fish_has(&t, old);
        t
    }

    /// The command that puts back the value that fish now has for EDITOR.
    fn fish_has(t: &TestCtx, undo: &str) {
        let answer = Output::ok(&format!("Hello!\nodd-undo:{undo}\n"));
        t.runner
            .answer("fish", &["-c", &fish_read("EDITOR")], answer);
    }

    /// Runs `odd env set EDITOR nvim`, and fish then has the value.
    fn fish_set(t: &mut TestCtx, old: &str) {
        fish_has(t, "set -Ux EDITOR nvim");
        let read = ["-c", &fish_read("EDITOR")];
        for _ in 0..2 {
            let answer = Output::ok(&format!("Hello!\nodd-undo:{old}\n"));
            t.runner.answer_once("fish", &read, answer);
        }
        assert_eq!(odd(t, &["set", "EDITOR", "nvim"]), Exit::Done);
    }

    #[test]
    fn fish_undo_puts_back_the_value_before() {
        for old in ["set -Ux EDITOR 'vim -u x' b", "set -Ue EDITOR"] {
            let mut t = fish(old);
            fish_set(&mut t, old);
            assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
            assert_eq!(*t.runner.calls().last().unwrap(), ["fish", "-c", old]);
        }
    }

    #[test]
    fn fish_undo_keeps_a_value_that_the_person_set_later() {
        let old = "set -Ue EDITOR";
        let mut t = fish(old);
        fish_set(&mut t, old);
        fish_has(&t, "set -Ux EDITOR hx");
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Failed);
        assert!(!t.runner.calls().iter().any(|c| c[2] == old));
    }

    #[test]
    fn fish_changes_nothing_when_it_cannot_read_the_value() {
        let mut t = fish("");
        t.runner.answer(
            "fish",
            &["-c", &fish_read("EDITOR")],
            Output::fail(127, "x"),
        );
        assert_eq!(odd(&mut t, &["set", "EDITOR", "nvim"]), Exit::Failed);
        assert_eq!(t.runner.calls().len(), 1);
    }

    #[test]
    fn fish_list_shows_the_names() {
        let mut t = fish("");
        fish_set(&mut t, "set -Ue EDITOR");
        t.out.clear();
        odd(&mut t, &["list"]);
        assert_eq!(t.output(), "EDITOR\n");
    }

    #[test]
    fn fish_under_sudo_changes_nothing_and_keeps_the_record() {
        let old = "set -Ue EDITOR";
        let mut t = fish(old);
        fish_set(&mut t, old);
        t.env.insert("SUDO_USER".into(), "you".into());
        t.runner.answer("chown", &[], Output::ok(""));
        // Root has no such variable.
        fish_has(&t, old);
        let calls = t.runner.calls().len();
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Failed);
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap().len(), 1);
        assert_eq!(odd(&mut t, &["set", "PAGER", "less"]), Exit::Failed);
        assert_eq!(odd(&mut t, &["unset", "EDITOR"]), Exit::Failed);
        assert_eq!(state::steps(&t.ctx(), NAME).unwrap().len(), 1);
        let fish = |c: &&Vec<String>| c[0] == "fish";
        assert_eq!(t.runner.calls()[calls..].iter().filter(fish).count(), 0);
        assert!(t.output().contains("without sudo"), "{}", t.output());
    }

    #[test]
    fn list_shows_the_names_of_an_older_record() {
        let mut t = unix();
        let step = Undo::Run {
            program: "fish".into(),
            args: vec!["-c".into(), "set -Ue PAGER".into()],
        };
        state::record(&mut t.ctx(), NAME, step).unwrap();
        odd(&mut t, &["list"]);
        assert_eq!(t.output(), "PAGER\n");
    }

    #[test]
    fn unset_takes_out_one_variable_and_then_the_block() {
        let mut t = unix();
        std::fs::create_dir_all(t.home()).unwrap();
        std::fs::write(t.home().join(".profile"), "export A=mine\n").unwrap();
        odd(&mut t, &["set", "A", "1"]);
        odd(&mut t, &["set", "AB", "2"]);
        odd(&mut t, &["unset", "A", "--dry-run"]);
        assert!(profile(&t).contains("export A='1'"));
        assert_eq!(odd(&mut t, &["unset", "A"]), Exit::Done);
        let text = profile(&t);
        assert_eq!(
            crate::block::body(&text, NAME, "#").unwrap(),
            "export AB='2'"
        );
        odd(&mut t, &["unset", "AB"]);
        assert_eq!(profile(&t), "export A=mine\n");
        t.out.clear();
        assert_eq!(odd(&mut t, &["unset", "A"]), Exit::Done);
        assert!(t.output().contains("did not set A"), "{}", t.output());
    }

    #[test]
    fn windows_unset_puts_back_the_value_before() {
        let mut t = windows(Some("vim"));
        windows_set(&mut t, Some("vim"), "nvim");
        assert_eq!(odd(&mut t, &["unset", "editor"]), Exit::Done);
        assert_eq!(calls(&t, "add").last().unwrap()[8], "vim");
        assert!(state::steps(&t.ctx(), NAME).unwrap().is_empty());
    }

    #[test]
    fn windows_unset_keeps_a_value_that_the_person_set_later() {
        let mut t = windows(None);
        windows_set(&mut t, None, "nvim");
        editor(&t, Some("code"));
        assert_eq!(odd(&mut t, &["unset", "EDITOR"]), Exit::Failed);
        assert!(calls(&t, "delete").is_empty());
    }

    #[test]
    fn fish_unset_puts_back_the_value_before() {
        let old = "set -Ux EDITOR vim";
        let mut t = fish(old);
        fish_set(&mut t, old);
        assert_eq!(odd(&mut t, &["unset", "EDITOR"]), Exit::Done);
        assert_eq!(*t.runner.calls().last().unwrap(), ["fish", "-c", old]);
    }

    #[test]
    fn list_shows_the_names() {
        let mut t = unix();
        odd(&mut t, &["set", "EDITOR", "nvim"]);
        t.out.clear();
        odd(&mut t, &["list"]);
        assert!(t.output().contains("EDITOR"), "{}", t.output());
    }
}
