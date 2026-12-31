//! The record of the changes that an oddity made, so `--undo` can revert them.
//!
//! Each oddity has one file in the state directory. It can hold the old text
//! of a file and the old value of a setting, so only the person can read it.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ctx::Ctx;
use crate::host::lacks_rights;

/// One step that reverts one change.
#[derive(Serialize, Deserialize, PartialEq, Eq, Debug, Clone)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Undo {
    /// Removes the managed block `name` from a file. The markers say what
    /// belongs to `odd`, so it works also after the person changed the file.
    RemoveBlock {
        path: PathBuf,
        name: String,
        comment: String,
        /// True when `odd` made the file. Then undo deletes the file when
        /// nothing else is in it.
        #[serde(default)]
        made: bool,
    },
    /// Puts back the text of a file, or deletes it when `before` is none.
    /// It skips a file that changed again after `odd` wrote it.
    RestoreFile {
        path: PathBuf,
        before: Option<String>,
        after_sha256: String,
    },
    /// Runs a host command that puts back a value. `query` is the command that
    /// reads the value, and the checksums are of its answers. Undo skips a value
    /// that changed again after `odd` set it. [`change_value`] records it.
    SetValue {
        program: String,
        args: Vec<String>,
        query: Vec<String>,
        before_sha256: String,
        /// None when `odd` stopped before the end of the change.
        after_sha256: Option<String>,
    },
    /// Runs a host command.
    Run { program: String, args: Vec<String> },
    /// Calls `Oddity::undo_call` of the oddity that recorded it.
    Call { action: String, arg: String },
}

impl Undo {
    /// The step that runs a command.
    pub fn run(program: &str, args: &[&str]) -> Undo {
        Undo::Run {
            program: program.to_owned(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
        }
    }

    fn describe(&self) -> String {
        match self {
            Undo::RemoveBlock { path, name, .. } => {
                format!("remove the block {name} from {}", path.display())
            }
            Undo::RestoreFile {
                path, before: None, ..
            } => format!("delete {}", path.display()),
            Undo::RestoreFile { path, .. } => format!("put back {}", path.display()),
            Undo::Run { program, args } | Undo::SetValue { program, args, .. } => {
                format!("run {program} {}", args.join(" "))
            }
            Undo::Call { action, arg } => format!("{action} {arg}"),
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct File {
    steps: Vec<Undo>,
    /// True when a run with the rights of an administrator made a change.
    /// Version 2026.12.1 and older do not write it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    admin: bool,
    /// The checksum of a file before the last change that joined a step. When
    /// that change did not reach the file, undo still knows the text of `odd`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    earlier: BTreeMap<PathBuf, String>,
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

/// Waits until no other `odd` of this person makes changes, and keeps the next
/// one waiting until the result goes away. Two runs at the same time would
/// read the same old text, and the second write would lose the first change.
/// A host that has no locks gives none, and the run goes on.
pub fn lock(ctx: &mut Ctx<'_>) -> Option<std::fs::File> {
    // The home directory needs no new file, and is the same under sudo.
    #[cfg(unix)]
    let file = std::fs::File::open(&ctx.home).ok()?;
    // Windows locks a file only.
    #[cfg(not(unix))]
    let file = {
        std::fs::create_dir_all(&ctx.state_dir).ok()?;
        let path = ctx.state_dir.join("odd.lock");
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true).open(path).ok()?
    };
    if let Err(std::fs::TryLockError::WouldBlock) = file.try_lock() {
        ctx.say("Another odd makes changes now. This one waits for it.");
        file.lock().ok()?;
    }
    Some(file)
}

fn path_of(ctx: &Ctx<'_>, oddity: &str) -> PathBuf {
    ctx.state_dir.join(format!("{oddity}.json"))
}

/// The recorded steps of an oddity, oldest first.
pub fn steps(ctx: &Ctx<'_>, oddity: &str) -> Result<Vec<Undo>> {
    Ok(load(&path_of(ctx, oddity), oddity)?.steps)
}

/// True when the undo of an oddity needs an administrator: a run for the
/// system made a change, or this process cannot change a file of the record.
pub fn undo_needs_admin(ctx: &Ctx<'_>, oddity: &str) -> Result<bool> {
    let file = load(&path_of(ctx, oddity), oddity)?;
    Ok(file.admin
        || file.steps.iter().any(|step| match step {
            Undo::RemoveBlock { path, .. } => lacks_rights(path, false),
            Undo::RestoreFile { path, before, .. } => lacks_rights(path, before.is_none()),
            Undo::SetValue { .. } | Undo::Run { .. } | Undo::Call { .. } => false,
        }))
}

fn load(path: &Path, oddity: &str) -> Result<File> {
    let Some(text) = read_text(path)? else {
        return Ok(File::default());
    };
    let mut file: File = serde_json::from_str(&text)
        .with_context(|| format!("the state file {} is damaged", path.display()))?;
    file.steps = upgrade(file.steps, oddity);
    Ok(file)
}

/// Changes the steps of version 2026.12.1 and older to the present form. For a
/// block in a file that `odd` made, those versions recorded "delete the file",
/// and undo then refused each file with one more line in it.
fn upgrade(old: Vec<Undo>, oddity: &str) -> Vec<Undo> {
    // Each block has the name of its oddity, but for the one of odd ssh.
    let block = if oddity == "ssh" { "github" } else { oddity };
    let is_block = |p: &Path| {
        old.iter()
            .any(|s| matches!(s, Undo::RemoveBlock { path, .. } if path == p))
            || matches!(read_text(p), Ok(Some(text)) if crate::block::contains(&text, block, "#"))
    };
    let mut new: Vec<Undo> = Vec::new();
    for step in &old {
        match step {
            Undo::RestoreFile {
                path, before: None, ..
            } if is_block(path) => new.push(Undo::RemoveBlock {
                path: path.clone(),
                name: block.into(),
                comment: "#".into(),
                made: true,
            }),
            Undo::RemoveBlock { path, name, .. } if has_block(&new, path, name) => {}
            Undo::Run { program, args } if program == "fish" => new.push(
                // The command of those versions fails after it did its work.
                match args.get(1).and_then(|a| old_fish_dir(a)) {
                    Some(arg) => Undo::Call {
                        action: "remove-entry".into(),
                        arg,
                    },
                    None => step.clone(),
                },
            ),
            _ => new.push(step.clone()),
        }
    }
    // Those versions put back the config of the SSH server, and the server did
    // not read it. The step comes before the config, so undo runs it after.
    if oddity == "ssh"
        && !new.contains(&reload_ssh())
        && let Some(at) = new.iter().position(|s| {
            matches!(s, Undo::RestoreFile { path, .. } if path.to_string_lossy().contains("sshd_config"))
        })
    {
        new.insert(at, reload_ssh());
    }
    new
}

/// The action of [`reload_ssh`].
pub(crate) const RELOAD: &str = "reload";

/// The step that makes the SSH server read its config again.
pub(crate) fn reload_ssh() -> Undo {
    Undo::Call {
        action: RELOAD.into(),
        arg: "the config of the SSH server".into(),
    }
}

/// The directory in the undo command of `odd path` for fish, in version
/// 2026.12.1 and older.
fn old_fish_dir(script: &str) -> Option<String> {
    let quoted = script
        .strip_prefix("set -U fish_user_paths (string match -v -- '")?
        .strip_suffix("' $fish_user_paths)")?;
    let mut dir = String::new();
    let mut chars = quoted.chars();
    while let Some(c) = chars.next() {
        dir.extend(if c == '\\' { chars.next() } else { Some(c) });
    }
    Some(dir)
}

/// True when the steps remove the block `name` from the file already.
fn has_block(steps: &[Undo], file: &Path, block: &str) -> bool {
    steps
        .iter()
        .any(|s| matches!(s, Undo::RemoveBlock { path, name, .. } if path == file && name == block))
}

/// Writes the record beside the old one, and then gives it the name. So a run
/// that stops halfway leaves the old record, and never a cut one.
/// Under sudo, the record belongs to the person who ran sudo. Else a later run
/// without sudo could not write it.
fn save(ctx: &mut Ctx<'_>, path: &Path, file: &File) -> Result<()> {
    if file.steps.is_empty() {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    }
    if let Some(dir) = path.parent() {
        ctx.make_private_dir(dir)?;
        // A run of an older odd under sudo can have made it for root.
        ctx.give_to_person(dir);
    }
    let new = path.with_extension("json.new");
    let text = serde_json::to_string_pretty(file)?;
    // A file that a stopped run left can have another mode.
    let _ = std::fs::remove_file(&new);
    let done = crate::ctx::open_new(&new, true)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .and_then(|()| std::fs::rename(&new, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    done.with_context(|| format!("could not write {}", path.display()))?;
    ctx.give_to_person(path);
    Ok(())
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
    let mut file = load(&path, oddity)?;
    let admin = file.admin || ctx.system_change;
    if file.steps.contains(&step) && admin == file.admin {
        return Ok(());
    }
    file.admin = admin;
    if file.steps.contains(&step) {
        return save(ctx, &path, &file);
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
        && let now = text.as_ref().map(|t| sha256_hex(t.as_bytes()))
        && (text == before
            || now.as_ref() == Some(after_sha256)
            || (now.is_some() && now.as_ref() == file.earlier.get(p)))
    {
        *after_sha256 = new_sum.clone();
        match now {
            Some(now) => file.earlier.insert(p.clone(), now),
            None => file.earlier.remove(p),
        };
        return save(ctx, &path, &file);
    }
    if let Undo::RestoreFile { path: p, .. } = &step {
        file.earlier.remove(p);
    }
    file.steps.push(step);
    save(ctx, &path, &file)
}

/// Takes the steps out of the record that `gone` names: the change of such a
/// step is reverted already, or it failed. In dry-run it changes nothing.
pub fn forget(ctx: &mut Ctx<'_>, oddity: &str, gone: &dyn Fn(&Undo) -> bool) -> Result<()> {
    let path = path_of(ctx, oddity);
    let mut file = load(&path, oddity)?;
    let before = file.steps.len();
    file.steps.retain(|s| !gone(s));
    if ctx.dry_run || file.steps.len() == before {
        return Ok(());
    }
    save(ctx, &path, &file)
}

/// The checksum of the answer of a command that reads a value. An error is an
/// answer too: a value that does not exist gives one.
fn answer(ctx: &Ctx<'_>, query: &[String]) -> Result<String> {
    let args: Vec<&str> = query.iter().skip(1).map(String::as_str).collect();
    let program = query.first().map(String::as_str).unwrap_or_default();
    let out = ctx.query(program, &args)?;
    Ok(sha256_hex(
        format!("{} {}", out.status, out.stdout.trim()).as_bytes(),
    ))
}

/// Changes a value of the host that a command reads and a command sets, and
/// records how to put it back. `query` is the command that reads the value,
/// `undo` is the program and its arguments that set the old value, and
/// `change` makes the change. Undo then keeps a value that the person set
/// later. Prefer it to an [`Undo::Run`] step. The query must show the new value
/// at once: for a value that changes at the next restart, record a `Run`.
pub fn change_value(
    ctx: &mut Ctx<'_>,
    oddity: &str,
    query: &[&str],
    undo: (&str, Vec<String>),
    change: &mut dyn FnMut(&mut Ctx<'_>) -> Result<()>,
) -> Result<()> {
    if ctx.dry_run {
        return change(ctx);
    }
    let query: Vec<String> = query.iter().map(|q| (*q).to_owned()).collect();
    let before = answer(ctx, &query)?;
    let path = path_of(ctx, oddity);
    let mut file = load(&path, oddity)?;
    match newest(&mut file, &query) {
        // A second change joins the first one. A value of the person between
        // the two has a step of its own.
        Some(after) if after.as_ref() == Some(&before) => {
            *after = None;
            file.admin |= ctx.system_change;
            save(ctx, &path, &file)?;
        }
        _ => {
            let step = Undo::SetValue {
                program: undo.0.to_owned(),
                args: undo.1,
                query: query.clone(),
                before_sha256: before,
                after_sha256: None,
            };
            record(ctx, oddity, step)?;
        }
    }
    change(ctx)?;
    let now = answer(ctx, &query)?;
    let mut file = load(&path, oddity)?;
    if let Some(after) = newest(&mut file, &query) {
        *after = Some(now);
    }
    save(ctx, &path, &file)
}

/// The checksum after the change, in the newest step for a value.
fn newest<'a>(file: &'a mut File, value: &[String]) -> Option<&'a mut Option<String>> {
    file.steps.iter_mut().rev().find_map(|s| match s {
        Undo::SetValue {
            query,
            after_sha256,
            ..
        } if query == value => Some(after_sha256),
        _ => None,
    })
}

/// Writes a whole file, and records how to put back the text before it.
pub fn write_text(ctx: &mut Ctx<'_>, oddity: &str, path: &Path, text: &str) -> Result<()> {
    let step = Undo::RestoreFile {
        path: path.to_owned(),
        before: read_text(path)?,
        after_sha256: sha256_hex(text.as_bytes()),
    };
    record(ctx, oddity, step)?;
    ctx.write_file(path, text)
}

/// Puts `body` in the managed block `name` of a file, and records how to
/// revert it: undo removes only the block, and deletes a file that `odd` made
/// when nothing else is in it. Gives true when the file changed.
pub fn upsert_block(
    ctx: &mut Ctx<'_>,
    oddity: &str,
    path: &Path,
    name: &str,
    body: &str,
    before: &dyn Fn(&str) -> bool,
) -> Result<bool> {
    let old = read_text(path)?;
    let text = old.as_deref().unwrap_or_default();
    let new = crate::block::upsert_before(text, name, body, "#", before);
    if new == text {
        return Ok(false);
    }
    if !has_block(&steps(ctx, oddity)?, path, name) {
        let step = Undo::RemoveBlock {
            path: path.to_owned(),
            name: name.into(),
            comment: "#".into(),
            // A link to a file that is not there is of the person.
            made: old.is_none() && !path.is_symlink(),
        };
        record(ctx, oddity, step)?;
    }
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
    undo_with(ctx, oddity, call, &|_: &Undo, _: &[Undo]| None)
}

/// As [`undo`]. `keep` gets a step and the newer steps that undo skipped. It
/// gives the reason to skip this step too, or none.
pub fn undo_with(
    ctx: &mut Ctx<'_>,
    oddity: &str,
    call: &mut dyn FnMut(&str, &str, &mut Ctx<'_>) -> Result<()>,
    keep: &dyn Fn(&Undo, &[Undo]) -> Option<String>,
) -> Result<UndoReport> {
    let path = path_of(ctx, oddity);
    let mut file = load(&path, oddity)?;
    let mut earlier = BTreeMap::new();
    let mut report = UndoReport::default();
    let mut kept = Vec::new();
    for step in file.steps.iter().rev() {
        let done = match keep(step, &kept) {
            Some(why) => Err(anyhow::anyhow!(why)),
            None => undo_one(ctx, &reached(step, &file.earlier), call),
        };
        // The checksum is for the newest step of a file only.
        let sum = match step {
            Undo::RestoreFile { path, .. } => file.earlier.remove_entry(path),
            _ => None,
        };
        match done {
            Ok(()) => report.undone.push(step.describe()),
            Err(why) => {
                report.skipped.push(format!("{}: {why:#}", step.describe()));
                kept.push(step.clone());
                earlier.extend(sum);
            }
        }
    }
    if !ctx.dry_run {
        kept.reverse();
        let left = File {
            steps: kept,
            admin: file.admin,
            earlier,
        };
        save(ctx, &path, &left)?;
    }
    Ok(report)
}

/// The step with the checksum of the text that the file has now, when the last
/// change of `odd` did not reach the file.
fn reached(step: &Undo, earlier: &BTreeMap<PathBuf, String>) -> Undo {
    let mut step = step.clone();
    if let Undo::RestoreFile {
        path, after_sha256, ..
    } = &mut step
        && let Some(sum) = earlier.get(path)
        && std::fs::read(path).is_ok_and(|now| sha256_hex(&now) == *sum)
    {
        *after_sha256 = sum.clone();
    }
    step
}

/// Reverts only the steps that `pick` chooses, newest first, and takes them out
/// of the record. It stops at a step that it cannot revert, and that step
/// stays. Gives the number of steps.
pub fn undo_some(
    ctx: &mut Ctx<'_>,
    oddity: &str,
    call: &mut dyn FnMut(&str, &str, &mut Ctx<'_>) -> Result<()>,
    pick: &dyn Fn(&Undo) -> bool,
) -> Result<usize> {
    let path = path_of(ctx, oddity);
    let mut file = load(&path, oddity)?;
    let mut count = 0;
    for at in (0..file.steps.len()).rev() {
        if !pick(&file.steps[at]) {
            continue;
        }
        let step = reached(&file.steps[at], &file.earlier);
        undo_one(ctx, &step, call)?;
        count += 1;
        if !ctx.dry_run {
            file.steps.remove(at);
            save(ctx, &path, &file)?;
        }
    }
    Ok(count)
}

fn undo_run(ctx: &mut Ctx<'_>, program: &str, args: &[String]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = ctx.change(program, &args)?;
    if !out.success()
        && !crate::winreg::is_gone(ctx, program, &args)
        && !login_file_is_gone(ctx, program, &args)
    {
        bail!("it failed: {}", out.reason());
    }
    Ok(())
}

/// True when the command stops a unit or a launch agent of the person whose
/// file is gone. It cannot start at the next login, so nothing is left to undo.
fn login_file_is_gone(ctx: &Ctx<'_>, program: &str, args: &[&str]) -> bool {
    let file = match (program, args) {
        ("systemctl", ["--user", "disable", "--now", unit]) => {
            ctx.home.join(".config/systemd/user").join(unit)
        }
        ("launchctl", ["unload", "-w", file]) if Path::new(file).starts_with(&ctx.home) => {
            PathBuf::from(file)
        }
        _ => return false,
    };
    matches!(file.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound)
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
            made,
        } => {
            let Some(text) = read_text(path)? else {
                return Ok(());
            };
            let mut left = text.clone();
            while crate::block::contains(&left, name, comment) {
                left = crate::block::remove(&left, name, comment);
            }
            if *made && left.trim().is_empty() {
                return ctx.remove_file(path);
            }
            if left != text {
                ctx.write_file(path, &left)?;
            }
            if let Some(marker) = crate::block::lone_marker(&left, name, comment) {
                bail!("the line `{marker}` has no partner. Delete it and the lines of odd by hand");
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
        Undo::SetValue {
            program,
            args,
            query,
            before_sha256: before,
            after_sha256: after,
        } => {
            let now = answer(ctx, query)?;
            if now == *before && after.as_ref() != Some(before) {
                return Ok(());
            }
            if now != *before && after.as_ref().is_some_and(|after| now != *after) {
                bail!("the value changed after odd set it, so odd keeps it");
            }
            undo_run(ctx, program, args)
        }
        Undo::Run { program, args } => undo_run(ctx, program, args),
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
    fn forget_takes_out_only_the_named_steps() {
        let mut t = TestCtx::new(Os::Linux);
        record(&mut t.ctx(), "x", run("a", "1")).unwrap();
        record(&mut t.ctx(), "x", run("a", "2")).unwrap();
        t.dry_run = true;
        forget(&mut t.ctx(), "x", &|_| true).unwrap();
        t.dry_run = false;
        forget(&mut t.ctx(), "x", &|s| *s == run("a", "1")).unwrap();
        assert_eq!(steps(&t.ctx(), "x").unwrap(), [run("a", "2")]);
        forget(&mut t.ctx(), "x", &|_| true).unwrap();
        assert!(!t.state_dir().join("x.json").exists());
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
    fn undo_some_reverts_only_the_steps_that_it_gets() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner.answer("a", &[], Output::ok(""));
        t.runner.answer("a", &["bad"], Output::fail(1, "no"));
        for arg in ["1", "2", "bad", "3"] {
            record(&mut t.ctx(), "x", run("a", arg)).unwrap();
        }
        let some = |t: &mut TestCtx, pick: &[&str]| {
            let pick = |s: &Undo| matches!(s, Undo::Run { args, .. } if pick.contains(&&*args[0]));
            undo_some(&mut t.ctx(), "x", &mut no_call(), &pick).map_err(drop)
        };
        t.dry_run = true;
        assert_eq!(some(&mut t, &["1"]), Ok(1));
        assert_eq!(steps(&t.ctx(), "x").unwrap().len(), 4);
        t.dry_run = false;
        assert_eq!(some(&mut t, &["1", "3"]), Ok(2));
        assert_eq!(t.runner.calls(), [["a", "3"], ["a", "1"]]);
        assert!(some(&mut t, &["2", "bad"]).is_err());
        let left = [run("a", "2"), run("a", "bad")];
        assert_eq!(steps(&t.ctx(), "x").unwrap(), left);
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
            made: false,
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
    fn under_sudo_a_folder_that_root_made_goes_to_the_person() {
        let mut t = TestCtx::new(Os::Linux);
        std::fs::create_dir_all(t.state_dir()).unwrap();
        t.env.insert("SUDO_USER".into(), "you".into());
        t.runner.answer("chown", &[], Output::ok(""));
        record(&mut t.ctx(), "x", run("a", "1")).unwrap();
        let dir = t.state_dir().to_string_lossy().into_owned();
        let want = ["chown", "-R", "you", &dir].map(String::from).to_vec();
        assert!(t.runner.calls().contains(&want), "{:?}", t.runner.calls());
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
    fn a_step_for_a_new_file_refuses_a_file_that_is_there() {
        let mut t = TestCtx::new(Os::Linux);
        let path = file(&t, b"mine\n");
        let step = Undo::RestoreFile {
            path,
            before: None,
            after_sha256: sha256_hex(b"new"),
        };
        assert!(record(&mut t.ctx(), "x", step).is_err());
        assert!(steps(&t.ctx(), "x").unwrap().is_empty());
    }

    #[test]
    fn the_steps_that_undo_skips_keep_their_order() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner.answer("a", &[], Output::fail(1, "no"));
        let all = [run("a", "1"), run("a", "2")];
        for step in &all {
            record(&mut t.ctx(), "x", step.clone()).unwrap();
        }
        undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert_eq!(steps(&t.ctx(), "x").unwrap(), all);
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

    /// Records a second change that never reaches the file.
    fn stopped(t: &mut TestCtx, path: &Path, text: &str) {
        let step = Undo::RestoreFile {
            path: path.to_owned(),
            before: read_text(path).unwrap(),
            after_sha256: sha256_hex(text.as_bytes()),
        };
        record(&mut t.ctx(), "x", step).unwrap();
    }

    #[test]
    fn undo_goes_back_to_the_first_text_when_a_later_write_failed() {
        for again in [false, true] {
            for old in [None, Some("old\n")] {
                let mut t = TestCtx::new(Os::Linux);
                let path = no_file(&t);
                if let Some(old) = old {
                    std::fs::write(&path, old).unwrap();
                }
                rewrite(&mut t, &path, "one\n");
                stopped(&mut t, &path, "two\n");
                stopped(&mut t, &path, "three\n");
                if again {
                    rewrite(&mut t, &path, "four\n");
                }
                let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
                assert!(report.skipped.is_empty(), "{again} {report:?}");
                assert_eq!(read_text(&path).unwrap().as_deref(), old);
                assert!(!t.state_dir().join("x.json").exists());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn undo_keeps_a_link_to_a_file_that_odd_made() {
        let mut t = TestCtx::new(Os::Linux);
        let path = no_file(&t);
        let target = t.home().join("target");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        put_block(&mut t, &path, "one").unwrap();
        undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert_eq!(std::fs::read_link(&path).ok(), Some(target.clone()));
        assert_eq!(std::fs::read(&target).unwrap(), b"");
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

    fn no_file(t: &TestCtx) -> PathBuf {
        let path = file(t, b"");
        std::fs::remove_file(&path).unwrap();
        path
    }

    #[test]
    fn undo_deletes_a_file_that_odd_made_for_its_blocks() {
        let mut t = TestCtx::new(Os::Linux);
        let path = no_file(&t);
        put_block(&mut t, &path, "one").unwrap();
        put_block(&mut t, &path, "two").unwrap();
        assert_eq!(steps(&t.ctx(), "x").unwrap().len(), 1);
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert!(report.skipped.is_empty() && !path.exists(), "{report:?}");
    }

    #[test]
    fn undo_takes_only_the_block_out_of_a_new_file_that_changed() {
        let mut t = TestCtx::new(Os::Linux);
        let path = no_file(&t);
        put_block(&mut t, &path, "one").unwrap();
        let text = std::fs::read_to_string(&path).unwrap() + "alias a=b\n";
        std::fs::write(&path, text).unwrap();
        put_block(&mut t, &path, "two").unwrap();
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert!(report.skipped.is_empty(), "{report:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "alias a=b\n");
    }

    #[test]
    fn undo_keeps_an_empty_file_that_the_person_made() {
        let mut t = TestCtx::new(Os::Linux);
        let path = file(&t, b"");
        put_block(&mut t, &path, "one").unwrap();
        undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"");
    }

    /// The record that version 2026.12.1 wrote after one `add` to a file that
    /// was not there, and after a second one.
    fn old_record(t: &TestCtx, oddity: &str, path: &Path, text: &str, adds: usize) {
        let p = serde_json::to_string(path).unwrap();
        let sum = sha256_hex(text.as_bytes());
        let mut steps = vec![format!(
            r#"{{"kind":"restore-file","path":{p},"before":null,"after_sha256":"{sum}"}}"#
        )];
        if adds > 1 {
            steps.push(format!(
                r##"{{"kind":"remove-block","path":{p},"name":"{oddity}","comment":"#"}}"##
            ));
        }
        std::fs::create_dir_all(t.state_dir()).unwrap();
        std::fs::write(
            t.state_dir().join(format!("{oddity}.json")),
            format!(r#"{{"steps":[{}]}}"#, steps.join(",")),
        )
        .unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn an_old_record_of_a_block_in_a_new_file_works() {
        for adds in [1, 2] {
            for mine in ["", "mine\n"] {
                let mut t = TestCtx::new(Os::Linux);
                let path = no_file(&t);
                let first = crate::block::upsert("", "path", "one", "#");
                old_record(&t, "path", &path, &first, adds);
                let mut text = first + mine;
                if adds > 1 {
                    text = crate::block::upsert(&text, "path", "two", "#");
                }
                std::fs::write(&path, text).unwrap();
                let report = undo(&mut t.ctx(), "path", &mut no_call()).unwrap();
                assert!(report.skipped.is_empty(), "{adds} {mine:?} {report:?}");
                let left = std::fs::read_to_string(&path).unwrap_or_default();
                assert_eq!(left, mine, "{adds}");
                assert_eq!(path.exists(), !mine.is_empty());
            }
        }
    }

    #[test]
    fn a_new_change_after_an_old_record_works() {
        let mut t = TestCtx::new(Os::Linux);
        let path = no_file(&t);
        old_record(
            &t,
            "x",
            &path,
            &crate::block::upsert("", "x", "one", "#"),
            1,
        );
        put_block(&mut t, &path, "two").unwrap();
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert!(report.skipped.is_empty() && !path.exists(), "{report:?}");
    }

    #[test]
    fn an_old_record_of_a_whole_new_file_keeps_a_changed_file() {
        let mut t = TestCtx::new(Os::Linux);
        let path = no_file(&t);
        old_record(&t, "x", &path, "key one\n", 1);
        std::fs::write(&path, "key one\nmine\n").unwrap();
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert_eq!(report.skipped.len(), 1, "{report:?}");
        assert_eq!(std::fs::read(&path).unwrap(), b"key one\nmine\n");
    }

    #[test]
    fn undo_says_when_a_block_with_no_end_marker_is_left() {
        let mut t = TestCtx::new(Os::Linux);
        let path = file(&t, b"a\n");
        put_block(&mut t, &path, "one").unwrap();
        let cut = std::fs::read_to_string(&path)
            .unwrap()
            .replace("# <<< odd x <<<\n", "mine\n");
        std::fs::write(&path, &cut).unwrap();
        put_block(&mut t, &path, "two").unwrap();
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), cut);
        assert_eq!(report.skipped.len(), 1, "{report:?}");
        assert!(report.skipped[0].contains(">>> odd x"), "{report:?}");
    }

    #[test]
    fn undo_removes_each_copy_of_the_block() {
        let mut t = TestCtx::new(Os::Linux);
        let path = file(&t, b"a\n");
        put_block(&mut t, &path, "one").unwrap();
        let twice =
            std::fs::read_to_string(&path).unwrap() + &crate::block::upsert("", "x", "two", "#");
        std::fs::write(&path, twice).unwrap();
        undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        let left = std::fs::read_to_string(&path).unwrap();
        assert!(left.starts_with('a') && !left.contains("odd"), "{left:?}");
    }

    #[cfg(unix)]
    #[test]
    fn the_record_is_never_half_written() {
        // The new record goes into a second file, which then takes the name.
        // So a reader with the old file open still has all of the old text.
        use std::io::Read;
        let mut t = TestCtx::new(Os::Linux);
        record(&mut t.ctx(), "x", run("a", "1")).unwrap();
        let path = t.state_dir().join("x.json");
        let old = std::fs::read_to_string(&path).unwrap();
        let mut open = std::fs::File::open(&path).unwrap();
        record(&mut t.ctx(), "x", run("a", "2")).unwrap();
        let mut text = String::new();
        open.read_to_string(&mut text).unwrap();
        assert_eq!(text, old);
        let names = std::fs::read_dir(t.state_dir()).unwrap().count();
        assert_eq!(names, 1, "no second file stays");
    }

    #[test]
    fn under_sudo_the_kept_steps_belong_to_the_person() {
        let mut t = TestCtx::new(Os::Linux);
        t.env.insert("SUDO_USER".into(), "you".into());
        t.runner.answer("chown", &[], Output::ok(""));
        t.runner.answer("a", &[], Output::fail(1, "no"));
        record(&mut t.ctx(), "x", run("a", "1")).unwrap();
        undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        let path = t.state_dir().join("x.json").to_string_lossy().into_owned();
        assert_eq!(
            t.runner.calls().pop().unwrap(),
            ["chown", "-R", "you", &path]
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_the_person_can_read_the_record() {
        use std::os::unix::fs::PermissionsExt;
        let mut t = TestCtx::new(Os::Linux);
        let dir = t.state_dir();
        let path = dir.join("x.json");
        // The folder and the file of an older version were open to all.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, r#"{"steps":[]}"#).unwrap();
        record(&mut t.ctx(), "x", run("a", "1")).unwrap();
        let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&path)), (0o700, 0o600));
    }

    /// A setting of the host, read with `get` and changed with `set <value>`.
    fn host_says(t: &TestCtx, value: &str) {
        t.runner.answer("get", &[], Output::ok(value));
    }

    /// Sets the value as an oddity does. The setting was `old`.
    fn set_value(t: &mut TestCtx, old: &str, new: &str) {
        host_says(t, old);
        t.runner.answer("set", &[], Output::ok(""));
        t.runner.answer_once("get", &[], Output::ok(old));
        t.runner.answer("get", &[], Output::ok(new));
        let undo = ("set", vec![old.to_owned()]);
        change_value(&mut t.ctx(), "x", &["get"], undo, &mut |ctx| {
            ctx.change("set", &[new]).map(|_| ())
        })
        .unwrap();
    }

    /// Runs undo. Gives the last `set`, and the number of skipped steps.
    fn undo_value(t: &mut TestCtx) -> (Vec<String>, usize) {
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        let mut calls = t.runner.calls();
        calls.retain(|c| c[0] == "set");
        (calls.pop().unwrap(), report.skipped.len())
    }

    #[test]
    fn undo_puts_back_a_value_of_odd() {
        let mut t = TestCtx::new(Os::Linux);
        set_value(&mut t, "a", "b");
        assert_eq!(undo_value(&mut t), (vec!["set".into(), "a".into()], 0));
        assert!(steps(&t.ctx(), "x").unwrap().is_empty());
    }

    #[test]
    fn undo_keeps_a_value_that_the_person_set_later() {
        let mut t = TestCtx::new(Os::Linux);
        set_value(&mut t, "a", "b");
        host_says(&t, "mine");
        assert_eq!(undo_value(&mut t), (vec!["set".into(), "b".into()], 1));
    }

    #[test]
    fn undo_of_a_value_that_is_back_already_is_done() {
        let mut t = TestCtx::new(Os::Linux);
        set_value(&mut t, "a", "b");
        host_says(&t, "a");
        assert_eq!(undo_value(&mut t), (vec!["set".into(), "b".into()], 0));
    }

    #[test]
    fn two_changes_of_a_value_go_back_to_the_first() {
        let mut t = TestCtx::new(Os::Linux);
        set_value(&mut t, "a", "b");
        set_value(&mut t, "b", "c");
        assert_eq!(steps(&t.ctx(), "x").unwrap().len(), 1);
        assert_eq!(undo_value(&mut t), (vec!["set".into(), "a".into()], 0));
    }

    #[test]
    fn a_value_of_the_person_between_two_changes_comes_back() {
        let mut t = TestCtx::new(Os::Linux);
        set_value(&mut t, "a", "b");
        set_value(&mut t, "mine", "c");
        let (last, skipped) = undo_value(&mut t);
        // The fake still says "c", so undo cannot see its own first step.
        assert_eq!((last, skipped), (vec!["set".into(), "mine".into()], 1));
    }

    #[test]
    fn a_change_of_a_value_that_fails_needs_no_undo() {
        let mut t = TestCtx::new(Os::Linux);
        host_says(&t, "a");
        let undo_step = ("set", vec!["a".to_owned()]);
        let mut fail = |_: &mut Ctx<'_>| bail!("no");
        change_value(&mut t.ctx(), "x", &["get"], undo_step, &mut fail).unwrap_err();
        let report = undo(&mut t.ctx(), "x", &mut no_call()).unwrap();
        assert!(report.skipped.is_empty());
        assert!(t.runner.calls().iter().all(|c| c[0] == "get"));
    }

    #[test]
    fn a_dry_run_of_a_value_records_nothing() {
        let mut t = TestCtx::new(Os::Linux);
        t.dry_run = true;
        let undo_step = ("set", vec!["a".to_owned()]);
        change_value(&mut t.ctx(), "x", &["get"], undo_step, &mut |ctx| {
            ctx.change("set", &["b"]).map(|_| ())
        })
        .unwrap();
        assert!(t.output().contains("would run: set b"), "{}", t.output());
        assert!(steps(&t.ctx(), "x").unwrap().is_empty());
    }

    #[test]
    fn a_second_change_that_fails_still_goes_back_to_the_first_value() {
        let mut t = TestCtx::new(Os::Linux);
        set_value(&mut t, "a", "b");
        let undo_step = ("set", vec!["b".to_owned()]);
        let mut fail = |_: &mut Ctx<'_>| bail!("no");
        change_value(&mut t.ctx(), "x", &["get"], undo_step, &mut fail).unwrap_err();
        // The command failed, but it changed the value before it did.
        host_says(&t, "half");
        assert_eq!(undo_value(&mut t), (vec!["set".into(), "a".into()], 0));
    }
}
