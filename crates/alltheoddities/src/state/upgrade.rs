//! The record of version 2026.12.1 and older, in the present form.

use std::path::Path;

use super::{Undo, has_block, read_text, reload_ssh};

/// Changes the steps of version 2026.12.1 and older to the present form. For a
/// block in a file that `odd` made, those versions recorded "delete the file",
/// and undo then refused each file with one more line in it.
pub(super) fn upgrade(old: Vec<Undo>, oddity: &str) -> Vec<Undo> {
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
