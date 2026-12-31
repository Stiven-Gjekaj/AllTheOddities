//! The record of the changes that an oddity made, so `--undo` can revert them.
//!
//! Each oddity has one file in the state directory. It holds no secret.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ctx::Ctx;

/// One step that reverts one change.
#[derive(Serialize, Deserialize, PartialEq, Eq, Debug, Clone)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Undo {
    /// Removes the managed block `name` from a file.
    RemoveBlock {
        path: PathBuf,
        name: String,
        comment: String,
    },
    /// Puts back the text of a file, or deletes it when `before` is none.
    /// It skips a file that changed again after `odd` wrote it.
    RestoreFile {
        path: PathBuf,
        before: Option<String>,
        after_sha256: String,
    },
    /// Runs a host command.
    Run { program: String, args: Vec<String> },
    /// Calls `Oddity::undo_call` of the oddity that recorded it.
    Call { action: String, arg: String },
}

impl Undo {
    fn describe(&self) -> String {
        match self {
            Undo::RemoveBlock { path, name, .. } => {
                format!("remove the block {name} from {}", path.display())
            }
            Undo::RestoreFile {
                path, before: None, ..
            } => format!("delete {}", path.display()),
            Undo::RestoreFile { path, .. } => format!("put back {}", path.display()),
            Undo::Run { program, args } => format!("run {program} {}", args.join(" ")),
            Undo::Call { action, arg } => format!("{action} {arg}"),
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct File {
    steps: Vec<Undo>,
}

/// What `undo` did, and what it skipped, with the reason.
#[derive(Debug, Default)]
pub struct UndoReport {
    pub undone: Vec<String>,
    pub skipped: Vec<String>,
}

/// The SHA-256 of some bytes, as lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The text of a file, or none when there is no file. A file that `odd`
/// cannot read, or that is not UTF-8, is an error and not an empty file: a
/// write would lose its text.
pub fn read_text(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) if e.kind() == ErrorKind::InvalidData => bail!(
            "{} is not UTF-8 text, so odd does not change it",
            path.display()
        ),
        Err(e) => Err(e).with_context(|| format!("could not read {}", path.display())),
    }
}

fn path_of(ctx: &Ctx<'_>, oddity: &str) -> PathBuf {
    ctx.state_dir.join(format!("{oddity}.json"))
}

/// The recorded steps of an oddity, oldest first.
pub fn steps(ctx: &Ctx<'_>, oddity: &str) -> Result<Vec<Undo>> {
    Ok(load(&path_of(ctx, oddity))?.steps)
}

fn load(path: &Path) -> Result<File> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .with_context(|| format!("the state file {} is damaged", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(File::default()),
        Err(e) => Err(e).with_context(|| format!("could not read {}", path.display())),
    }
}

fn save(path: &Path, file: &File) -> Result<()> {
    if file.steps.is_empty() {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(file)?)
        .with_context(|| format!("could not write {}", path.display()))
}

/// Records a step before the change that it reverts. A step that is there
/// already is not added again. A second change to a file joins the first one:
/// it keeps the first text, and takes the new checksum. When the person
/// changed the file between the two, it is a step of its own, so undo goes
/// back to the text of the person. In dry-run it records nothing.
pub fn record(ctx: &mut Ctx<'_>, oddity: &str, step: Undo) -> Result<()> {
    if let Undo::RestoreFile {
        path,
        before: None,
        after_sha256,
    } = &step
        && path.exists()
        && std::fs::read(path)
            .map(|now| sha256_hex(&now))
            .ok()
            .as_ref()
            != Some(after_sha256)
    {
        // Undo would delete a file that odd did not make.
        read_text(path)?;
        bail!("{} exists already, so odd keeps it", path.display());
    }
    if ctx.dry_run {
        return Ok(());
    }
    let path = path_of(ctx, oddity);
    let mut file = load(&path)?;
    if file.steps.contains(&step) {
        return Ok(());
    }
    if let Undo::RestoreFile {
        path: p,
        before: text,
        after_sha256: new_sum,
    } = &step
        && let Some(Undo::RestoreFile {
            before,
            after_sha256,
            ..
        }) = file
            .steps
            .iter_mut()
            .rfind(|s| matches!(s, Undo::RestoreFile { path, .. } if path == p))
        && (text == before
            || text.as_ref().map(|t| sha256_hex(t.as_bytes())).as_ref() == Some(after_sha256))
    {
        *after_sha256 = new_sum.clone();
        return save_as_person(ctx, &path, &file);
    }
    file.steps.push(step);
    save_as_person(ctx, &path, &file)
}

/// Saves the record. Under sudo, gives the record, and each directory that
/// the save made, to the person who ran sudo. Else a later run without sudo
/// could not write its record.
fn save_as_person(ctx: &mut Ctx<'_>, path: &Path, file: &File) -> Result<()> {
    let dir = path.parent().unwrap_or(path).to_path_buf();
    let mut top = dir.clone();
    let mut cur = dir.as_path();
    while !cur.exists() && cur != ctx.home {
        top = cur.to_path_buf();
        match cur.parent() {
            Some(p) => cur = p,
            None => break,
        }
    }
    save(path, file)?;
    let user = ctx.env.get("SUDO_USER").cloned();
    if let Some(user) = user
        && ctx.host.os != crate::host::Os::Windows
    {
        ctx.change("chown", &["-R", &user, &top.to_string_lossy()])?;
    }
    Ok(())
}

/// Puts `body` in the managed block `name` of a file, and records how to
/// revert it: a file that `odd` makes goes away on undo, and in a file of the
/// person undo removes only the block. Gives true when the file changed.
pub fn upsert_block(
    ctx: &mut Ctx<'_>,
    oddity: &str,
    path: &Path,
    name: &str,
    body: &str,
    before: &dyn Fn(&str) -> bool,
) -> Result<bool> {
    let text = read_text(path)?.unwrap_or_default();
    let new = crate::block::upsert_before(&text, name, body, "#", before);
    if new == text {
        return Ok(false);
    }
    let step = if path.exists() {
        Undo::RemoveBlock {
            path: path.to_owned(),
            name: name.into(),
            comment: "#".into(),
        }
    } else {
        Undo::RestoreFile {
            path: path.to_owned(),
            before: None,
            after_sha256: sha256_hex(new.as_bytes()),
        }
    };
    record(ctx, oddity, step)?;
    ctx.write_file(path, &new)?;
    Ok(true)
}

/// Reverts the recorded steps of an oddity, newest first. `call` handles a
/// [`Undo::Call`] step. The steps that it skips stay in the file.
pub fn undo(
    ctx: &mut Ctx<'_>,
    oddity: &str,
    call: &mut dyn FnMut(&str, &str, &mut Ctx<'_>) -> Result<()>,
) -> Result<UndoReport> {
    let path = path_of(ctx, oddity);
    let file = load(&path)?;
    let mut report = UndoReport::default();
    let mut kept = Vec::new();
    for step in file.steps.iter().rev() {
        match undo_one(ctx, step, call) {
            Ok(()) => report.undone.push(step.describe()),
            Err(why) => {
                report.skipped.push(format!("{}: {why:#}", step.describe()));
                kept.push(step.clone());
            }
        }
    }
    if !ctx.dry_run {
        kept.reverse();
        save(&path, &File { steps: kept })?;
    }
    Ok(report)
}

fn undo_one(
    ctx: &mut Ctx<'_>,
    step: &Undo,
    call: &mut dyn FnMut(&str, &str, &mut Ctx<'_>) -> Result<()>,
) -> Result<()> {
    match step {
        Undo::RemoveBlock {
            path,
            name,
            comment,
        } => {
            let Some(text) = read_text(path)? else {
                return Ok(());
            };
            if crate::block::contains(&text, name, comment) {
                ctx.write_file(path, &crate::block::remove(&text, name, comment))?;
            }
            Ok(())
        }
        Undo::RestoreFile {
            path,
            before,
            after_sha256,
        } => {
            let now = match std::fs::read(path) {
                // A file that odd made, and that is gone, needs no undo.
                Err(e) if e.kind() == ErrorKind::NotFound && before.is_none() => {
                    return Ok(());
                }
                other => other.context("could not read the file")?,
            };
            // The write failed after the record, or the person put it back.
            if before.as_ref().is_some_and(|b| b.as_bytes() == now) {
                return Ok(());
            }
            if sha256_hex(&now) != *after_sha256 {
                bail!("the file changed after odd wrote it, so odd keeps it");
            }
            match before {
                Some(text) => ctx.write_file(path, text),
                None => ctx.remove_file(path),
            }
        }
        Undo::Run { program, args } => {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let out = ctx.change(program, &args)?;
            if !out.success() {
                bail!("it failed: {}", out.reason());
            }
            Ok(())
        }
        Undo::Call { action, arg } => call(action, arg, ctx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn run(program: &str, arg: &str) -> Undo {
        Undo::Run {
            program: program.into(),
            args: vec![arg.into()],
        }
    }

    fn no_call() -> impl FnMut(&str, &str, &mut Ctx<'_>) -> anyhow::Result<()> {
        |_: &str, _: &str, _: &mut Ctx<'_>| panic!("no call step in this test")
    }

    #[test]
    fn the_same_step_twice_is_recorded_once() {
        let mut t = TestCtx::new(Os::Linux);
        record(&mut t.ctx(), "x", run("a", "1")).unwrap();
        record(&mut t.ctx(), "x", run("a", "1")).unwrap();
        assert_eq!(steps(&t.ctx(), "x").unwrap().len(), 1);
    }

    #[test]
    fn undo_runs_newest_first() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner.answer("a", &[], Output::ok(""));
        record(&mut t.ctx(), "x", run("a", "1")).unwrap();
        record(&mut t.ctx(), "x", run("a", "2")).unwrap();
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert_eq!(t.runner.calls(), vec![vec!["a", "2"], vec!["a", "1"]]);
        assert_eq!(report.undone.len(), 2);
        assert!(!t.state_dir().join("x.json").exists());
    }

    #[test]
    fn undo_skips_a_file_that_changed_again() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.home().join("f");
        t.ctx().write_file(&path, "odd wrote this").unwrap();
        let step = Undo::RestoreFile {
            path: path.clone(),
            before: Some("old".into()),
            after_sha256: sha256_hex(b"odd wrote this"),
        };
        record(&mut t.ctx(), "x", step).unwrap();
        std::fs::write(&path, "the person changed it").unwrap();
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "the person changed it"
        );
        assert_eq!(report.skipped.len(), 1);
        assert_eq!(
            steps(&t.ctx(), "x").unwrap().len(),
            1,
            "the skipped step stays"
        );
    }

    #[test]
    fn undo_puts_back_a_file_that_did_not_exist() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.home().join("f");
        t.ctx().write_file(&path, "new").unwrap();
        let step = Undo::RestoreFile {
            path: path.clone(),
            before: None,
            after_sha256: sha256_hex(b"new"),
        };
        record(&mut t.ctx(), "x", step).unwrap();
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert!(!path.exists());
        assert_eq!(report.undone, [format!("delete {}", path.display())]);
    }

    #[test]
    fn undo_of_a_new_file_that_is_gone_is_done() {
        let mut t = TestCtx::new(Os::Linux);
        let step = Undo::RestoreFile {
            path: t.home().join("gone"),
            before: None,
            after_sha256: sha256_hex(b"new"),
        };
        record(&mut t.ctx(), "x", step).unwrap();
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
        assert!(steps(&t.ctx(), "x").unwrap().is_empty());
    }

    #[test]
    fn undo_skips_an_old_file_that_is_gone() {
        let mut t = TestCtx::new(Os::Linux);
        let step = Undo::RestoreFile {
            path: t.home().join("gone"),
            before: Some("old".into()),
            after_sha256: sha256_hex(b"new"),
        };
        record(&mut t.ctx(), "x", step).unwrap();
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert_eq!(report.skipped.len(), 1);
    }

    #[test]
    fn a_second_change_to_a_file_keeps_the_first_before() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.home().join("f");
        let first = Undo::RestoreFile {
            path: path.clone(),
            before: Some("original".into()),
            after_sha256: sha256_hex(b"one"),
        };
        let second = Undo::RestoreFile {
            path: path.clone(),
            before: Some("one".into()),
            after_sha256: sha256_hex(b"two"),
        };
        record(&mut t.ctx(), "x", first).unwrap();
        record(&mut t.ctx(), "x", second).unwrap();
        t.ctx().write_file(&path, "two").unwrap();
        undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
    }

    #[test]
    fn undo_removes_a_block() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.home().join("profile");
        t.ctx()
            .write_file(&path, &crate::block::upsert("a\n", "path", "x", "#"))
            .unwrap();
        let step = Undo::RemoveBlock {
            path: path.clone(),
            name: "path".into(),
            comment: "#".into(),
        };
        record(&mut t.ctx(), "x", step).unwrap();
        undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a\n");
    }

    #[test]
    fn undo_passes_a_call_step_to_the_oddity() {
        let mut t = TestCtx::new(Os::Linux);
        let step = Undo::Call {
            action: "remove-entry".into(),
            arg: "/x".into(),
        };
        record(&mut t.ctx(), "x", step).unwrap();
        let mut seen = Vec::new();
        let mut call = |a: &str, b: &str, _: &mut Ctx<'_>| {
            seen.push(format!("{a} {b}"));
            Ok(())
        };
        undo(&mut t.ctx(), "x", &mut call).unwrap();
        assert_eq!(seen, vec!["remove-entry /x"]);
    }

    #[test]
    fn under_sudo_the_record_belongs_to_the_person() {
        let mut t = TestCtx::new(Os::Linux);
        t.env.insert("SUDO_USER".into(), "you".into());
        t.runner.answer("chown", &[], Output::ok(""));
        record(&mut t.ctx(), "x", run("a", "1")).unwrap();
        let top = t.home().join(".local");
        let call = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c[0] == "chown")
            .unwrap();
        assert_eq!(call, vec!["chown", "-R", "you", &top.to_string_lossy()]);
    }

    #[test]
    fn without_sudo_no_chown() {
        let mut t = TestCtx::new(Os::Linux);
        record(&mut t.ctx(), "x", run("a", "1")).unwrap();
        assert!(t.runner.calls().is_empty());
    }

    #[test]
    fn dry_run_records_nothing() {
        let mut t = TestCtx::new(Os::Linux);
        t.dry_run = true;
        record(&mut t.ctx(), "x", run("a", "1")).unwrap();
        assert!(!t.state_dir().join("x.json").exists());
    }

    fn put_block(t: &mut TestCtx, path: &Path, body: &str) -> Result<bool> {
        upsert_block(&mut t.ctx(), "x", path, "x", body, &|_: &str| false)
    }

    /// A file of the person, in the temporary home folder.
    fn file(t: &TestCtx, bytes: &[u8]) -> PathBuf {
        std::fs::create_dir_all(t.home()).unwrap();
        let path = t.home().join("f");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_block_does_not_replace_a_file_that_is_not_utf8() {
        let mut t = TestCtx::new(Os::Linux);
        let old = b"# Caf\xe9\n";
        let path = file(&t, old);
        let why = format!("{:#}", put_block(&mut t, &path, "one").unwrap_err());
        assert!(why.contains(&*path.to_string_lossy()), "{why}");
        assert_eq!(std::fs::read(&path).unwrap(), old);
        assert!(steps(&t.ctx(), "x").unwrap().is_empty());
    }

    #[test]
    fn a_step_that_would_delete_a_file_of_the_person_is_an_error() {
        let mut t = TestCtx::new(Os::Linux);
        let path = file(&t, b"# Caf\xe9\n");
        let step = Undo::RestoreFile {
            path,
            before: None,
            after_sha256: sha256_hex(b"new"),
        };
        assert!(record(&mut t.ctx(), "x", step).is_err());
        assert!(steps(&t.ctx(), "x").unwrap().is_empty());
    }

    #[test]
    fn undo_of_a_block_in_a_file_that_is_not_utf8_is_skipped() {
        let mut t = TestCtx::new(Os::Linux);
        let path = file(&t, b"mine\n");
        put_block(&mut t, &path, "one").unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.extend(b"# Caf\xe9\n");
        std::fs::write(&path, &bytes).unwrap();
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert_eq!(report.skipped.len(), 1, "{report:?}");
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(steps(&t.ctx(), "x").unwrap().len(), 1);
    }

    #[test]
    fn undo_of_a_block_in_a_file_that_is_gone_is_done() {
        let mut t = TestCtx::new(Os::Linux);
        let path = file(&t, b"mine\n");
        put_block(&mut t, &path, "one").unwrap();
        std::fs::remove_file(&path).unwrap();
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert!(report.skipped.is_empty(), "{report:?}");
    }

    /// Writes a whole file as an oddity does: the record, then the file.
    fn rewrite(t: &mut TestCtx, path: &Path, text: &str) {
        let step = Undo::RestoreFile {
            path: path.to_owned(),
            before: read_text(path).unwrap(),
            after_sha256: sha256_hex(text.as_bytes()),
        };
        record(&mut t.ctx(), "x", step).unwrap();
        t.ctx().write_file(path, text).unwrap();
    }

    #[test]
    fn undo_goes_back_to_the_text_that_the_person_wrote_between_two_changes() {
        for old in [None, Some("old\n")] {
            let mut t = TestCtx::new(Os::Linux);
            let path = file(&t, b"");
            std::fs::remove_file(&path).unwrap();
            if let Some(old) = old {
                std::fs::write(&path, old).unwrap();
            }
            rewrite(&mut t, &path, "one\n");
            std::fs::write(&path, "one\nmine\n").unwrap();
            rewrite(&mut t, &path, "two\n");
            rewrite(&mut t, &path, "three\n");
            let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\nmine\n");
            assert_eq!(
                report.skipped.len(),
                1,
                "the first change stays: {report:?}"
            );
        }
    }

    #[test]
    fn a_change_there_and_back_and_there_again_goes_back_to_the_first_text() {
        let mut t = TestCtx::new(Os::Linux);
        let path = file(&t, b"old\n");
        for text in ["one\n", "old\n", "one\n"] {
            rewrite(&mut t, &path, text);
        }
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert!(report.skipped.is_empty(), "{report:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old\n");
    }

    #[test]
    fn undo_of_a_change_that_never_reached_the_file_is_done() {
        let mut t = TestCtx::new(Os::Linux);
        let path = file(&t, b"old");
        let step = Undo::RestoreFile {
            path: path.clone(),
            before: Some("old".into()),
            after_sha256: sha256_hex(b"new"),
        };
        record(&mut t.ctx(), "x", step).unwrap();
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert!(report.skipped.is_empty(), "{report:?}");
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
    }
}
