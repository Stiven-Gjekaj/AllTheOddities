//! `odd carry`: send settings files to another computer of the tailnet.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use clap::{Arg, ArgAction, ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::{self, Undo};

const NAME: &str = "carry";
const TAR: &str = "odd-carry.tar";

/// `odd carry`.
pub struct Carry;

impl Oddity for Carry {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Send settings files to another computer of your tailnet, and receive them there."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.subcommand(
            Command::new("send")
                .about("Send files of your home directory to a computer of the tailnet")
                .arg(Arg::new("computer").required(true).help("The tailnet name of the other computer"))
                .arg(Arg::new("files").action(ArgAction::Append).help("The files. The default is your settings files")),
        )
        .subcommand(
            Command::new("receive")
                .about("Wait for the files, unpack them, and list them")
                .arg(
                    Arg::new("apply")
                        .long("apply")
                        .action(ArgAction::SetTrue)
                        .help("Copy the files into your home directory. odd carry --undo puts back the old ones"),
                ),
        )
    }
    fn locks_later(&self) -> bool {
        true
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        match m.subcommand() {
            Some(("send", a)) => {
                let computer = a.get_one::<String>("computer").cloned().unwrap_or_default();
                let files: Vec<String> = a
                    .get_many::<String>("files")
                    .map(|v| v.cloned().collect())
                    .unwrap_or_default();
                send(ctx, &computer, &files)?;
                Ok(Exit::Done)
            }
            Some(("receive", a)) => receive(ctx, a.get_flag("apply")),
            _ => {
                ctx.say("Give a command: odd carry send <computer> [files], or odd carry receive.");
                Ok(Exit::Usage)
            }
        }
    }
}

fn tailscale(ctx: &Ctx<'_>) -> Result<String> {
    match crate::oddities::ssh::tailscale::cli(ctx) {
        Some(c) => Ok(c),
        None => bail!(
            "this computer has no Tailscale. Run odd ssh --tailscale first, on both computers"
        ),
    }
}

/// The settings files of the home directory that exist. No private key is
/// in the list.
fn default_files(home: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut add = |rel: &str| {
        if home.join(rel).is_file() {
            out.push(rel.to_owned());
        }
    };
    add(".ssh/config");
    add(".gitconfig");
    let mut extra: Vec<String> = std::fs::read_dir(home)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with(".gitconfig-"))
                .collect()
        })
        .unwrap_or_default();
    extra.sort();
    for n in &extra {
        add(n);
    }
    for f in [".profile", ".zprofile", ".bashrc", ".zshrc"] {
        add(f);
    }
    out
}

/// A file as a path relative to the home directory, with forward slashes. A
/// file that is a link keeps its own name and place.
fn relative(home: &Path, file: &str) -> Result<String> {
    let real = std::fs::canonicalize(file).with_context(|| format!("{file} does not exist"))?;
    let full = std::path::absolute(file)?;
    let full = match (full.parent(), full.file_name()) {
        (Some(dir), Some(name)) => std::fs::canonicalize(dir)?.join(name),
        _ => real,
    };
    let home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_owned());
    let rel = full.strip_prefix(&home).map_err(|_| {
        anyhow::anyhow!("{file} is not in your home directory, so odd carry does not send it")
    })?;
    Ok(rel.to_string_lossy().replace('\\', "/"))
}

fn send(ctx: &mut Ctx<'_>, computer: &str, files: &[String]) -> Result<()> {
    let rels = if files.is_empty() {
        default_files(&ctx.home)
    } else {
        files
            .iter()
            .map(|f| relative(&ctx.home, f))
            .collect::<Result<Vec<_>>>()?
    };
    if rels.is_empty() {
        bail!("odd found no settings file to send");
    }
    let cli = tailscale(ctx)?;
    let out_dir = ctx.state_dir.join("carry-out");
    ctx.make_private_dir(&out_dir)?;
    let tar = out_dir.join(TAR);
    let tar_s = tar.to_string_lossy().into_owned();
    let home = ctx.home.to_string_lossy().into_owned();
    // With h, a link goes as the text of its target.
    let mut args = vec!["-chf", &tar_s, "-C", &home];
    let mut program = "tar";
    if ctx.host.os == Os::MacOs {
        // Without the flag, another host gets a `._` file for each file. Only
        // the tar of macOS knows it, and another tar can come first in PATH.
        program = "/usr/bin/tar";
        args.insert(0, "--no-mac-metadata");
    }
    args.extend(rels.iter().map(String::as_str));
    let out = ctx.change(program, &args)?;
    if !out.success() {
        if tar.exists() {
            ctx.remove_file(&tar)?;
        }
        bail!("tar failed: {}", out.reason());
    }
    let target = format!("{computer}:");
    let out = ctx.change(&cli, &["file", "cp", &tar_s, &target]);
    if tar.exists() {
        ctx.remove_file(&tar)?;
    }
    let out = out?;
    if !out.success() {
        bail!("Taildrop could not send to {computer}: {}", out.reason());
    }
    if ctx.dry_run {
        return Ok(());
    }
    ctx.say(&format!("Sent to {computer}:"));
    for r in &rels {
        ctx.say(&format!("  {r}"));
    }
    ctx.say("On the other computer, run: odd carry receive");
    Ok(())
}

fn walk(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        // It does not follow a link to a folder.
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            walk(&p, base, out);
        } else if e.file_name().to_string_lossy().starts_with("._") {
            // The metadata of macOS, which older versions of odd sent.
        } else if let Ok(rel) = p.strip_prefix(base) {
            out.push(rel.to_owned());
        }
    }
}

/// The archives of odd in a folder, oldest first. Taildrop adds a number to the
/// name of a file that came later: `odd-carry (1).tar`.
fn archives(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(Vec<u64>, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let number = name.strip_prefix("odd-carry")?.strip_suffix(".tar")?;
            let number = number.split(|c: char| !c.is_ascii_digit());
            Some((number.filter_map(|n| n.parse().ok()).collect(), e.path()))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, path)| path).collect()
}

fn downloads(ctx: &Ctx<'_>) -> PathBuf {
    ctx.home.join("Downloads")
}

/// Moves the archives from Downloads to the staging folder. The apps of
/// Tailscale for macOS and Windows put each file there. True when an archive
/// is in the staging folder.
fn from_downloads(ctx: &mut Ctx<'_>, cli: &str, staging: &Path) -> Result<bool> {
    // A tailscaled with no app has an inbox, as on Linux. The app has none, and
    // then this command gives nothing or an error.
    let dir = staging.to_string_lossy().into_owned();
    let _ = ctx.change(cli, &["file", "get", "--conflict=rename", &dir])?;
    if !archives(staging).is_empty() {
        return Ok(true);
    }
    let found = archives(&downloads(ctx));
    for tar in &found {
        // A browser can put a file there too. So the default is no.
        let ask = format!(
            "{} is in Downloads. Did you send it from your other computer?",
            tar.file_name().unwrap_or_default().to_string_lossy()
        );
        if !ctx.dry_run && !ctx.ask.yes_no(&ask, false) {
            bail!("odd does not unpack {}", tar.display());
        }
    }
    for tar in &found {
        ctx.copy_file(tar, &staging.join(tar.file_name().unwrap_or_default()))?;
        ctx.remove_file(tar)?;
    }
    Ok(!found.is_empty())
}

/// The files in the staging folder that are not from odd. Taildrop gives each
/// file that waits, and cannot select one.
fn others(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with("odd-carry"))
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    found.sort();
    found
}

/// Moves a file or a folder to a name that is free beside it.
fn set_aside(from: &Path, name: &str) -> Result<PathBuf> {
    let free = |n: u32| match n {
        0 => from.with_file_name(name),
        n => from.with_file_name(format!("{name}-{n}")),
    };
    let to = (0..)
        .map(free)
        .find(|p| p.symlink_metadata().is_err())
        .unwrap_or_default();
    std::fs::rename(from, &to).with_context(|| format!("could not move {}", from.display()))?;
    Ok(to)
}

/// Unpacks the archives into a new folder, which then takes the place of
/// `files`. So `files` holds only what came last. Files of an earlier receive
/// that the person did not apply go into a folder of their own.
fn unpack(ctx: &mut Ctx<'_>, mut tars: Vec<PathBuf>, files: &Path) -> Result<()> {
    let new = files.with_file_name("new");
    // A damaged archive can leave a cut file, so start again without it.
    while let Some((bad, why)) = unpack_all(ctx, &tars, &new)? {
        let tar = tars.remove(bad);
        let name = tar.file_name().unwrap_or_default().to_string_lossy();
        let to = set_aside(&tar, &format!("{name}.bad"))?;
        ctx.say(&format!(
            "tar could not unpack an archive: {why}. It is now {}.",
            to.display()
        ));
    }
    if tars.is_empty() {
        ctx.remove_dir(&new)?;
        bail!("no archive was good. Send the files again");
    }
    let mut earlier = Vec::new();
    walk(files, files, &mut earlier);
    if ctx.dry_run {
        return Ok(());
    }
    if !earlier.is_empty() {
        let to = set_aside(files, "earlier")?;
        ctx.say(&format!(
            "The files of an earlier receive are now in {}.",
            to.display()
        ));
    } else if files.exists() {
        ctx.remove_dir(files)?;
    }
    std::fs::rename(&new, files).with_context(|| format!("could not make {}", files.display()))?;
    for tar in &tars {
        ctx.remove_file(tar)?;
    }
    Ok(())
}

/// Unpacks the archives into the empty folder `new`. Gives the first archive
/// that `tar` refuses, and the reason.
fn unpack_all(ctx: &mut Ctx<'_>, tars: &[PathBuf], new: &Path) -> Result<Option<(usize, String)>> {
    // A run that stopped can leave it. Its archives are still there.
    if new.exists() {
        ctx.remove_dir(new)?;
    }
    ctx.make_dir(new)?;
    let new_s = new.to_string_lossy().into_owned();
    for (i, tar) in tars.iter().enumerate() {
        let out = ctx.change("tar", &["-xf", &tar.to_string_lossy(), "-C", &new_s])?;
        if !out.success() {
            return Ok(Some((i, out.reason())));
        }
    }
    Ok(None)
}

fn receive(ctx: &mut Ctx<'_>, apply: bool) -> Result<Exit> {
    let cli = tailscale(ctx)?;
    let staging = ctx.state_dir.join("carry");
    let files_dir = staging.join("files");
    ctx.make_private_dir(&staging)?;
    let staging_s = staging.to_string_lossy().into_owned();
    // The files that the person saw in the list wait here. So take a newer
    // archive if there is one, and do not wait for it.
    let here = files_dir.exists() || !archives(&staging).is_empty();
    if ctx.host.os != Os::Linux {
        let came = from_downloads(ctx, &cli, &staging)?;
        if came && ctx.dry_run {
            return Ok(Exit::Done);
        }
        if !came && !(apply && here) {
            bail!(
                "there is no odd-carry.tar in {}. Run odd carry send on the other computer. When the file is there, run odd carry receive again",
                downloads(ctx).display()
            );
        }
    } else if apply && here {
        let get = ["file", "get", "--conflict=rename", &staging_s];
        let out = ctx.change(&cli, &get)?;
        if !out.success() {
            let why = out.reason();
            ctx.say(&format!("odd could not look for newer files: {why}"));
        }
    } else {
        ctx.say("Waiting for the files. Run odd carry send on the other computer.");
        if ctx.interactive(
            &cli,
            &["file", "get", "--wait", "--conflict=rename", &staging_s],
        )? != 0
        {
            bail!("Taildrop could not receive the files");
        }
    }
    let _lock = (!ctx.dry_run).then(|| state::lock(ctx));
    let tars = archives(&staging);
    let new = !tars.is_empty();
    if new {
        unpack(ctx, tars, &files_dir)?;
        if ctx.dry_run {
            return Ok(Exit::Done);
        }
    }
    ctx.give_to_person(&staging);
    let other = others(&staging);
    if !other.is_empty() {
        ctx.say("Taildrop also gave files that are not from odd carry. They are here:");
        for p in &other {
            ctx.say(&format!("  {}", p.display()));
        }
    }
    let mut rels = Vec::new();
    walk(&files_dir, &files_dir, &mut rels);
    rels.sort();
    if rels.is_empty() {
        ctx.say("No file came.");
        return Ok(Exit::Done);
    }
    ctx.say(&format!("The files are in {}:", files_dir.display()));
    for r in &rels {
        ctx.say(&format!("  {}", r.to_string_lossy().replace('\\', "/")));
    }
    if !apply {
        ctx.say("Run odd carry receive --apply to copy them into your home directory.");
        return Ok(Exit::Done);
    }
    let home = ctx.home.clone();
    // Files that came in an earlier run do not go over a newer file.
    let came = if new { None } else { modified(&files_dir) };
    let mut kept = Vec::new();
    for r in &rels {
        if let Err(why) = apply_file(ctx, &files_dir.join(r), &home.join(r), came) {
            kept.push(format!("{}: {why:#}", r.display()));
        }
    }
    if kept.is_empty() {
        // The next receive must not apply them again.
        ctx.remove_dir(&files_dir)?;
        ctx.done("The files are in your home directory. odd carry --undo puts back the old ones.");
        return Ok(Exit::Done);
    }
    ctx.say("odd did not copy these files:");
    for line in &kept {
        ctx.say(&format!("  {line}"));
    }
    if !ctx.dry_run {
        let to = set_aside(&files_dir, "not-copied")?;
        ctx.say(&format!("What came is in {}.", to.display()));
    }
    Ok(Exit::Failed)
}

/// The time of the last change of a file. None when there is no file.
fn modified(path: &Path) -> Option<SystemTime> {
    path.metadata().and_then(|m| m.modified()).ok()
}

/// Copies one file that came into the home directory. An error is the reason
/// why the old file stays. With `came`, a file that changed after that time
/// stays.
fn apply_file(ctx: &mut Ctx<'_>, from: &Path, to: &Path, came: Option<SystemTime>) -> Result<()> {
    if from.is_symlink() {
        bail!("it is a link, and its text did not come");
    }
    let Ok(text) = std::fs::read_to_string(from) else {
        bail!("it is not UTF-8 text");
    };
    let before = state::read_text(to)?;
    if before.as_ref() == Some(&text) {
        return Ok(());
    }
    if came.is_some() && modified(to) > came {
        bail!("it changed after the files came. Send them again to replace it");
    }
    if before.as_ref().is_some_and(|old| is_key(to, old)) {
        bail!("a private key is there already. Move that one first to use the one that came");
    }
    let step = Undo::RestoreFile {
        path: to.to_owned(),
        before,
        after_sha256: state::sha256_hex(text.as_bytes()),
    };
    state::record(ctx, NAME, step)?;
    let is_new = !to.exists();
    let ssh = ctx.home.join(".ssh");
    if to.starts_with(&ssh) {
        if !ssh.exists() {
            ctx.make_private_dir(&ssh)?;
        }
        ctx.write_private(to, &text)?;
    } else if is_private(from) {
        ctx.write_private(to, &text)?;
    } else {
        ctx.write_file(to, &text)?;
    }
    if is_new && !ctx.dry_run {
        let done = keep_run_mode(from, to);
        done.with_context(|| format!("could not set the mode of {}", to.display()))?;
    }
    Ok(())
}

/// Lets a new file run as a program when the one that came can. The other parts
/// of its mode stay.
fn keep_run_mode(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if from.metadata()?.permissions().mode() & 0o100 != 0 {
            let mode = to.metadata()?.permissions().mode();
            // Each user who can read the file can run it.
            let mode = mode | ((mode & 0o444) >> 2);
            std::fs::set_permissions(to, std::fs::Permissions::from_mode(mode))?;
        }
    }
    let _ = (from, to);
    Ok(())
}

/// True for a file with a private key. No record can hold its text.
fn is_key(path: &Path, text: &str) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    text.contains("PRIVATE KEY")
        || text.starts_with("PuTTY-User-Key-File")
        || (name.starts_with("id_") && !name.ends_with(".pub"))
}

/// True when other users cannot read the file. Windows has no such mode, and
/// the home directory is private there.
fn is_private(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o004 == 0)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::oddity::dispatch;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd", "carry"]
            .iter()
            .chain(args)
            .map(Into::into)
            .collect();
        dispatch(argv, &mut t.ctx(), &[&Carry])
    }

    fn host() -> TestCtx {
        let t = TestCtx::new(Os::Linux);
        t.runner.with_path(&["tailscale"]);
        t.runner.answer("tailscale", &[], Output::ok(""));
        t.runner.answer("tar", &[], Output::ok(""));
        // A fake archive has one line for each file: its path, `=`, its text.
        t.runner.effect("tar", |args| {
            let ["-xf", archive, "-C", dir] = args else {
                return;
            };
            for line in std::fs::read_to_string(archive).unwrap().lines() {
                let (path, text) = line.split_once('=').unwrap();
                put(&Path::new(dir).join(path), format!("{text}\n").as_bytes());
            }
        });
        for f in [
            ".gitconfig",
            ".gitconfig-work",
            ".zshrc",
            ".ssh/config",
            ".ssh/id_ed25519",
            "notes.txt",
        ] {
            let p = t.home().join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, f).unwrap();
        }
        t
    }

    fn tar_call(t: &TestCtx) -> Vec<String> {
        t.runner
            .calls()
            .into_iter()
            .find(|c| c[0] == "tar")
            .unwrap()
    }

    #[test]
    fn send_takes_the_default_files_that_exist() {
        let mut t = host();
        assert_eq!(odd(&mut t, &["send", "laptop"]), Exit::Done);
        let call = tar_call(&t);
        let files = &call[call.iter().position(|a| a == "-C").unwrap() + 2..];
        assert_eq!(
            files,
            [".ssh/config", ".gitconfig", ".gitconfig-work", ".zshrc"]
        );
    }

    #[test]
    fn send_never_takes_a_private_key_by_default() {
        let mut t = host();
        odd(&mut t, &["send", "laptop"]);
        assert!(!tar_call(&t).iter().any(|a| a.contains("id_ed25519")));
    }

    #[test]
    fn a_named_file_goes_when_the_person_names_it() {
        let mut t = host();
        let key = t
            .home()
            .join(".ssh/id_ed25519")
            .to_string_lossy()
            .into_owned();
        odd(&mut t, &["send", "laptop", &key]);
        let call = tar_call(&t);
        assert_eq!(call.last().unwrap(), ".ssh/id_ed25519");
    }

    #[test]
    fn a_file_outside_home_is_refused() {
        let mut t = host();
        let outside = t.dir.path().join("x.txt");
        std::fs::write(&outside, "x").unwrap();
        assert_eq!(
            odd(&mut t, &["send", "laptop", &outside.to_string_lossy()]),
            Exit::Failed
        );
        assert!(t.runner.calls().is_empty());
    }

    #[test]
    fn send_runs_tar_then_taildrop() {
        let mut t = host();
        odd(&mut t, &["send", "laptop"]);
        let calls = t.runner.calls();
        assert_eq!(calls[0][0], "tar");
        assert_eq!(calls[1][..3], ["tailscale", "file", "cp"]);
        assert_eq!(calls[1][4], "laptop:");
        assert!(calls[1][3].ends_with("odd-carry.tar"));
    }

    fn put(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn text(path: PathBuf) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    /// An archive that Taildrop put into the staging folder.
    fn came(t: &TestCtx, name: &str, files: &str) {
        put(&t.state_dir().join("carry").join(name), files.as_bytes());
    }

    fn received(t: &TestCtx) {
        came(t, TAR, ".ssh/config=Host new\n.gitconfig=[user]\n");
    }

    #[test]
    fn receive_lists_the_files() {
        let mut t = host();
        received(&t);
        assert_eq!(odd(&mut t, &["receive"]), Exit::Done);
        let out = t.output();
        assert!(
            out.contains(".ssh/config") && out.contains(".gitconfig"),
            "{out}"
        );
        assert!(out.contains("--apply"), "{out}");
        assert_eq!(
            std::fs::read_to_string(t.home().join(".gitconfig")).unwrap(),
            ".gitconfig"
        );
        assert!(
            t.runner
                .calls()
                .iter()
                .any(|c| c[0] == "tar" && c[1] == "-xf")
        );
    }

    #[test]
    fn apply_copies_and_undo_puts_back() {
        let mut t = host();
        received(&t);
        assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Done);
        assert_eq!(
            std::fs::read_to_string(t.home().join(".ssh/config")).unwrap(),
            "Host new\n"
        );
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert_eq!(
            std::fs::read_to_string(t.home().join(".ssh/config")).unwrap(),
            ".ssh/config"
        );
    }

    #[test]
    fn under_sudo_the_received_files_belong_to_the_person() {
        let mut t = host();
        received(&t);
        t.env.insert("SUDO_USER".into(), "ann".into());
        t.runner.answer("chown", &[], Output::ok(""));
        odd(&mut t, &["receive"]);
        let staging = t.state_dir().join("carry");
        let last = t.runner.calls().pop().unwrap();
        assert_eq!(last, ["chown", "-R", "ann", &staging.to_string_lossy()]);
    }

    #[test]
    fn a_dry_run_does_not_say_that_the_files_moved() {
        let mut t = host();
        received(&t);
        odd(&mut t, &["send", "laptop", "--dry-run"]);
        odd(&mut t, &["receive", "--apply", "--dry-run"]);
        let out = t.output();
        assert!(!out.contains("Sent to"), "{out}");
        assert!(!out.contains("are in your home directory"), "{out}");
    }

    #[test]
    fn receive_waits_for_the_files_with_no_lock() {
        // Another odd can make changes while receive waits for the network.
        let mut t = host();
        let _other = state::lock(&mut t.ctx());
        assert!(super::Carry.locks_later());
        odd(&mut t, &["send", "laptop"]);
        assert!(!t.output().contains("waits for it"), "{}", t.output());
    }

    #[test]
    fn a_dry_run_keeps_each_archive() {
        let mut t = host();
        received(&t);
        let old = t.state_dir().join("carry-out/odd-carry.tar");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, "tar").unwrap();
        odd(&mut t, &["receive", "--dry-run"]);
        odd(&mut t, &["send", "laptop", "--dry-run"]);
        assert!(t.state_dir().join("carry/odd-carry.tar").exists());
        assert!(old.exists());
    }

    #[test]
    fn a_file_that_is_not_copied_is_named_and_exits_1() {
        let mut t = host();
        received(&t);
        odd(&mut t, &["receive"]);
        let latin1 = b"# Caf\xe9\n";
        // One file that came, and one file of the person, are not UTF-8.
        std::fs::write(t.state_dir().join("carry/files/.profile"), latin1).unwrap();
        std::fs::write(t.home().join(".gitconfig"), latin1).unwrap();
        assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Failed);
        let out = t.output();
        assert!(!out.contains("are in your home directory"), "{out}");
        assert!(out.contains("  .profile: it is not UTF-8"), "{out}");
        assert!(out.contains("  .gitconfig: "), "{out}");
        // The other file is there.
        let config = t.home().join(".ssh/config");
        assert_eq!(std::fs::read_to_string(config).unwrap(), "Host new\n");
        odd(&mut t, &["--undo"]);
        assert_eq!(std::fs::read(t.home().join(".gitconfig")).unwrap(), latin1);
    }

    #[test]
    fn a_second_receive_does_not_apply_the_files_of_the_first() {
        let mut t = host();
        for unpacked_only in [false, true] {
            came(&t, TAR, ".zshrc=old");
            let first: &[&str] = match unpacked_only {
                true => &["receive"],
                false => &["receive", "--apply"],
            };
            assert_eq!(odd(&mut t, first), Exit::Done);
            put(&t.home().join(".zshrc"), b"newer work of the person\n");
            came(&t, TAR, ".gitconfig=new");
            assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Done);
            assert_eq!(text(t.home().join(".zshrc")), "newer work of the person\n");
            assert_eq!(text(t.home().join(".gitconfig")), "new\n");
        }
        // The files that the person did not apply are not lost.
        let earlier = t.state_dir().join("carry/earlier/.zshrc");
        assert_eq!(text(earlier), "old\n");
    }

    #[test]
    fn files_that_wait_do_not_go_over_a_newer_file() {
        let mut t = host();
        received(&t);
        odd(&mut t, &["receive"]);
        let config = t.home().join(".gitconfig");
        put(&config, b"mine\n");
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        let file = std::fs::File::options().write(true).open(&config).unwrap();
        file.set_modified(later).unwrap();
        assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Failed);
        assert_eq!(text(config), "mine\n");
        assert_eq!(text(t.home().join(".ssh/config")), "Host new\n");
        assert!(t.output().contains("changed after the files came"));
        let left = t.state_dir().join("carry/not-copied/.gitconfig");
        assert_eq!(text(left), "[user]\n");
    }

    #[test]
    fn the_newest_archive_wins() {
        let mut t = host();
        for n in ["", " (2)", " (10)", " (1)"] {
            came(&t, &format!("odd-carry{n}.tar"), &format!(".zshrc=n{n}"));
        }
        assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Done);
        assert_eq!(text(t.home().join(".zshrc")), "n (10)\n");
        assert!(!t.state_dir().join("carry/files").exists());
    }

    #[test]
    fn apply_after_a_receive_does_not_wait_again() {
        let mut t = host();
        let waits = |t: &TestCtx| {
            let calls = t.runner.calls();
            calls
                .iter()
                .filter(|c| c.contains(&"--wait".into()))
                .count()
        };
        came(&t, TAR, ".zshrc=new");
        odd(&mut t, &["receive"]);
        assert_eq!(waits(&t), 1);
        assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Done);
        assert_eq!(waits(&t), 1);
        assert_eq!(text(t.home().join(".zshrc")), "new\n");
        // Nothing is left, so the next one waits for new files.
        odd(&mut t, &["receive", "--apply"]);
        assert_eq!(waits(&t), 2);
    }

    #[test]
    fn a_damaged_archive_does_not_block_the_good_ones() {
        let mut t = host();
        let bad = t.state_dir().join("carry/odd-carry.tar");
        let args = ["-xf", &bad.to_string_lossy()];
        t.runner.answer("tar", &args, Output::fail(1, "truncated"));
        came(&t, TAR, ".zshrc=cut");
        assert_eq!(odd(&mut t, &["receive"]), Exit::Failed);
        assert!(t.output().contains("truncated"), "{}", t.output());
        came(&t, TAR, ".profile=cut");
        came(&t, "odd-carry (1).tar", ".gitconfig=good");
        assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Done);
        assert_eq!(text(t.home().join(".gitconfig")), "good\n");
        assert!(!t.home().join(".profile").exists());
        // The person can still look at each damaged archive.
        let dir = t.state_dir().join("carry");
        assert_eq!(text(dir.join("odd-carry.tar.bad")), ".zshrc=cut");
        assert_eq!(text(dir.join("odd-carry.tar.bad-1")), ".profile=cut");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_goes_with_its_text_and_its_own_name() {
        let mut t = host();
        put(&t.home().join("dotfiles/profile"), b"x");
        let link = t.home().join(".profile");
        std::os::unix::fs::symlink("dotfiles/profile", &link).unwrap();
        odd(&mut t, &["send", "laptop", &link.to_string_lossy()]);
        let call = tar_call(&t);
        assert_eq!(call[1], "-chf");
        assert_eq!(call.last().unwrap(), ".profile");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_came_with_no_text_is_not_copied() {
        let mut t = host();
        received(&t);
        odd(&mut t, &["receive"]);
        let link = t.state_dir().join("carry/files/.profile");
        std::os::unix::fs::symlink(t.home().join("notes.txt"), link).unwrap();
        assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Failed);
        assert!(!t.home().join(".profile").exists());
        assert!(t.output().contains("it is a link"), "{}", t.output());
    }

    #[test]
    fn the_metadata_files_of_macos_do_not_travel() {
        let mut t = host();
        t.os = Os::MacOs;
        t.runner.answer("/usr/bin/tar", &[], Output::ok(""));
        assert_eq!(odd(&mut t, &["send", "laptop"]), Exit::Done);
        let call = t.runner.calls().remove(0);
        assert_eq!(call[..3], ["/usr/bin/tar", "--no-mac-metadata", "-chf"]);

        let mut t = host();
        came(&t, TAR, ".zshrc=new\n._.zshrc=meta");
        assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Done);
        assert!(!t.output().contains("._"), "{}", t.output());
        assert!(!t.home().join("._.zshrc").exists());
    }

    #[test]
    fn a_newer_file_with_the_same_text_is_done() {
        let mut t = host();
        came(&t, TAR, ".zshrc=same");
        odd(&mut t, &["receive"]);
        let to = t.home().join(".zshrc");
        put(&to, b"same\n");
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        let file = std::fs::File::options().write(true).open(&to).unwrap();
        file.set_modified(later).unwrap();
        assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Done);
    }

    #[test]
    fn the_other_files_of_taildrop_are_named() {
        let mut t = host();
        came(&t, "holiday.jpg", "jpg");
        odd(&mut t, &["receive"]);
        let photo = t.state_dir().join("carry/holiday.jpg");
        assert!(photo.exists());
        let out = t.output();
        assert!(out.contains(&*photo.to_string_lossy()), "{out}");
    }

    #[test]
    fn macos_and_windows_take_the_archive_from_downloads() {
        for os in [Os::MacOs, Os::Windows] {
            let mut t = host();
            t.os = os;
            assert_eq!(odd(&mut t, &["receive"]), Exit::Failed);
            assert!(t.output().contains("Downloads"), "{}", t.output());

            let tar = t.home().join("Downloads/odd-carry.tar");
            put(&tar, b".zshrc=new");
            assert_eq!(odd(&mut t, &["receive", "--dry-run"]), Exit::Done);
            t.ask.push("n");
            assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Failed);
            assert!(tar.exists());
            assert_eq!(text(t.home().join(".zshrc")), ".zshrc");

            t.ask.push("y");
            assert_eq!(odd(&mut t, &["receive"]), Exit::Done);
            assert!(!tar.exists());
            assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Done);
            assert_eq!(text(t.home().join(".zshrc")), "new\n");
            // It never waits, because no file comes to the inbox.
            assert!(!t.runner.calls().concat().contains(&"--wait".into()));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_received_file_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: PathBuf| p.metadata().unwrap().permissions().mode() & 0o777;
        let mut t = host();
        std::fs::remove_dir_all(t.home().join(".ssh")).unwrap();
        came(&t, TAR, ".ssh/id_new=k\n.netrc=k\n.vimrc=v");
        odd(&mut t, &["receive"]);
        let files = t.state_dir().join("carry/files");
        assert_eq!(mode(t.state_dir().join("carry")), 0o700);
        let private = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(files.join(".netrc"), private).unwrap();
        assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Done);
        assert_eq!(mode(t.home().join(".ssh")), 0o700);
        assert_eq!(mode(t.home().join(".ssh/id_new")), 0o600);
        assert_eq!(mode(t.home().join(".netrc")), 0o600);
        assert_ne!(mode(t.home().join(".vimrc")) & 0o044, 0);
        odd(&mut t, &["send", "laptop"]);
        assert_eq!(mode(t.state_dir().join("carry-out")), 0o700);
    }

    #[test]
    fn a_tar_that_fails_leaves_no_archive() {
        let mut t = host();
        t.runner.answer("tar", &[], Output::fail(1, "disk full"));
        let tar = t.state_dir().join("carry-out").join(TAR);
        let half = tar.clone();
        t.runner.effect("tar", move |_| put(&half, b"half"));
        assert_eq!(odd(&mut t, &["send", "laptop"]), Exit::Failed);
        assert!(!tar.exists());
    }

    #[test]
    fn a_private_key_that_is_there_stays_and_is_not_in_the_record() {
        let mut t = host();
        let named = t.home().join("server.pem");
        put(&named, b"-----BEGIN PRIVATE KEY-----\nold\n");
        came(&t, TAR, "server.pem=new\n.ssh/id_ed25519=new\n.zshrc=new");
        assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Failed);
        assert!(text(named).contains("old"));
        assert_eq!(text(t.home().join(".ssh/id_ed25519")), ".ssh/id_ed25519");
        assert_eq!(text(t.home().join(".zshrc")), "new\n");
        let record = text(t.state_dir().join("carry.json"));
        assert!(!record.contains("PRIVATE") && !record.contains("id_ed25519"));
        let new = t.state_dir().join("carry/not-copied/.ssh/id_ed25519");
        assert_eq!(text(new), "new\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_came_can_run() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
        let mut t = host();
        came(&t, TAR, "bin/tool=#!/bin/sh\nnotes.txt=new\n");
        t.runner.effect("tar", |args| {
            let tool = Path::new(args.last().unwrap()).join("bin/tool");
            if tool.exists() {
                std::fs::set_permissions(tool, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        });
        let notes = t.home().join("notes.txt");
        let before = mode(&notes);
        assert_eq!(odd(&mut t, &["receive", "--apply"]), Exit::Done);
        assert_eq!(mode(&t.home().join("bin/tool")) & 0o100, 0o100);
        // A file that was there keeps its own mode.
        assert_eq!(mode(&notes), before);
    }
}
