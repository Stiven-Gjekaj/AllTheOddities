//! The login profiles of a shell on macOS and Linux.

use std::path::PathBuf;

use crate::ctx::Ctx;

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
    fn fish_quote_escapes_quotes_and_backslashes() {
        assert_eq!(fish_quote(r"a'b\c"), r"'a\'b\\c'");
    }
}
