//! `odd changed`: show what an installer changed.
//!
//! `start` saves a snapshot, and `show` compares the computer with it.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{ArgMatches, Command};
use serde::{Deserialize, Serialize};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::{self, Undo};

pub mod diff;
pub mod places;

use places::{Part, Place};

const NAME: &str = "changed";
const DELETE: &str = "delete-snapshot";

/// The computer at one time.
#[derive(Serialize, Deserialize)]
struct Snapshot {
    /// Seconds since 1970.
    made: u64,
    places: Vec<Place>,
}

/// `odd changed`.
pub struct Changed;

impl Oddity for Changed {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Show what an installer changed: applications, startup items, services and PATH."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.subcommand(Command::new("start").about("Save a snapshot. Then run the installer"))
            .subcommand(Command::new("show").about("Show what changed since the snapshot"))
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        match m.subcommand_name() {
            Some("start") => start(ctx)?,
            Some("show") => show(ctx)?,
            _ => {
                ctx.say("Give a command: odd changed start, or odd changed show.");
                return Ok(Exit::Usage);
            }
        }
        Ok(Exit::Done)
    }
    fn undo_call(&self, action: &str, _arg: &str, ctx: &mut Ctx<'_>) -> Result<()> {
        if action != DELETE {
            bail!("odd changed has no undo step named {action}");
        }
        // The path comes from here and not from the record, so undo can
        // delete no other file.
        let path = snapshot_path(ctx);
        if path.exists() {
            ctx.remove_file(&path)?;
        }
        ctx.say("odd deletes only its snapshot. Each thing that the installer added stays.");
        Ok(())
    }
}

fn snapshot_path(ctx: &Ctx<'_>) -> PathBuf {
    ctx.state_dir.join("changed-snapshot.json")
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A time in the past, for a person.
fn ago(seconds: u64) -> String {
    let (n, unit) = match seconds {
        0..60 => return "less than a minute ago".into(),
        60..3600 => (seconds / 60, "minute"),
        3600..86_400 => (seconds / 3600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

fn start(ctx: &mut Ctx<'_>) -> Result<()> {
    let path = snapshot_path(ctx);
    if path.exists()
        && !ctx.dry_run
        && !ctx
            .ask
            .yes_no("odd has a snapshot already. Replace it?", true)
    {
        ctx.say("odd keeps the old snapshot.");
        return Ok(());
    }
    let places = places::read(ctx);
    for part in Part::ALL {
        let count: usize = places
            .iter()
            .filter(|p| p.part == part)
            .filter_map(|p| p.items.as_ref().ok())
            .map(|items| items.len())
            .sum();
        ctx.say(&format!("{}: {count}", part.title()));
    }
    for place in &places {
        if let Err(why) = &place.items {
            ctx.say(&format!("odd cannot read {}: {why}", place.name));
        }
    }
    let snapshot = Snapshot {
        made: now(),
        places,
    };
    ctx.write_file(&path, &serde_json::to_string_pretty(&snapshot)?)?;
    let step = Undo::Call {
        action: DELETE.into(),
        arg: path.to_string_lossy().into_owned(),
    };
    state::record(ctx, NAME, step)?;
    if !ctx.dry_run {
        ctx.say("odd saved the snapshot. Run the installer, then run: odd changed show");
    }
    Ok(())
}

fn show(ctx: &mut Ctx<'_>) -> Result<()> {
    let path = snapshot_path(ctx);
    let text = match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!("odd has no snapshot. Run odd changed start before the installer.")
        }
        other => other.with_context(|| format!("could not read {}", path.display()))?,
    };
    let old: Snapshot = serde_json::from_str(&text)
        .context("the snapshot is damaged. Run odd changed start again")?;
    let diff = diff::compare(&old.places, &places::read(ctx));

    let age = ago(now().saturating_sub(old.made));
    if diff.changes.is_empty() {
        ctx.say(&format!("odd found no change since the snapshot of {age}."));
    } else {
        ctx.say(&format!(
            "Since the snapshot of {age} (+ new, - gone, ~ changed):"
        ));
    }
    for part in Part::ALL {
        let mut title = Some(part.title());
        for c in diff.changes.iter().filter(|c| c.part == part) {
            if let Some(title) = title.take() {
                ctx.say("");
                ctx.say(title);
            }
            let detail = c
                .detail
                .as_ref()
                .map_or(String::new(), |d| format!(": {d}"));
            ctx.say(&format!(
                "  {} {}{detail}  ({})",
                c.what.sign(),
                c.item,
                c.place
            ));
        }
    }
    if !diff.skipped.is_empty() {
        ctx.say("");
        ctx.say("odd could not compare:");
        for line in &diff.skipped {
            ctx.say(&format!("  {line}"));
        }
    }
    ctx.say("");
    ctx.say("Another program can also cause a change in this time, such as an update.");
    ctx.say("odd cannot tell which program made a change.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oddity::dispatch;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        t.out.clear();
        let argv = ["odd", "changed"]
            .iter()
            .chain(args)
            .map(Into::into)
            .collect();
        dispatch(argv, &mut t.ctx(), &[&Changed])
    }

    /// What an installer does on macOS: an app, a launch agent, a daemon and
    /// a line in a shell file.
    fn install(t: &TestCtx) -> Vec<PathBuf> {
        let files = vec![
            t.sys("/Applications/New.app/Contents/Info.plist"),
            t.home().join("Library/LaunchAgents/new.agent.plist"),
            t.sys("/Library/LaunchDaemons/new.daemon.plist"),
            t.home().join(".zprofile"),
        ];
        for f in &files {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "new").unwrap();
        }
        files
    }

    const NOTE: &str = "Another program can also cause a change in this time";

    #[test]
    fn show_names_what_an_installer_added() {
        let mut t = TestCtx::new(Os::MacOs);
        assert_eq!(odd(&mut t, &["start"]), Exit::Done);
        install(&t);
        assert_eq!(odd(&mut t, &["show"]), Exit::Done);
        let out = t.output();
        for line in [
            "Applications\n  + New.app  (/Applications)",
            "Startup items\n  + new.agent.plist  (~/Library/LaunchAgents)",
            "Services\n  + new.daemon.plist  (/Library/LaunchDaemons)",
            "PATH, and the files that set it\n  + ~/.zprofile  (shell files)",
            NOTE,
        ] {
            assert!(out.contains(line), "no {line:?} in {out}");
        }
    }

    #[test]
    fn show_with_no_change_also_has_the_note() {
        let mut t = TestCtx::new(Os::MacOs);
        odd(&mut t, &["start"]);
        assert_eq!(odd(&mut t, &["show"]), Exit::Done);
        let out = t.output();
        assert!(out.contains("no change") && out.contains(NOTE), "{out}");
    }

    #[test]
    fn show_gives_the_state_of_a_service() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner
            .answer("systemctl", &[], Output::ok("a.service disabled enabled\n"));
        odd(&mut t, &["start"]);
        t.runner
            .answer("systemctl", &[], Output::ok("a.service enabled enabled\n"));
        odd(&mut t, &["show"]);
        assert!(
            t.output()
                .contains("~ a.service: disabled, now enabled  (systemd)"),
            "{}",
            t.output()
        );
    }

    #[test]
    fn show_names_a_place_that_it_cannot_compare() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner
            .answer("systemctl", &[], Output::fail(1, "no systemd here"));
        odd(&mut t, &["start"]);
        assert!(t.output().contains("odd cannot read systemd"));
        t.runner
            .answer("systemctl", &[], Output::ok("a.service enabled enabled\n"));
        odd(&mut t, &["show"]);
        let out = t.output();
        assert!(out.contains("could not compare") && !out.contains("+ a.service"));
    }

    #[test]
    fn show_with_no_snapshot_fails() {
        let mut t = TestCtx::new(Os::MacOs);
        assert_eq!(odd(&mut t, &["show"]), Exit::Failed);
        assert!(t.output().contains("odd changed start"), "{}", t.output());
    }

    #[test]
    fn show_of_a_damaged_snapshot_fails() {
        let mut t = TestCtx::new(Os::MacOs);
        odd(&mut t, &["start"]);
        let path = snapshot_path(&t.ctx());
        std::fs::write(path, "{").unwrap();
        assert_eq!(odd(&mut t, &["show"]), Exit::Failed);
        assert!(t.output().contains("damaged"), "{}", t.output());
    }

    #[test]
    fn no_command_exits_2() {
        let mut t = TestCtx::new(Os::MacOs);
        assert_eq!(odd(&mut t, &[]), Exit::Usage);
    }

    #[test]
    fn start_asks_before_it_replaces_a_snapshot() {
        let mut t = TestCtx::new(Os::MacOs);
        odd(&mut t, &["start"]);
        install(&t);
        t.ask.push("n");
        odd(&mut t, &["start"]);
        odd(&mut t, &["show"]);
        assert!(t.output().contains("New.app"), "the old snapshot stays");
        t.ask.push("y");
        odd(&mut t, &["start"]);
        odd(&mut t, &["show"]);
        assert!(t.output().contains("no change"), "{}", t.output());
    }

    #[test]
    fn undo_deletes_the_snapshot_and_nothing_else() {
        let mut t = TestCtx::new(Os::MacOs);
        odd(&mut t, &["start"]);
        let snapshot = snapshot_path(&t.ctx());
        assert!(snapshot.exists());
        let installed = install(&t);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert!(!snapshot.exists());
        for f in installed {
            assert!(f.exists(), "{} must stay", f.display());
        }
    }

    #[test]
    fn dry_run_saves_no_snapshot() {
        let mut t = TestCtx::new(Os::MacOs);
        assert_eq!(odd(&mut t, &["start", "--dry-run"]), Exit::Done);
        assert!(!snapshot_path(&t.ctx()).exists());
        assert!(state::steps(&t.ctx(), NAME).unwrap().is_empty());
    }

    #[test]
    fn dry_run_undo_keeps_the_snapshot() {
        let mut t = TestCtx::new(Os::MacOs);
        odd(&mut t, &["start"]);
        odd(&mut t, &["--undo", "--dry-run"]);
        assert!(snapshot_path(&t.ctx()).exists());
    }

    // Windows has no sudo, and the lock makes the folder there first.
    #[cfg(unix)]
    #[test]
    fn under_sudo_the_snapshot_belongs_to_the_person() {
        let mut t = TestCtx::new(Os::MacOs);
        t.env.insert("SUDO_USER".into(), "you".into());
        t.runner.answer("chown", &[], Output::ok(""));
        odd(&mut t, &["start"]);
        let calls = t.runner.calls();
        assert_eq!(calls[0][..3], ["chown", "-R", "you"]);
        // The first new folder, so no folder above the snapshot stays with root.
        assert_eq!(calls[0][3], t.home().join(".local").to_string_lossy());
        assert!(snapshot_path(&t.ctx()).starts_with(&calls[0][3]));
    }

    #[test]
    fn ago_is_for_a_person() {
        assert_eq!(ago(5), "less than a minute ago");
        assert_eq!(ago(60), "1 minute ago");
        assert_eq!(ago(7300), "2 hours ago");
        assert_eq!(ago(200_000), "2 days ago");
    }
}
