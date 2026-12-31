//! `odd git`: a commit name and email for each folder, and signed commits.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Arg, ArgAction, ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::{self, Undo};

const NAME: &str = "git";

/// `odd git`.
pub struct Git;

impl Oddity for Git {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Set the commit name and email for each folder, and sign commits with the SSH key."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.subcommand(
            Command::new("add")
                .about("Use a name and an email for each repository under a folder")
                .arg(
                    Arg::new("folder")
                        .required(true)
                        .help("The folder of the repositories"),
                )
                .arg(
                    Arg::new("name")
                        .long("name")
                        .required(true)
                        .help("The commit name"),
                )
                .arg(
                    Arg::new("email")
                        .long("email")
                        .required(true)
                        .help("The commit email"),
                )
                .arg(
                    Arg::new("sign")
                        .long("sign")
                        .action(ArgAction::SetTrue)
                        .help("Sign commits and tags with the SSH key of odd ssh"),
                ),
        )
        .subcommand(Command::new("list").about("List each folder with its name and email"))
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        match m.subcommand() {
            Some(("add", a)) => {
                let get = |k: &str| a.get_one::<String>(k).cloned().unwrap_or_default();
                add(
                    ctx,
                    &get("folder"),
                    &get("name"),
                    &get("email"),
                    a.get_flag("sign"),
                )?;
                Ok(Exit::Done)
            }
            Some(("list", _)) => {
                list(ctx);
                Ok(Exit::Done)
            }
            _ => {
                ctx.say("Give a command: odd git add <folder> --name <name> --email <email>, or odd git list.");
                Ok(Exit::Usage)
            }
        }
    }
}

/// The folder as git matches it: full, with its links resolved, with
/// forward slashes, and with a final `/`, so it matches each repository
/// under it. Also gives the last part of the folder.
pub fn full_folder(folder: &str) -> Result<(String, String)> {
    let path = std::fs::canonicalize(folder)
        .with_context(|| format!("the folder {folder} does not exist"))?;
    let last = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "folder".into());
    let Some(path) = path.to_str() else {
        bail!("the name of the folder {folder} is not UTF-8 text");
    };
    let mut s = git_path(path, cfg!(windows));
    if !s.ends_with('/') {
        s.push('/');
    }
    Ok((s, last))
}

/// A full path as git writes it. git takes forward slashes on Windows too, and
/// does not know the long form `\\?\` of a path. On the other systems, a `\` is
/// a character of a name. `windows` follows the computer, and not a test.
fn git_path(path: &str, windows: bool) -> String {
    if !windows {
        return path.to_owned();
    }
    let short = match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(path).to_owned(),
    };
    short.replace('\\', "/")
}

/// A value in double quotes, as git reads it.
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The text of a value that [`quote`] wrote. The outer quotes can be gone.
fn unquote(s: &str) -> String {
    let inner = s.strip_prefix('"').and_then(|s| s.strip_suffix('"'));
    unescape(inner.unwrap_or(s))
}

/// Takes out each `\` that makes the next character plain.
fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        out.extend(if c == '\\' { chars.next() } else { Some(c) });
    }
    out
}

/// The include of one folder in the block of odd.
struct Include {
    /// `gitdir` or `gitdir/i`.
    kind: String,
    folder: String,
    profile: String,
}

impl Include {
    /// git reads the folder as a pattern, so a `\` goes before each special
    /// character. Then the pattern goes in double quotes.
    fn lines(&self) -> String {
        let mut pattern = String::new();
        for c in self.folder.chars() {
            if r"\*?[".contains(c) {
                pattern.push('\\');
            }
            pattern.push(c);
        }
        let condition = quote(&format!("{}:{pattern}", self.kind));
        format!("[includeIf {condition}]\n\tpath = {}", quote(&self.profile))
    }
}

fn slashes(p: &std::path::Path) -> String {
    git_path(&p.to_string_lossy(), cfg!(windows))
}

/// Writes a whole file and records how to put back the text before it.
fn write_recorded(ctx: &mut Ctx<'_>, path: &std::path::Path, text: &str) -> Result<()> {
    let before = state::read_text(path)?;
    if before.as_deref() == Some(text) {
        return Ok(());
    }
    let step = Undo::RestoreFile {
        path: path.to_owned(),
        before,
        after_sha256: state::sha256_hex(text.as_bytes()),
    };
    state::record(ctx, NAME, step)?;
    ctx.write_file(path, text)
}

fn add(ctx: &mut Ctx<'_>, folder: &str, name: &str, email: &str, sign: bool) -> Result<()> {
    let os = ctx.host.os;
    let (folder, last) = full_folder(folder)?;
    if [&folder, name, email]
        .iter()
        .any(|t| t.contains(char::is_control))
    {
        bail!("the folder, the name and the email cannot have a line break or a tab");
    }
    let safe: String = last
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    // Before the first write, so a file that odd cannot read stops it here.
    let config = ctx.home.join(".gitconfig");
    let mut entries = includes(&state::read_text(&config)?.unwrap_or_default());
    let own = entries.iter().find(|e| e.folder == folder);
    let own = own.map(|e| e.profile.clone());
    entries.retain(|e| e.folder != folder);
    // macOS and Windows see Code and code as one file.
    let used = |profile: &str| {
        entries
            .iter()
            .any(|e| e.profile.eq_ignore_ascii_case(profile))
    };
    // An older odd could give one file to two folders. A file that no folder
    // uses belongs to the person.
    let profile = match own.filter(|p| !used(p)) {
        Some(profile) => PathBuf::from(profile),
        None => (1..)
            .map(|n| match n {
                1 => format!(".gitconfig-{safe}"),
                _ => format!(".gitconfig-{safe}-{n}"),
            })
            .map(|file| ctx.home.join(file))
            .find(|p| !used(&slashes(p)) && p.symlink_metadata().is_err())
            .context("no free name for the file of this folder")?,
    };

    let mut text = format!(
        "[user]\n\tname = {}\n\temail = {}\n",
        quote(name),
        quote(email)
    );
    if sign {
        let public = ctx.home.join(".ssh").join("id_ed25519.pub");
        let Ok(key) = std::fs::read_to_string(&public) else {
            ctx.say("--sign needs the key of odd ssh. Run odd ssh --out first.");
            bail!("no public key at {}", public.display());
        };
        let signers = ctx.home.join(".ssh").join("allowed_signers");
        text.push_str(&format!(
            "\tsigningkey = {}\n[gpg]\n\tformat = ssh\n[gpg \"ssh\"]\n\tallowedSignersFile = {}\n[commit]\n\tgpgsign = true\n[tag]\n\tgpgsign = true\n",
            quote(&slashes(&public)),
            quote(&slashes(&signers)),
        ));
        let line = format!("{email} namespaces=\"git\" {}", key.trim());
        let old = state::read_text(&signers)?.unwrap_or_default();
        if !old.lines().any(|l| l.trim() == line) {
            let mut new = old.clone();
            if !new.is_empty() && !new.ends_with('\n') {
                new.push('\n');
            }
            new.push_str(&line);
            new.push('\n');
            write_recorded(ctx, &signers, &new)?;
        }
    }
    write_recorded(ctx, &profile, &text)?;

    // Linux has case-sensitive paths. macOS and Windows do not.
    let kind = if os == Os::Linux {
        "gitdir"
    } else {
        "gitdir/i"
    };
    entries.push(Include {
        kind: kind.into(),
        folder: folder.clone(),
        profile: slashes(&profile),
    });
    let body: Vec<String> = entries.iter().map(Include::lines).collect();
    state::upsert_block(ctx, NAME, &config, NAME, &body.join("\n"), &|_: &str| false)?;
    ctx.done(&format!(
        "Each repository under {folder} commits as {name} <{email}>."
    ));
    Ok(())
}

/// The includes in the block of odd. Version 2026.12.1 and older wrote a
/// folder with no `\`, and this reads such a folder too.
fn includes(config: &str) -> Vec<Include> {
    let Some(body) = crate::block::body(config, NAME, "#") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut condition = None;
    for line in body.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("[includeIf \"") {
            condition = rest.strip_suffix("\"]").map(unescape);
        } else if let Some(path) = line.strip_prefix("path = ")
            && let Some(c) = condition.take()
            && let Some((kind, pattern)) = c.split_once(':')
        {
            out.push(Include {
                kind: kind.to_owned(),
                folder: unescape(pattern),
                profile: unquote(path),
            });
        }
    }
    out
}

fn value(text: &str, key: &str) -> String {
    text.lines()
        .find_map(|l| l.trim().strip_prefix(&format!("{key} = ")).map(unquote))
        .unwrap_or_default()
}

fn list(ctx: &mut Ctx<'_>) {
    let config = std::fs::read_to_string(ctx.home.join(".gitconfig")).unwrap_or_default();
    let entries = includes(&config);
    if entries.is_empty() {
        ctx.say("odd git has no folder yet.");
    }
    for entry in entries {
        let text = std::fs::read_to_string(&entry.profile).unwrap_or_default();
        ctx.say(&format!(
            "{}  {} <{}>",
            entry.folder,
            value(&text, "name"),
            value(&text, "email")
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::oddity::dispatch;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd", "git"].iter().chain(args).map(Into::into).collect();
        dispatch(argv, &mut t.ctx(), &[&Git])
    }

    fn folder(t: &TestCtx, name: &str) -> String {
        let p = t.dir.path().join(name);
        std::fs::create_dir_all(&p).unwrap();
        p.to_string_lossy().into_owned()
    }

    fn read(t: &TestCtx, name: &str) -> String {
        std::fs::read_to_string(t.home().join(name)).unwrap()
    }

    #[test]
    fn add_writes_the_profile_and_the_include() {
        let mut t = TestCtx::new(Os::MacOs);
        let work = folder(&t, "work");
        assert_eq!(
            odd(
                &mut t,
                &["add", &work, "--name", "Ann", "--email", "ann@work.example"]
            ),
            Exit::Done
        );
        let profile = read(&t, ".gitconfig-work");
        assert!(
            profile.contains("name = \"Ann\"") && profile.contains("email = \"ann@work.example\""),
            "{profile}"
        );
        let config = read(&t, ".gitconfig");
        let (canon, _) = full_folder(&work).unwrap();
        assert!(
            config.contains(&format!("[includeIf \"gitdir/i:{canon}\"]")),
            "{config}"
        );
        assert!(canon.ends_with('/'));
    }

    #[test]
    fn a_dry_run_writes_nothing_and_does_not_say_that_it_did() {
        let mut t = TestCtx::new(Os::Linux);
        let a = folder(&t, "a");
        let args = ["add", &a, "--name", "A", "--email", "a@x", "--dry-run"];
        assert_eq!(odd(&mut t, &args), Exit::Done);
        assert!(!t.home().join(".gitconfig-a").exists());
        assert!(!t.output().contains("commits as"), "{}", t.output());
    }

    #[test]
    fn a_second_folder_joins_the_block() {
        let mut t = TestCtx::new(Os::MacOs);
        let (a, b) = (folder(&t, "a"), folder(&t, "b"));
        odd(&mut t, &["add", &a, "--name", "A", "--email", "a@x"]);
        odd(&mut t, &["add", &b, "--name", "B", "--email", "b@x"]);
        let config = read(&t, ".gitconfig");
        assert_eq!(config.matches(">>> odd git >>>").count(), 1);
        assert_eq!(config.matches("[includeIf").count(), 2, "{config}");
    }

    #[test]
    fn the_same_folder_twice_writes_one_include() {
        let mut t = TestCtx::new(Os::MacOs);
        let a = folder(&t, "a");
        odd(&mut t, &["add", &a, "--name", "A", "--email", "a@x"]);
        odd(&mut t, &["add", &a, "--name", "A2", "--email", "a2@x"]);
        assert_eq!(read(&t, ".gitconfig").matches("[includeIf").count(), 1);
        assert!(read(&t, ".gitconfig-a").contains("A2"));
    }

    fn add_code(t: &mut TestCtx, parent: &str, name: &str, email: &str) {
        let f = folder(t, &format!("{parent}/{name}"));
        let args = ["add", &f, "--name", "Ann", "--email", email];
        assert_eq!(odd(t, &args), Exit::Done);
    }

    /// Checks the email that each of the two folders has.
    fn check_code(t: &mut TestCtx, first: &str, second: &str) {
        t.out.clear();
        odd(t, &["list"]);
        let out = t.output();
        for line in [
            format!("personal/{first}/  Ann <home@x>"),
            format!("office/{second}/  Ann <office@x>"),
        ] {
            assert!(out.contains(&line), "{out}");
        }
    }

    #[test]
    fn two_folders_with_the_same_last_name_keep_their_own_email() {
        let mut t = TestCtx::new(Os::Linux);
        add_code(&mut t, "personal", "code", "old@x");
        add_code(&mut t, "office", "code", "office@x");
        add_code(&mut t, "personal", "code", "home@x");
        check_code(&mut t, "code", "code");
        assert!(read(&t, ".gitconfig-code-2").contains("office@x"));
        assert!(!t.home().join(".gitconfig-code-3").exists());
    }

    #[test]
    fn two_names_that_differ_only_in_letter_case_have_two_files() {
        let mut t = TestCtx::new(Os::MacOs);
        add_code(&mut t, "personal", "Code", "home@x");
        add_code(&mut t, "office", "code", "office@x");
        check_code(&mut t, "Code", "code");
        assert!(t.home().join(".gitconfig-code-2").exists());
    }

    #[test]
    fn a_file_that_an_older_odd_gave_to_two_folders_splits() {
        let mut t = TestCtx::new(Os::Linux);
        add_code(&mut t, "personal", "code", "home@x");
        let office = folder(&t, "office/code");
        let config = read(&t, ".gitconfig");
        let mut both = includes(&config);
        both.push(Include {
            kind: "gitdir".into(),
            folder: full_folder(&office).unwrap().0,
            profile: both[0].profile.clone(),
        });
        let body: Vec<String> = both.iter().map(Include::lines).collect();
        let text = crate::block::upsert(&config, NAME, &body.join("\n"), "#");
        std::fs::write(t.home().join(".gitconfig"), text).unwrap();
        add_code(&mut t, "office", "code", "office@x");
        check_code(&mut t, "code", "code");
    }

    #[test]
    fn add_keeps_a_profile_file_that_the_person_wrote() {
        let mut t = TestCtx::new(Os::Linux);
        std::fs::create_dir_all(t.home()).unwrap();
        std::fs::write(t.home().join(".gitconfig-code"), "mine\n").unwrap();
        add_code(&mut t, "office", "code", "office@x");
        assert_eq!(read(&t, ".gitconfig-code"), "mine\n");
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert_eq!(read(&t, ".gitconfig-code"), "mine\n");
        assert!(!t.home().join(".gitconfig-code-2").exists());
    }

    #[test]
    fn a_gitconfig_that_is_not_utf8_stops_before_the_first_write() {
        let mut t = TestCtx::new(Os::Linux);
        let a = folder(&t, "a");
        std::fs::create_dir_all(t.home()).unwrap();
        std::fs::write(t.home().join(".gitconfig"), b"# Jos\xe9\n").unwrap();
        let args = ["add", &a, "--name", "A", "--email", "a@x"];
        assert_eq!(odd(&mut t, &args), Exit::Failed);
        assert!(!t.home().join(".gitconfig-a").exists());
    }

    #[test]
    fn a_value_with_a_quote_is_escaped() {
        let mut t = TestCtx::new(Os::Linux);
        let a = folder(&t, "a");
        odd(
            &mut t,
            &["add", &a, "--name", r#"Ann "the" O\Neil"#, "--email", "a@x"],
        );
        assert!(read(&t, ".gitconfig-a").contains(r#"name = "Ann \"the\" O\\Neil""#));
    }

    #[test]
    fn git_path_writes_a_share_and_a_drive_of_windows() {
        assert_eq!(git_path(r"\\?\UNC\nas\work", true), "//nas/work");
        assert_eq!(git_path(r"\\?\C:\a b", true), "C:/a b");
        assert_eq!(git_path(r"C:\a", true), "C:/a");
        assert_eq!(git_path(r"/a\b", false), r"/a\b");
    }

    #[test]
    fn a_folder_with_special_characters_is_plain_text_for_git() {
        for (folder, pattern) in [
            (r#"/a"b/"#, r#"/a\"b/"#),
            ("/w[1]/", r"/w\\[1]/"),
            ("/c*?/", r"/c\\*\\?/"),
            (r"/d\e/", r"/d\\\\e/"),
        ] {
            let include = Include {
                kind: "gitdir".into(),
                folder: folder.into(),
                profile: r#"/h/"p"#.into(),
            };
            let lines = include.lines();
            assert_eq!(
                lines,
                format!("[includeIf \"gitdir:{pattern}\"]\n\tpath = \"/h/\\\"p\"")
            );
            let back = &includes(&crate::block::upsert("", NAME, &lines, "#"))[0];
            assert_eq!((&*back.folder, &*back.profile), (folder, r#"/h/"p"#));
        }
    }

    #[test]
    fn list_shows_a_quote_in_a_name() {
        let mut t = TestCtx::new(Os::Linux);
        let a = folder(&t, "a");
        let name = r#"Ann "A" \"#;
        odd(&mut t, &["add", &a, "--name", name, "--email", "a@x"]);
        t.out.clear();
        odd(&mut t, &["list"]);
        assert!(t.output().contains(&format!("{name} <a@x>")));
    }

    #[test]
    fn a_folder_of_an_older_odd_is_the_same_folder() {
        let old = "[includeIf \"gitdir:/x/w[1]/\"]\n\tpath = \"/h/p\"";
        let read = |body: &str| includes(&crate::block::upsert("", NAME, body, "#"));
        let entry = &read(old)[0];
        assert_eq!(entry.folder, "/x/w[1]/");
        assert!(
            entry.lines().contains(r"gitdir:/x/w\\[1]/"),
            "{}",
            entry.lines()
        );
        assert_eq!(read(&entry.lines())[0].folder, "/x/w[1]/");
    }

    #[test]
    fn a_line_break_is_refused() {
        let mut t = TestCtx::new(Os::Linux);
        let a = folder(&t, "a");
        let args = ["add", &a, "--name", "A\nB", "--email", "a@x"];
        assert_eq!(odd(&mut t, &args), Exit::Failed);
        assert!(!t.home().join(".gitconfig-a").exists());
    }

    #[test]
    fn a_missing_folder_fails() {
        let mut t = TestCtx::new(Os::Linux);
        let missing = t.dir.path().join("nope").to_string_lossy().into_owned();
        assert_eq!(
            odd(&mut t, &["add", &missing, "--name", "A", "--email", "a@x"]),
            Exit::Failed
        );
    }

    #[test]
    fn sign_needs_a_public_key() {
        let mut t = TestCtx::new(Os::Linux);
        let a = folder(&t, "a");
        assert_eq!(
            odd(
                &mut t,
                &["add", &a, "--name", "A", "--email", "a@x", "--sign"]
            ),
            Exit::Failed
        );
        assert!(t.output().contains("odd ssh --out"), "{}", t.output());
    }

    #[test]
    fn sign_adds_the_allowed_signer() {
        let mut t = TestCtx::new(Os::Linux);
        let a = folder(&t, "a");
        std::fs::create_dir_all(t.home().join(".ssh")).unwrap();
        std::fs::write(
            t.home().join(".ssh/id_ed25519.pub"),
            "ssh-ed25519 AAAA me\n",
        )
        .unwrap();
        odd(
            &mut t,
            &["add", &a, "--name", "A", "--email", "a@x", "--sign"],
        );
        let profile = read(&t, ".gitconfig-a");
        assert!(
            profile.contains("format = ssh") && profile.contains("gpgsign = true"),
            "{profile}"
        );
        assert_eq!(
            read(&t, ".ssh/allowed_signers"),
            "a@x namespaces=\"git\" ssh-ed25519 AAAA me\n"
        );
    }

    #[test]
    fn signers_that_are_not_utf8_stop_before_the_first_write() {
        let mut t = TestCtx::new(Os::Linux);
        let a = folder(&t, "a");
        let ssh = t.home().join(".ssh");
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::write(ssh.join("id_ed25519.pub"), "ssh-ed25519 AAAA me\n").unwrap();
        let old = b"# Jos\xe9\njose@x ssh-ed25519 BBBB\n";
        std::fs::write(ssh.join("allowed_signers"), old).unwrap();
        let args = ["add", &a, "--name", "A", "--email", "a@x", "--sign"];
        assert_eq!(odd(&mut t, &args), Exit::Failed);
        assert_eq!(std::fs::read(ssh.join("allowed_signers")).unwrap(), old);
        assert!(!t.home().join(".gitconfig-a").exists());
    }

    #[test]
    fn linux_uses_gitdir_and_others_gitdir_i() {
        let mut t = TestCtx::new(Os::Linux);
        let a = folder(&t, "a");
        odd(&mut t, &["add", &a, "--name", "A", "--email", "a@x"]);
        assert!(read(&t, ".gitconfig").contains("\"gitdir:"));
    }

    #[test]
    fn list_shows_each_folder() {
        let mut t = TestCtx::new(Os::Linux);
        let a = folder(&t, "a");
        odd(&mut t, &["add", &a, "--name", "Ann", "--email", "a@x"]);
        t.out.clear();
        odd(&mut t, &["list"]);
        assert!(t.output().contains("Ann <a@x>"), "{}", t.output());
    }

    #[test]
    fn undo_removes_the_block_and_the_file() {
        let mut t = TestCtx::new(Os::Linux);
        let a = folder(&t, "a");
        odd(&mut t, &["add", &a, "--name", "A", "--email", "a@x"]);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert!(!t.home().join(".gitconfig").exists());
        assert!(!t.home().join(".gitconfig-a").exists());
    }
}
