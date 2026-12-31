//! The context of a run: the only way that an oddity reaches the host.
//!
//! An oddity runs a host command, writes a file and asks a question only
//! through a [`Ctx`]. So `--dry-run` works in one place, and a test gives a
//! fake host.

use std::collections::HashMap;
use std::io::{ErrorKind, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::ask::Ask;
use crate::host::{Host, Os};
use crate::net::Http;
use crate::run::{Output, Runner};

/// The host, the person and the switches of one run.
pub struct Ctx<'a> {
    pub host: Host,
    pub home: PathBuf,
    pub state_dir: PathBuf,
    pub env: HashMap<String, String>,
    /// A directory that stands for `/` or `C:\`, for the tests. None in a
    /// real run.
    pub root: Option<PathBuf>,
    /// The command that starts this program again, for a hint.
    pub program: String,
    pub is_admin: bool,
    /// True when this run changes the system, so its undo needs an
    /// administrator too. `odd` sets it when `needs_admin` is true. An oddity
    /// that finds it out later in `run` sets it before its first change.
    pub system_change: bool,
    pub runner: &'a dyn Runner,
    pub ask: &'a dyn Ask,
    pub http: &'a dyn Http,
    pub dry_run: bool,
    pub out: &'a mut dyn Write,
}

/// A path of the system below `root`. The drive letter becomes a folder, so
/// an absolute path of Windows cannot replace the root.
pub(crate) fn under(root: &Path, path: &str) -> PathBuf {
    let parts = path.split(['/', '\\']).map(|p| p.trim_end_matches(':'));
    let mut full = root.to_path_buf();
    full.extend(parts.filter(|p| !p.is_empty()));
    full
}

/// Makes the directory of a file.
fn make_parent(path: &Path) -> Result<()> {
    match path.parent() {
        Some(dir) => std::fs::create_dir_all(dir)
            .with_context(|| format!("could not make {}", dir.display())),
        None => Ok(()),
    }
}

/// Puts `new` in a file. It writes into the file that is there, and does not
/// put a new file in its place: so a link, the owner, the mode and the label
/// of SELinux stay. It writes only from the first byte that changes, and puts
/// the old bytes back when the write fails, for example on a full disk.
/// With `private`, only the person can read the file, from the first byte.
fn put(path: &Path, new: &[u8], private: bool) -> std::io::Result<()> {
    let old = match std::fs::read(path) {
        Ok(old) => old,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let done = open_new(path, private).and_then(|mut f| f.write_all(new));
            if done.is_err() {
                remove_part(path);
            }
            return done;
        }
        Err(e) => return Err(e),
    };
    if private {
        only_for_the_person(path, 0o600)?;
    }
    let same = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let mut file = std::fs::OpenOptions::new().write(true).open(path)?;
    let done = overwrite(&mut file, same, new);
    if done.is_err() {
        let _ = overwrite(&mut file, same, &old);
        let _ = file.set_len(old.len() as u64);
    }
    done
}

/// Deletes the part of a new file after a write that failed. A link stays: the
/// person made it, and its target can be on a drive that is away.
fn remove_part(path: &Path) {
    if !path.is_symlink() {
        let _ = std::fs::remove_file(path);
    }
}

/// Makes a file. With `private`, it has the mode 600 from the start.
pub(crate) fn open_new(path: &Path, private: bool) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    }
    // On Windows, the home directory is private to the person.
    let _ = private;
    options.open(path)
}

/// Sets the mode of a file or a folder that other users can reach.
fn only_for_the_person(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path.metadata()?.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
        }
    }
    let _ = (path, mode);
    Ok(())
}

/// Writes `bytes` over the file, from the byte `start` to its end.
fn overwrite(file: &mut std::fs::File, start: usize, bytes: &[u8]) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(start as u64))?;
    file.write_all(&bytes[start..])?;
    file.set_len(bytes.len() as u64)
}

impl Ctx<'_> {
    /// An environment variable that is not empty. On Windows, the letter case
    /// of its name does not count: Windows itself has `Path`, and not `PATH`.
    pub fn var(&self, name: &str) -> Option<&str> {
        let same = |k: &str| match self.host.os {
            Os::Windows => k.eq_ignore_ascii_case(name),
            _ => k == name,
        };
        self.env
            .iter()
            .find(|(k, v)| same(k) && !v.is_empty())
            .map(|(_, v)| v.as_str())
    }

    /// The path of a file of the system, such as `/etc/ssh/sshd_config`. A
    /// test puts it under its temporary directory.
    pub fn sys_path(&self, path: &str) -> PathBuf {
        match &self.root {
            Some(root) => under(root, path),
            None => PathBuf::from(path),
        }
    }

    /// An error when `program` is fish and `odd` runs under sudo. fish keeps its
    /// variables for each person, so it would read and set those of root.
    fn fish_of_the_person(&self, program: &str) -> Result<()> {
        if program == "fish" && self.is_admin && self.env.contains_key("SUDO_USER") {
            bail!("fish keeps its variables for each person. Run odd without sudo");
        }
        Ok(())
    }

    /// Runs a command that only reads. It runs in dry-run too.
    pub fn query(&self, program: &str, args: &[&str]) -> Result<Output> {
        self.fish_of_the_person(program)?;
        self.runner.run(program, args)
    }

    /// Runs a command that changes the host. In dry-run it prints the
    /// command, and gives a success with no text.
    pub fn change(&mut self, program: &str, args: &[&str]) -> Result<Output> {
        self.fish_of_the_person(program)?;
        if self.dry_run {
            let line = std::iter::once(program)
                .chain(args.iter().copied())
                .collect::<Vec<_>>();
            self.say(&format!("would run: {}", line.join(" ")));
            return Ok(Output::ok(""));
        }
        self.runner.run(program, args)
    }

    /// As [`Ctx::change`], but a command that fails is an error with its reason.
    pub fn change_ok(&mut self, program: &str, args: &[&str]) -> Result<()> {
        let out = self.change(program, args)?;
        if !out.success() {
            bail!("{program} failed: {}", out.reason());
        }
        Ok(())
    }

    /// Runs a command that changes the host on the terminal of the person,
    /// so it can ask its own questions. In dry-run it prints the command.
    pub fn interactive(&mut self, program: &str, args: &[&str]) -> Result<i32> {
        if self.dry_run {
            let line = std::iter::once(program)
                .chain(args.iter().copied())
                .collect::<Vec<_>>();
            self.say(&format!("would run: {}", line.join(" ")));
            return Ok(0);
        }
        self.runner.interactive(program, args)
    }

    /// Runs `write`, which makes `path`. Under sudo it then gives each new
    /// part of the path to the person: a file of root in the home directory
    /// is one that the person cannot change.
    fn make<T>(&mut self, path: &Path, write: impl FnOnce() -> Result<T>) -> Result<T> {
        let new = path
            .ancestors()
            .take_while(|p| *p != self.home && p.symlink_metadata().is_err())
            .last()
            .map(Path::to_path_buf);
        let done = write();
        if let Some(new) = new.filter(|p| p.exists()) {
            self.give_to_person(&new);
        }
        done
    }

    /// Under sudo, gives a path in the home directory, and all in it, to the
    /// person who ran sudo. The functions of `Ctx` do it for each file that
    /// they make. Call it for a file that a command of the host made. Without
    /// sudo it does nothing.
    pub fn give_to_person(&mut self, path: &Path) {
        let Some(user) = self.env.get("SUDO_USER").cloned() else {
            return;
        };
        if self.host.os == Os::Windows || !self.is_admin || !path.starts_with(&self.home) {
            return;
        }
        let path = path.to_string_lossy().into_owned();
        let why = match self.change("chown", &["-R", &user, &path]) {
            Ok(out) if out.success() => return,
            Ok(out) => out.reason(),
            Err(e) => format!("{e:#}"),
        };
        self.say(&format!("odd could not give {path} to {user}: {why}"));
    }

    /// Makes a directory and its parents. In dry-run it prints the path.
    pub fn make_dir(&mut self, path: &Path) -> Result<()> {
        if path.is_dir() {
            return Ok(());
        }
        if self.dry_run {
            self.say(&format!("would make: {}", path.display()));
            return Ok(());
        }
        self.make(path, || {
            std::fs::create_dir_all(path)
                .with_context(|| format!("could not make {}", path.display()))
        })
    }

    /// Makes a directory that no other user can enter, and its parents. Only
    /// the last directory gets the mode 700. A directory that exists gets it
    /// too, so use this only for a directory that belongs to `odd`.
    pub fn make_private_dir(&mut self, path: &Path) -> Result<()> {
        if self.dry_run {
            return self.make_dir(path);
        }
        self.make(path, || {
            make_parent(path)?;
            #[cfg(unix)]
            let dir = {
                let mut dir = std::fs::DirBuilder::new();
                std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
                dir
            };
            #[cfg(not(unix))]
            let dir = std::fs::DirBuilder::new();
            match dir.create(path) {
                Err(_) if path.is_dir() => only_for_the_person(path, 0o700),
                done => done,
            }
            .with_context(|| format!("could not make {}", path.display()))
        })
    }

    /// Writes a whole file, and makes its directories. When the write fails,
    /// the file keeps its old text. In dry-run it prints the path.
    pub fn write_file(&mut self, path: &Path, text: &str) -> Result<()> {
        self.write(path, text, false)
    }

    /// Writes a whole file as [`Ctx::write_file`] does, for a text that no
    /// other user can read, such as a key. A new file has the mode 600 from
    /// the start, and an old file gets it before the text.
    pub fn write_private(&mut self, path: &Path, text: &str) -> Result<()> {
        self.write(path, text, true)
    }

    fn write(&mut self, path: &Path, text: &str, private: bool) -> Result<()> {
        if self.dry_run {
            self.say(&format!("would write: {}", path.display()));
            return Ok(());
        }
        self.make(path, || {
            make_parent(path)?;
            put(path, text.as_bytes(), private)
                .with_context(|| format!("could not write {}", path.display()))
        })
    }

    /// Writes a new file. A file or a link that exists stays, and gives an
    /// error. It makes no directory. In dry-run it prints the path.
    pub fn create_file(&mut self, path: &Path, bytes: &[u8]) -> Result<()> {
        if self.dry_run {
            self.say(&format!("would write: {}", path.display()));
            return Ok(());
        }
        self.make(path, || {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .and_then(|mut f| {
                    f.write_all(bytes)
                        .inspect_err(|_| drop(std::fs::remove_file(path)))
                })
                .with_context(|| format!("could not write {}", path.display()))
        })
    }

    /// Copies the bytes of a file, and makes the folders of `to`. In dry-run
    /// it prints the two paths.
    pub fn copy_file(&mut self, from: &Path, to: &Path) -> Result<()> {
        if self.dry_run {
            self.say(&format!(
                "would copy: {} to {}",
                from.display(),
                to.display()
            ));
            return Ok(());
        }
        self.make(to, || {
            make_parent(to)?;
            let done = if to.exists() {
                std::fs::read(from).and_then(|bytes| put(to, &bytes, false))
            } else {
                std::fs::copy(from, to)
                    .map(|_| ())
                    .inspect_err(|_| remove_part(to))
            };
            done.with_context(|| format!("could not copy to {}", to.display()))
        })
    }

    /// Deletes a folder and each thing in it. A link goes as a link: its
    /// target stays. In dry-run it prints the path.
    pub fn remove_dir(&mut self, path: &Path) -> Result<()> {
        if self.dry_run {
            self.say(&format!("would delete: {}", path.display()));
            return Ok(());
        }
        // remove_dir_all deletes a link, and does not follow it.
        std::fs::remove_dir_all(path)
            .with_context(|| format!("could not delete {}", path.display()))
    }

    /// Deletes a file. In dry-run it prints the path.
    pub fn remove_file(&mut self, path: &Path) -> Result<()> {
        if self.dry_run {
            self.say(&format!("would delete: {}", path.display()));
            return Ok(());
        }
        std::fs::remove_file(path).with_context(|| format!("could not delete {}", path.display()))
    }

    /// Prints how to run `odd` again as an administrator, with these arguments.
    pub fn say_run_again(&mut self, args: &[String]) {
        let line = self.command_line(args);
        self.say(&match self.host.os {
            Os::Windows => {
                format!("Run again in a PowerShell that runs as administrator: {line}")
            }
            _ => format!("Run again with: sudo {line}"),
        });
    }

    /// A line that runs `odd` with these arguments, for the person to copy.
    pub fn command_line(&self, args: &[String]) -> String {
        let plain = |c: char| c.is_alphanumeric() || "-_./:=@%+,".contains(c);
        let mut line = String::new();
        for arg in std::iter::once(&self.program).chain(args) {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(&match self.host.os {
                _ if !arg.is_empty() && arg.chars().all(plain) => arg.clone(),
                Os::Windows => format!("'{}'", arg.replace('\'', "''")),
                _ => crate::profile::sh_quote(arg),
            });
        }
        line
    }

    /// Prints one line that says that a change is made. In dry-run it prints
    /// nothing, because nothing changed.
    pub fn done(&mut self, line: &str) {
        if !self.dry_run {
            self.say(line);
        }
    }

    /// Prints one line for the person.
    pub fn say(&mut self, line: &str) {
        let _ = writeln!(self.out, "{line}");
    }
}

#[cfg(test)]
mod tests {
    use crate::host::Os;
    use crate::testing::TestCtx;

    #[test]
    fn dry_run_prints_a_change_and_does_not_run_it() {
        let mut t = TestCtx::new(Os::Linux);
        t.dry_run = true;
        let out = t.ctx().change("systemctl", &["start", "ssh"]).unwrap();
        assert_eq!(out.status, 0);
        assert!(t.runner.calls().is_empty());
        assert!(
            t.output().contains("would run: systemctl start ssh"),
            "{}",
            t.output()
        );
    }

    #[test]
    fn a_query_runs_in_dry_run() {
        let mut t = TestCtx::new(Os::Linux);
        t.dry_run = true;
        t.runner.answer(
            "systemctl",
            &["is-active"],
            crate::run::Output::ok("active\n"),
        );
        let out = t.ctx().query("systemctl", &["is-active", "ssh"]).unwrap();
        assert_eq!(out.stdout, "active\n");
        assert_eq!(
            t.runner.calls(),
            vec![vec!["systemctl", "is-active", "ssh"]]
        );
    }

    #[test]
    fn dry_run_writes_no_file() {
        let mut t = TestCtx::new(Os::Linux);
        t.dry_run = true;
        let path = t.home().join("a/b.txt");
        t.ctx().write_file(&path, "x").unwrap();
        assert!(!path.exists());
        assert!(t.output().contains("would write:"));
    }

    #[test]
    fn a_change_runs_when_not_dry_run() {
        let mut t = TestCtx::new(Os::Linux);
        t.runner
            .answer("systemctl", &["start"], crate::run::Output::ok(""));
        t.ctx().change("systemctl", &["start", "ssh"]).unwrap();
        assert_eq!(t.runner.calls().len(), 1);
    }

    #[test]
    fn create_file_refuses_a_file_that_exists() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.dir.path().join("a.bin");
        t.ctx().create_file(&path, &[0, 255]).unwrap();
        assert!(t.ctx().create_file(&path, &[1]).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), [0, 255]);
    }

    #[test]
    fn copy_file_copies_bytes() {
        let mut t = TestCtx::new(Os::Linux);
        let from = t.dir.path().join("a.bin");
        std::fs::write(&from, [0u8, 255, 7]).unwrap();
        let to = t.home().join("x/y/a.bin");
        t.ctx().copy_file(&from, &to).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), [0u8, 255, 7]);
    }

    #[cfg(unix)]
    #[test]
    fn remove_dir_keeps_the_target_of_a_link() {
        let mut t = TestCtx::new(Os::Linux);
        let target = t.dir.path().join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("keep.txt"), "x").unwrap();
        let cache = t.dir.path().join("cache");
        std::fs::create_dir_all(cache.join("sub")).unwrap();
        std::fs::write(cache.join("sub/f"), "y").unwrap();
        std::os::unix::fs::symlink(&target, cache.join("link")).unwrap();
        t.ctx().remove_dir(&cache).unwrap();
        assert!(!cache.exists());
        assert!(target.join("keep.txt").exists());
    }

    #[test]
    fn dry_run_copies_and_removes_nothing() {
        let mut t = TestCtx::new(Os::Linux);
        t.dry_run = true;
        let from = t.dir.path().join("a");
        std::fs::write(&from, "x").unwrap();
        let dir = t.dir.path().join("d");
        std::fs::create_dir_all(&dir).unwrap();
        let to = t.home().join("b");
        t.ctx().copy_file(&from, &to).unwrap();
        t.ctx().remove_dir(&dir).unwrap();
        assert!(!to.exists() && dir.exists());
    }

    #[test]
    fn write_file_makes_the_parent_directories() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.home().join("a/b.txt");
        t.ctx().write_file(&path, "x").unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "x");
    }

    #[test]
    fn a_windows_path_of_the_system_is_a_path_below_the_root() {
        let mut t = TestCtx::new(Os::Windows);
        let root = t.dir.path().join("sys");
        let path = r"C:\ProgramData\ssh\sshd_config";
        for p in [t.sys(path), t.ctx().sys_path(path)] {
            assert!(p.starts_with(&root), "{}", p.display());
            assert!(
                p.ends_with("C/ProgramData/ssh/sshd_config"),
                "{}",
                p.display()
            );
        }
    }

    /// Runs a test of this file again, in a process that cannot write a file
    /// larger than one block. So a write fails as it does on a full disk.
    /// True in that process.
    #[cfg(unix)]
    fn on_a_full_disk(test: &str) -> bool {
        const MARK: &str = "ODD_TEST_FULL_DISK";
        if std::env::var_os(MARK).is_some() {
            return true;
        }
        let out = std::process::Command::new("sh")
            .args([
                "-c",
                "trap '' XFSZ; ulimit -f 1; exec \"$0\" --exact \"$1\"",
            ])
            .arg(std::env::current_exe().unwrap())
            .arg(format!("ctx::tests::{test}"))
            .env(MARK, "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
        false
    }

    #[cfg(unix)]
    #[test]
    fn a_write_that_fails_keeps_the_old_text() {
        if !on_a_full_disk("a_write_that_fails_keeps_the_old_text") {
            return;
        }
        let mut t = TestCtx::new(Os::Linux);
        std::fs::create_dir_all(t.home()).unwrap();
        let (path, new) = (t.home().join("f"), t.home().join("new"));
        let old = "old line\n".repeat(20);
        std::fs::write(&path, &old).unwrap();
        for text in [old.clone() + &"x".repeat(9000), "y".repeat(9000)] {
            assert!(t.ctx().write_file(&path, &text).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
            assert!(t.ctx().write_file(&new, &text).is_err());
            assert!(!new.exists());
        }
    }

    #[test]
    fn write_file_replaces_a_longer_and_a_shorter_text() {
        let mut t = TestCtx::new(Os::Linux);
        let path = t.home().join("f");
        for text in ["abc\ndef\n", "abc\n", "abc\nxy", "z", ""] {
            t.ctx().write_file(&path, text).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_keeps_a_link_to_a_folder_that_is_away() {
        let mut t = TestCtx::new(Os::Linux);
        std::fs::create_dir_all(t.home()).unwrap();
        let (link, from) = (t.home().join("f"), t.home().join("from"));
        std::fs::write(&from, "x").unwrap();
        let target = t.dir.path().join("drive/f");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(t.ctx().write_file(&link, "x").is_err());
        assert_eq!(std::fs::read_link(&link).ok(), Some(target.clone()));
        assert!(t.ctx().copy_file(&from, &link).is_err());
        assert_eq!(std::fs::read_link(&link).ok(), Some(target));
    }

    #[cfg(unix)]
    #[test]
    fn write_file_keeps_a_link_and_the_mode() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let mut t = TestCtx::new(Os::Linux);
        let real = t.dir.path().join("dotfiles");
        std::fs::write(&real, "a").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
        std::fs::create_dir_all(t.home()).unwrap();
        let link = t.home().join("f");
        symlink(&real, &link).unwrap();
        t.ctx().write_file(&link, "b").unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "b");
        assert_eq!(real.metadata().unwrap().permissions().mode() & 0o777, 0o640);
    }

    /// The paths that went to `you` in a run under sudo.
    fn given(t: &TestCtx) -> Vec<String> {
        let calls = t.runner.calls();
        calls
            .iter()
            .inspect(|c| assert_eq!(c[..3], ["chown", "-R", "you"]))
            .map(|c| c[3].clone())
            .collect()
    }

    fn sudo() -> TestCtx {
        let mut t = TestCtx::new(Os::Linux);
        t.env.insert("SUDO_USER".into(), "you".into());
        t.runner.answer("chown", &[], crate::run::Output::ok(""));
        std::fs::create_dir_all(t.home()).unwrap();
        t
    }

    #[test]
    fn under_sudo_each_new_part_in_the_home_belongs_to_the_person() {
        let mut t = sudo();
        let home = t.home();
        t.ctx().write_file(&home.join(".profile"), "a").unwrap();
        t.ctx().write_file(&home.join("a/b/c"), "a").unwrap();
        t.ctx().make_dir(&home.join("a/d/e")).unwrap();
        t.ctx().create_file(&home.join("a/f"), b"a").unwrap();
        t.ctx()
            .copy_file(&home.join("a/f"), &home.join("g/h"))
            .unwrap();
        let want: Vec<String> = [".profile", "a", "a/d", "a/f", "g"]
            .iter()
            .map(|p| home.join(p).to_string_lossy().into_owned())
            .collect();
        assert_eq!(given(&t), want);
    }

    #[test]
    fn under_sudo_an_old_file_and_a_file_of_the_system_keep_the_owner() {
        let mut t = sudo();
        let old = t.home().join("old");
        std::fs::write(&old, "a").unwrap();
        t.ctx().write_file(&old, "b").unwrap();
        let sys = t.sys("/etc/x/y");
        t.ctx().write_file(&sys, "b").unwrap();
        assert!(given(&t).is_empty());
    }

    #[test]
    fn a_failed_change_of_the_owner_is_a_warning() {
        let mut t = sudo();
        let bad = crate::run::Output::fail(1, "invalid user");
        t.runner.answer("chown", &["-R"], bad);
        let path = t.home().join("f");
        t.ctx().write_file(&path, "a").unwrap();
        assert!(t.output().contains("invalid user"), "{}", t.output());
    }

    #[cfg(unix)]
    fn mode(path: &std::path::Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn write_private_makes_a_file_for_the_person_only() {
        let mut t = TestCtx::new(Os::Linux);
        let (new, old) = (t.home().join("d/new"), t.home().join("old"));
        t.ctx().write_file(&old, "a").unwrap();
        assert_ne!(mode(&old), 0o600);
        for path in [&new, &old] {
            t.ctx().write_private(path, "b").unwrap();
            assert_eq!(std::fs::read_to_string(path).unwrap(), "b");
            assert_eq!(mode(path), 0o600);
        }
    }

    #[cfg(unix)]
    #[test]
    fn make_private_dir_makes_a_folder_for_the_person_only() {
        let mut t = TestCtx::new(Os::Linux);
        let (new, old) = (t.home().join("a/new"), t.home().join("old"));
        t.ctx().make_dir(&old).unwrap();
        for path in [&new, &old] {
            t.ctx().make_private_dir(path).unwrap();
            assert_eq!(mode(path), 0o700);
        }
        assert_ne!(mode(&t.home().join("a")), 0o700, "only the last folder");
    }

    #[test]
    fn dry_run_makes_no_private_file_and_no_private_folder() {
        let mut t = TestCtx::new(Os::Linux);
        t.dry_run = true;
        let path = t.home().join("x");
        t.ctx().write_private(&path, "b").unwrap();
        t.ctx().make_private_dir(&path).unwrap();
        assert!(!path.exists());
        assert!(t.output().contains("would write"), "{}", t.output());
        assert!(t.output().contains("would make"), "{}", t.output());
    }

    #[test]
    fn the_line_to_run_again_quotes_each_argument() {
        let args = ["env", "set", "A", "b c", "it's", ""].map(String::from);
        let mut t = TestCtx::new(Os::Linux);
        t.ctx().say_run_again(&args);
        let want = r"Run again with: sudo odd env set A 'b c' 'it'\''s' ''";
        assert_eq!(t.output().trim(), want);
        let mut t = TestCtx::new(Os::Windows);
        t.ctx().say_run_again(&args);
        let want = "as administrator: odd env set A 'b c' 'it''s' ''";
        assert!(t.output().contains(want), "{}", t.output());
    }

    #[cfg(unix)]
    #[test]
    fn a_new_file_and_a_copy_that_fail_leave_no_part() {
        let mut t = TestCtx::new(Os::Linux);
        let (new, old) = (t.home().join("new"), t.home().join("old"));
        if !on_a_full_disk("a_new_file_and_a_copy_that_fail_leave_no_part") {
            return;
        }
        std::fs::create_dir_all(t.home()).unwrap();
        std::fs::write(&old, "old").unwrap();
        // This test program is larger than the limit.
        let large = std::env::current_exe().unwrap();
        assert!(t.ctx().create_file(&new, &[b'x'; 9000]).is_err());
        assert!(!new.exists());
        assert!(t.ctx().copy_file(&large, &old).is_err());
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "old");
    }
}
