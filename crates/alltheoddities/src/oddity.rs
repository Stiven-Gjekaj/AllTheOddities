//! The shape of an oddity, the list of them, and the run of one.

use std::ffi::OsString;

use clap::ArgMatches;
use serde::Serialize;

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::state::Undo;

/// What a release promises about an oddity. docs/releasing.md gives the rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Label {
    /// Flags and output can change in any release.
    Experimental,
    /// Flags and exit codes stay the same.
    Stable,
    /// It still runs, and it goes away in a later release.
    Deprecated,
}

impl Label {
    pub fn word(self) -> &'static str {
        match self {
            Label::Experimental => "experimental",
            Label::Stable => "stable",
            Label::Deprecated => "deprecated",
        }
    }
}

/// One oddity: one subcommand of `odd`.
pub trait Oddity: Sync {
    fn name(&self) -> &'static str;
    fn summary(&self) -> &'static str;
    fn hosts(&self) -> &'static [Os];
    fn label(&self) -> Label {
        Label::Experimental
    }
    /// The arguments of the oddity. The common flags come from cli.rs.
    fn args(&self, cmd: clap::Command) -> clap::Command {
        cmd
    }
    /// False for an oddity that changes nothing.
    fn can_undo(&self) -> bool {
        true
    }
    /// True when this run needs an administrator. `odd` checks it before
    /// `run`, so a run never stops halfway for lack of rights.
    fn needs_admin(&self, _m: &ArgMatches, _ctx: &Ctx<'_>) -> bool {
        false
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> anyhow::Result<Exit>;
    /// True when the changes belong to one person, and `sudo` reaches the
    /// settings of root in their place. Then undo under `sudo` does nothing.
    fn no_undo_under_sudo(&self, _os: Os) -> bool {
        false
    }
    /// Runs before the first undo step, for a warning to the person.
    fn before_undo(&self, _ctx: &mut Ctx<'_>) {}
    /// True when a run can wait for a long time before its first change. Then
    /// `run` calls [`crate::state::lock`] after the wait, and `odd` does not
    /// do it before `run`.
    fn locks_later(&self) -> bool {
        false
    }
    /// Reverts one `Undo::Call` step that this oddity recorded.
    fn undo_call(&self, action: &str, _arg: &str, _ctx: &mut Ctx<'_>) -> anyhow::Result<()> {
        anyhow::bail!("odd {} has no undo step named {action}", self.name())
    }
    /// The reason why undo keeps a step, when `skipped` has the newer steps
    /// that undo could not revert. None reverts the step.
    fn keep_step(&self, _step: &Undo, _skipped: &[Undo]) -> Option<String> {
        None
    }
}

/// Each oddity of this build. To add one: add its file, and one line here.
pub static ODDITIES: &[&dyn Oddity] = &[
    &crate::oddities::path::Path,
    &crate::oddities::ssh::Ssh,
    &crate::oddities::git::Git,
    &crate::oddities::env::Env,
    &crate::oddities::tweaks::Tweaks,
    &crate::oddities::hostname::Hostname,
    &crate::oddities::hosts::Hosts,
    &crate::oddities::dns::Dns,
    &crate::oddities::wifi_pass::WifiPass,
    &crate::oddities::firewall::Firewall,
    &crate::oddities::share::Share,
    &crate::oddities::expose::Expose,
    &crate::oddities::carry::Carry,
    &crate::oddities::remote::Remote,
    &crate::oddities::font::Font,
    &crate::oddities::devcert::Devcert,
    &crate::oddities::autostart::Autostart,
    &crate::oddities::cache_purge::CachePurge,
    &crate::oddities::apps::Apps,
    &crate::oddities::dualboot_clock::DualbootClock,
    &crate::oddities::break_file::Break,
    &crate::oddities::changed::Changed,
];

/// Parses `argv` and runs the command. Each message goes to `ctx.out`.
pub fn dispatch(argv: Vec<OsString>, ctx: &mut Ctx<'_>, oddities: &[&dyn Oddity]) -> Exit {
    let shown: Vec<String> = argv
        .iter()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let m = match crate::cli::command(oddities).try_get_matches_from(argv) {
        Ok(m) => m,
        Err(e) => {
            ctx.say(e.render().to_string().trim_end());
            return if e.use_stderr() {
                Exit::Usage
            } else {
                Exit::Done
            };
        }
    };
    let Some((name, sub)) = m.subcommand() else {
        return Exit::Usage;
    };
    if name == "update" {
        ctx.dry_run |= sub.get_flag("dry-run");
        let result = std::env::current_exe()
            .map_err(anyhow::Error::from)
            .and_then(|exe| crate::oddities::update::run(ctx, &exe));
        return match result {
            Ok(exit) => exit,
            Err(e) => {
                ctx.say(&format!("odd update: {e:#}"));
                Exit::Failed
            }
        };
    }
    if name == "list" {
        crate::oddities::list::run(oddities, sub.get_flag("json"), ctx);
        return Exit::Done;
    }
    let Some(oddity) = oddities.iter().find(|o| o.name() == name) else {
        return Exit::Usage;
    };
    if sub.get_flag("dry-run") {
        ctx.dry_run = true;
    }
    if !oddity.hosts().contains(&ctx.host.os) {
        ctx.say(&format!("odd {name} does not run on {} yet.", ctx.host.os));
        return Exit::Usage;
    }
    if ctx.home.as_os_str().is_empty() {
        ctx.say("odd does not know your home directory. Set HOME to its full path.");
        return Exit::Failed;
    }
    let undo = sub.get_flag("undo");
    let locks = oddity.can_undo() && (undo || !oddity.locks_later());
    let _lock = (locks && !ctx.dry_run).then(|| crate::state::lock(ctx));
    if undo {
        return run_undo(*oddity, &shown, ctx);
    }
    ctx.system_change = oddity.needs_admin(sub, ctx);
    if !ctx.dry_run && !ctx.is_admin && ctx.system_change {
        return needs_admin(name, &shown, ctx);
    }
    match oddity.run(sub, ctx) {
        Ok(exit) => exit,
        Err(e) => {
            ctx.say(&format!("odd {name}: {e:#}"));
            Exit::Failed
        }
    }
}

/// Says that this run needs an administrator, and how to run it again.
fn needs_admin(name: &str, args: &[String], ctx: &mut Ctx<'_>) -> Exit {
    ctx.say(&format!(
        "odd {name} needs an administrator. It changed nothing."
    ));
    ctx.say_run_again(args);
    Exit::NeedsAdmin
}

fn run_undo(oddity: &dyn Oddity, args: &[String], ctx: &mut Ctx<'_>) -> Exit {
    let name = oddity.name();
    if !oddity.can_undo() {
        ctx.say(&format!(
            "odd {name} changes nothing, so it has nothing to undo."
        ));
        return Exit::Usage;
    }
    if ctx.env.contains_key("SUDO_USER") && oddity.no_undo_under_sudo(ctx.host.os) {
        ctx.say("These settings belong to one person, and sudo changes the ones of root.");
        ctx.say(&format!("Run odd {name} --undo without sudo."));
        return Exit::Usage;
    }
    // Before the first step: with half of the steps undone, a server can
    // refuse passwords and have no key.
    if !ctx.dry_run
        && !ctx.is_admin
        && matches!(crate::state::undo_needs_admin(ctx, name), Ok(true))
    {
        return needs_admin(name, args, ctx);
    }
    oddity.before_undo(ctx);
    let mut call = |action: &str, arg: &str, ctx: &mut Ctx<'_>| oddity.undo_call(action, arg, ctx);
    let keep = |step: &Undo, skipped: &[Undo]| oddity.keep_step(step, skipped);
    let report = match crate::state::undo_with(ctx, name, &mut call, &keep) {
        Ok(r) => r,
        Err(e) => {
            ctx.say(&format!("odd {name}: {e:#}"));
            return Exit::Failed;
        }
    };
    if report.undone.is_empty() && report.skipped.is_empty() {
        ctx.say(&format!("odd {name} has no recorded change to undo."));
        return Exit::Done;
    }
    let undone = if ctx.dry_run { "Would undo" } else { "Undone" };
    for line in &report.undone {
        ctx.say(&format!("{undone}: {line}"));
    }
    for line in &report.skipped {
        ctx.say(&format!("Skipped: {line}"));
    }
    if report.skipped.is_empty() {
        Exit::Done
    } else {
        Exit::Failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::run::Output;
    use crate::testing::TestCtx;

    struct Probe {
        hosts: &'static [Os],
        admin: bool,
        undo: bool,
    }

    impl Oddity for Probe {
        fn name(&self) -> &'static str {
            "probe"
        }
        fn summary(&self) -> &'static str {
            "A test oddity."
        }
        fn hosts(&self) -> &'static [Os] {
            self.hosts
        }
        fn can_undo(&self) -> bool {
            self.undo
        }
        fn needs_admin(&self, _m: &clap::ArgMatches, _ctx: &Ctx<'_>) -> bool {
            self.admin
        }
        fn run(&self, _m: &clap::ArgMatches, ctx: &mut Ctx<'_>) -> anyhow::Result<Exit> {
            ctx.change("touch", &["x"])?;
            Ok(Exit::Done)
        }
    }

    const ALL: &[Os] = &[Os::MacOs, Os::Linux, Os::Windows];

    fn argv(args: &[&str]) -> Vec<std::ffi::OsString> {
        std::iter::once("odd")
            .chain(args.iter().copied())
            .map(Into::into)
            .collect()
    }

    #[test]
    fn an_oddity_on_another_host_exits_2() {
        let mut t = TestCtx::new(Os::Windows);
        let p = Probe {
            hosts: &[Os::Linux],
            admin: false,
            undo: true,
        };
        let exit = dispatch(argv(&["probe"]), &mut t.ctx(), &[&p]);
        assert_eq!(exit, Exit::Usage);
        assert!(
            t.output()
                .contains("odd probe does not run on Windows yet."),
            "{}",
            t.output()
        );
        assert!(t.runner.calls().is_empty());
    }

    #[test]
    fn needs_admin_exits_3_and_runs_nothing() {
        let mut t = TestCtx::new(Os::Linux);
        t.is_admin = false;
        let p = Probe {
            hosts: ALL,
            admin: true,
            undo: true,
        };
        let exit = dispatch(argv(&["probe", "--yes"]), &mut t.ctx(), &[&p]);
        assert_eq!(exit, Exit::NeedsAdmin);
        assert!(t.runner.calls().is_empty());
        assert!(
            t.output().contains("Run again with: sudo odd probe --yes"),
            "{}",
            t.output()
        );
    }

    #[test]
    fn needs_admin_on_windows_names_an_administrator_shell() {
        let mut t = TestCtx::new(Os::Windows);
        t.is_admin = false;
        let p = Probe {
            hosts: ALL,
            admin: true,
            undo: true,
        };
        dispatch(argv(&["probe"]), &mut t.ctx(), &[&p]);
        assert!(
            t.output().contains("as administrator: odd probe"),
            "{}",
            t.output()
        );
    }

    #[test]
    fn a_run_runs() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner.answer("touch", &[], Output::ok(""));
        let p = Probe {
            hosts: ALL,
            admin: false,
            undo: true,
        };
        assert_eq!(dispatch(argv(&["probe"]), &mut t.ctx(), &[&p]), Exit::Done);
        assert_eq!(t.runner.calls().len(), 1);
    }

    #[test]
    fn dry_run_flag_reaches_the_context() {
        let mut t = TestCtx::new(Os::Linux);
        let p = Probe {
            hosts: ALL,
            admin: false,
            undo: true,
        };
        dispatch(argv(&["probe", "--dry-run"]), &mut t.ctx(), &[&p]);
        assert!(t.runner.calls().is_empty());
        assert!(t.output().contains("would run: touch x"));
    }

    #[test]
    fn undo_calls_the_state() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner.answer("rm", &[], Output::ok(""));
        let step = crate::state::Undo::Run {
            program: "rm".into(),
            args: vec!["y".into()],
        };
        crate::state::record(&mut t.ctx(), "probe", step).unwrap();
        let p = Probe {
            hosts: ALL,
            admin: false,
            undo: true,
        };
        assert_eq!(
            dispatch(argv(&["probe", "--undo"]), &mut t.ctx(), &[&p]),
            Exit::Done
        );
        assert_eq!(t.runner.calls(), vec![vec!["rm", "y"]]);
    }

    #[test]
    fn undo_of_an_oddity_that_changes_nothing_exits_2() {
        let mut t = TestCtx::new(Os::Linux);
        let p = Probe {
            hosts: ALL,
            admin: false,
            undo: false,
        };
        assert_eq!(
            dispatch(argv(&["probe", "--undo"]), &mut t.ctx(), &[&p]),
            Exit::Usage
        );
        assert!(t.output().contains("nothing to undo"));
    }

    #[test]
    fn a_bad_option_exits_2() {
        let mut t = TestCtx::new(Os::Linux);
        let p = Probe {
            hosts: ALL,
            admin: false,
            undo: true,
        };
        assert_eq!(
            dispatch(argv(&["probe", "--nope"]), &mut t.ctx(), &[&p]),
            Exit::Usage
        );
    }

    #[test]
    fn update_is_a_command_of_odd() {
        let mut t = TestCtx::new(Os::Linux);
        // The fake network has no release, so the update fails, but it parses.
        assert_eq!(
            dispatch(argv(&["update", "--dry-run"]), &mut t.ctx(), &[]),
            Exit::Failed
        );
        assert!(t.output().starts_with("odd update:"), "{}", t.output());
    }

    #[test]
    fn list_json_has_each_oddity() {
        let mut t = TestCtx::new(Os::Linux);
        let p = Probe {
            hosts: &[Os::Linux],
            admin: false,
            undo: true,
        };
        assert_eq!(
            dispatch(argv(&["list", "--json"]), &mut t.ctx(), &[&p]),
            Exit::Done
        );
        let v: serde_json::Value = serde_json::from_str(&t.output()).unwrap();
        assert_eq!(v[0]["name"], "probe");
        assert_eq!(v[0]["label"], "experimental");
        assert_eq!(v[0]["hosts"][0], "linux");
        assert_eq!(v[0]["summary"], "A test oddity.");
    }

    #[test]
    fn list_shows_a_row_for_each_oddity() {
        let mut t = TestCtx::new(Os::Linux);
        let p = Probe {
            hosts: ALL,
            admin: false,
            undo: true,
        };
        dispatch(argv(&["list"]), &mut t.ctx(), &[&p]);
        let row = t
            .output()
            .lines()
            .find(|l| l.starts_with("probe"))
            .unwrap()
            .to_owned();
        assert!(
            row.contains("experimental") && row.contains("A test oddity."),
            "{row}"
        );
    }

    fn admin_probe() -> Probe {
        Probe {
            hosts: ALL,
            admin: true,
            undo: true,
        }
    }

    #[test]
    fn undo_of_a_system_change_needs_an_administrator() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner.answer("touch", &[], Output::ok(""));
        t.runner.answer("rm", &[], Output::ok(""));
        let undo = |t: &mut TestCtx, args: &[&str]| {
            let args = [&["probe", "--undo"], args].concat();
            dispatch(argv(&args), &mut t.ctx(), &[&Recorder(admin_probe())])
        };
        dispatch(argv(&["probe"]), &mut t.ctx(), &[&Recorder(admin_probe())]);
        t.is_admin = false;
        assert_eq!(undo(&mut t, &[]), Exit::NeedsAdmin);
        assert!(t.runner.calls().is_empty());
        let again = "Run again with: sudo odd probe --undo";
        assert!(t.output().contains(again), "{}", t.output());
        assert_eq!(undo(&mut t, &["--dry-run"]), Exit::Done);
        let out = t.output();
        assert!(out.contains("Would undo: run rm x"), "{out}");
        assert!(!out.contains("Undone"), "{out}");
        assert!(t.runner.calls().is_empty());
        t.is_admin = true;
        assert_eq!(undo(&mut t, &[]), Exit::Done);
        assert_eq!(t.runner.calls(), [["rm", "x"]]);
    }

    #[test]
    fn undo_of_a_change_for_the_person_needs_no_administrator() {
        let mut t = TestCtx::new(Os::Linux);
        t.is_admin = false;
        t.runner.answer("rm", &[], Output::ok(""));
        let p = Recorder(Probe {
            admin: false,
            ..admin_probe()
        });
        dispatch(argv(&["probe"]), &mut t.ctx(), &[&p]);
        let exit = dispatch(argv(&["probe", "--undo"]), &mut t.ctx(), &[&p]);
        assert_eq!(exit, Exit::Done);
    }

    /// The record of an older version does not say who made the change.
    #[cfg(unix)]
    #[test]
    fn undo_in_a_folder_of_the_administrator_needs_an_administrator() {
        use std::os::unix::fs::PermissionsExt;
        let mut t = TestCtx::new(Os::Linux);
        let path = t.sys("/etc/x/odd.conf");
        t.ctx().write_file(&path, "a").unwrap();
        let step = crate::state::Undo::RestoreFile {
            path: path.clone(),
            before: None,
            after_sha256: crate::state::sha256_hex(b"a"),
        };
        crate::state::record(&mut t.ctx(), "probe", step).unwrap();
        let mode = |m| {
            let mode = std::fs::Permissions::from_mode(m);
            std::fs::set_permissions(path.parent().unwrap(), mode).unwrap();
        };
        mode(0o555);
        t.is_admin = false;
        let undo = argv(&["probe", "--undo"]);
        let exit = dispatch(undo, &mut t.ctx(), &[&admin_probe()]);
        mode(0o755);
        assert_eq!(exit, Exit::NeedsAdmin);
        assert!(path.exists());
    }

    /// A probe that records its change.
    struct Recorder(Probe);

    impl Oddity for Recorder {
        fn name(&self) -> &'static str {
            self.0.name()
        }
        fn summary(&self) -> &'static str {
            self.0.summary()
        }
        fn hosts(&self) -> &'static [Os] {
            self.0.hosts
        }
        fn needs_admin(&self, _m: &clap::ArgMatches, _ctx: &Ctx<'_>) -> bool {
            self.0.admin
        }
        fn run(&self, _m: &clap::ArgMatches, ctx: &mut Ctx<'_>) -> anyhow::Result<Exit> {
            let step = crate::state::Undo::Run {
                program: "rm".into(),
                args: vec!["x".into()],
            };
            crate::state::record(ctx, "probe", step)?;
            Ok(Exit::Done)
        }
    }

    #[test]
    fn without_a_home_an_oddity_does_not_run() {
        let mut t = TestCtx::new(Os::Linux);
        let p = Probe {
            hosts: ALL,
            admin: false,
            undo: true,
        };
        for args in [&["probe"][..], &["probe", "--undo"]] {
            let mut ctx = t.ctx();
            ctx.home = std::path::PathBuf::new();
            assert_eq!(dispatch(argv(args), &mut ctx, &[&p]), Exit::Failed);
        }
        assert!(t.output().contains("HOME"), "{}", t.output());
        let mut ctx = t.ctx();
        ctx.home = std::path::PathBuf::new();
        assert_eq!(dispatch(argv(&["list"]), &mut ctx, &[&p]), Exit::Done);
    }

    /// Reads a number, and writes the next one.
    struct Counter;

    impl Oddity for Counter {
        fn name(&self) -> &'static str {
            "counter"
        }
        fn summary(&self) -> &'static str {
            "A test oddity."
        }
        fn hosts(&self) -> &'static [Os] {
            ALL
        }
        fn run(&self, _m: &clap::ArgMatches, ctx: &mut Ctx<'_>) -> anyhow::Result<Exit> {
            let path = ctx.home.join("number");
            let number: u32 = std::fs::read_to_string(&path)?.parse()?;
            std::thread::sleep(std::time::Duration::from_millis(1));
            ctx.write_file(&path, &(number + 1).to_string())?;
            Ok(Exit::Done)
        }
    }

    #[test]
    fn two_runs_at_the_same_time_lose_no_change() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("number"), "0").unwrap();
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    let mut t = TestCtx::new(Os::Linux);
                    for _ in 0..10 {
                        let mut ctx = t.ctx();
                        ctx.home = dir.path().to_owned();
                        ctx.state_dir = dir.path().join("state");
                        dispatch(argv(&["counter"]), &mut ctx, &[&Counter]);
                    }
                });
            }
        });
        let number = std::fs::read_to_string(dir.path().join("number")).unwrap();
        assert_eq!(number, "40");
    }
}
