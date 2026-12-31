//! The login profiles of a shell on macOS and Linux.

use std::path::PathBuf;

use anyhow::Result;

use crate::ctx::Ctx;
use crate::state::{self, Undo};

/// The files that a login shell reads. zsh reads `.zprofile` in `ZDOTDIR`, or
/// in the home directory. bash reads only the first of `~/.bash_profile`,
/// `~/.bash_login` and `~/.profile` that exists.
pub fn profiles(ctx: &Ctx<'_>, shell: &str) -> Vec<PathBuf> {
    let mut files = vec![ctx.home.join(".profile")];
    if shell.ends_with("zsh") {
        let dir = ctx.var("ZDOTDIR").filter(|d| d.starts_with('/'));
        let dir = dir.map_or_else(|| ctx.home.clone(), PathBuf::from);
        files.push(dir.join(".zprofile"));
    }
    if shell.ends_with("bash") {
        let own = [".bash_profile", ".bash_login"].map(|f| ctx.home.join(f));
        files.extend(own.into_iter().find(|f| f.exists()));
    }
    files
}

/// Changes the lines in the block of an oddity, in each profile that has the
/// block. `edit` gets the lines and gives the new ones. A block with no line
/// goes away as undo does it. Gives true when a block changed.
pub fn edit_blocks(ctx: &mut Ctx<'_>, oddity: &str, edit: &dyn Fn(&str) -> String) -> Result<bool> {
    let shell = ctx.var("SHELL").unwrap_or_default().to_owned();
    let mut files = profiles(ctx, &shell);
    // The person can have another shell now.
    for step in state::steps(ctx, oddity)? {
        if let Undo::RemoveBlock { path, .. } = step
            && !files.contains(&path)
        {
            files.push(path);
        }
    }
    let mut changed = false;
    for file in files {
        let text = state::read_text(&file)?.unwrap_or_default();
        let Some(old) = crate::block::body(&text, oddity, "#") else {
            continue;
        };
        let new = edit(&old);
        if new == old {
            continue;
        }
        changed = true;
        if !new.is_empty() {
            state::upsert_block(ctx, oddity, &file, oddity, &new, &|_: &str| false)?;
            continue;
        }
        let pick = |s: &Undo| matches!(s, Undo::RemoveBlock { path, .. } if *path == file);
        let mut call = |_: &str, _: &str, _: &mut Ctx<'_>| Ok(());
        if state::undo_some(ctx, oddity, &mut call, &pick)? == 0 {
            ctx.write_file(&file, &crate::block::remove(&text, oddity, "#"))?;
        }
    }
    Ok(changed)
}

/// A value in single quotes for sh. A `'` becomes `'\''`.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// A string in single quotes for fish, which takes `\'` and `\\` there.
pub fn fish_quote(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::testing::TestCtx;

    #[test]
    fn zsh_also_gets_the_zprofile() {
        let mut t = TestCtx::new(Os::MacOs);
        let files = profiles(&t.ctx(), "/bin/zsh");
        assert_eq!(
            files,
            vec![t.home().join(".profile"), t.home().join(".zprofile")]
        );
    }

    #[test]
    fn zsh_reads_the_zprofile_of_zdotdir() {
        let mut t = TestCtx::new(Os::MacOs);
        let mut last = |dir: &str| {
            t.env.insert("ZDOTDIR".into(), dir.into());
            profiles(&t.ctx(), "/bin/zsh").pop().unwrap()
        };
        assert_eq!(last("/z"), PathBuf::from("/z/.zprofile"));
        let home = last("not/full");
        assert!(home.ends_with("home/.zprofile"), "{}", home.display());
    }

    #[test]
    fn bash_reads_the_first_of_its_own_files() {
        let mut t = TestCtx::new(Os::Linux);
        std::fs::create_dir_all(t.home()).unwrap();
        for file in [".bash_login", ".bash_profile"] {
            std::fs::write(t.home().join(file), "").unwrap();
            let files = profiles(&t.ctx(), "/bin/bash");
            assert_eq!(files, [t.home().join(".profile"), t.home().join(file)]);
        }
    }

    #[test]
    fn edit_blocks_changes_each_profile_and_removes_an_empty_block() {
        let mut t = TestCtx::new(Os::Linux);
        let (new, mine) = (t.home().join(".profile"), t.home().join(".zprofile"));
        std::fs::create_dir_all(t.home()).unwrap();
        std::fs::write(&mine, "mine\n").unwrap();
        // The shell is not zsh now, so only the record has the second file.
        for file in [&new, &mine] {
            state::upsert_block(&mut t.ctx(), "x", file, "x", "a\nb", &|_: &str| false).unwrap();
        }
        let mut edit = |to: &str| edit_blocks(&mut t.ctx(), "x", &|_: &str| to.into()).unwrap();
        assert!(edit("b"));
        assert!(!edit("b"), "no change");
        let text = std::fs::read_to_string(&mine).unwrap();
        assert_eq!(crate::block::body(&text, "x", "#").unwrap(), "b");
        assert!(edit(""));
        assert!(!new.exists());
        assert_eq!(std::fs::read_to_string(&mine).unwrap(), "mine\n");
        assert!(state::steps(&t.ctx(), "x").unwrap().is_empty());
    }

    #[test]
    fn fish_quote_escapes_quotes_and_backslashes() {
        assert_eq!(fish_quote(r"a'b\c"), r"'a\'b\\c'");
    }
}
