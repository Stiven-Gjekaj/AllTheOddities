//! `odd font`: install a font for the user only, with no administrator.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use clap::{Arg, ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::{self, Undo};

const NAME: &str = "font";
const FONTS_KEY: &str = r"HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts";
const NERD: &str = "https://github.com/ryanoasis/nerd-fonts/releases/latest/download";

/// `odd font`.
pub struct Font;

impl Oddity for Font {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Install a font for the user only: a file, a folder, an archive, or a Nerd Font by name."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.arg(
            Arg::new("font")
                .help("A .ttf or .otf file, a folder, a .zip or .tar.xz, or a Nerd Font name such as JetBrainsMono"),
        )
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        // Not required for clap, so `odd font --undo` parses.
        let Some(arg) = m.get_one::<String>("font").cloned() else {
            ctx.say("Give a font: a file, a folder, an archive, or a Nerd Font name.");
            return Ok(Exit::Usage);
        };
        let work = ctx.state_dir.join("font-work");
        // A run that stopped before its end leaves its fonts there.
        if !ctx.dry_run && work.exists() {
            ctx.remove_dir(&work)?;
        }
        let result = install(ctx, &arg, &work);
        if !ctx.dry_run {
            let _ = std::fs::remove_dir_all(&work);
        }
        result.map(|()| Exit::Done)
    }
}

fn is_font(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("otf"))
}

fn is_archive(p: &str) -> bool {
    let l = p.to_lowercase();
    l.ends_with(".zip") || l.ends_with(".tar.xz") || l.ends_with(".tar.gz") || l.ends_with(".tgz")
}

fn fonts_in(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        // A zip from macOS has a `._` file for each file. It is not a font.
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        if name.starts_with("._") || name == "__MACOSX" {
            continue;
        }
        if p.is_dir() {
            fonts_in(&p, out);
        } else if is_font(&p) {
            out.push(p);
        }
    }
}

/// The folder of the fonts of the user.
fn fonts_dir(ctx: &Ctx<'_>) -> PathBuf {
    match ctx.host.os {
        Os::MacOs => ctx.home.join("Library").join("Fonts"),
        Os::Linux => ctx.home.join(".local").join("share").join("fonts"),
        Os::Windows => ctx
            .env
            .get("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| ctx.home.join("AppData").join("Local"))
            .join("Microsoft")
            .join("Windows")
            .join("Fonts"),
    }
}

fn unpack(ctx: &mut Ctx<'_>, archive: &Path, work: &Path) -> Result<PathBuf> {
    let dest = work.join("unpacked");
    ctx.make_dir(&dest)?;
    let (a, d) = (
        archive.to_string_lossy().into_owned(),
        dest.to_string_lossy().into_owned(),
    );
    // The tar of macOS and Windows reads a zip too. GNU tar does not.
    let zip = ctx.host.os == Os::Linux && a.to_lowercase().ends_with(".zip");
    if zip && !ctx.runner.on_path("unzip") {
        bail!("odd needs unzip for {a}. Install the package unzip, and run odd again");
    }
    let (program, args) = match zip {
        true => ("unzip", vec!["-q", "-o", &a, "-d", &d]),
        false => ("tar", vec!["-xf", &a, "-C", &d]),
    };
    let out = ctx.change(program, &args)?;
    if !out.success() {
        bail!("{program} could not unpack {a}: {}", out.reason());
    }
    Ok(dest)
}

/// The steps for an archive in dry-run. Its fonts have no names before `tar`
/// unpacks it.
fn would_unpack(ctx: &mut Ctx<'_>, archive: &Path, work: &Path) -> Result<()> {
    unpack(ctx, archive, work)?;
    let dir = fonts_dir(ctx);
    ctx.say(&format!("would copy each font to: {}", dir.display()));
    Ok(())
}

fn install(ctx: &mut Ctx<'_>, arg: &str, work: &Path) -> Result<()> {
    let nerd_name = !arg.contains(['/', '\\', '.']) && !Path::new(arg).exists();
    let source: PathBuf = if nerd_name {
        let file = if ctx.host.os == Os::Linux {
            format!("{arg}.tar.xz")
        } else {
            format!("{arg}.zip")
        };
        let url = format!("{NERD}/{file}");
        if ctx.dry_run {
            ctx.say(&format!("would download: {url}"));
            return would_unpack(ctx, &work.join(&file), work);
        }
        ctx.say(&format!("Downloading {url}"));
        let bytes = ctx.http.get_bytes(&url)?;
        let archive = work.join(&file);
        ctx.make_dir(work)?;
        std::fs::write(&archive, bytes)?;
        unpack(ctx, &archive, work)?
    } else if is_archive(arg) {
        if ctx.dry_run {
            return would_unpack(ctx, Path::new(arg), work);
        }
        unpack(ctx, Path::new(arg), work)?
    } else {
        PathBuf::from(arg)
    };
    let mut fonts = Vec::new();
    if source.is_dir() {
        fonts_in(&source, &mut fonts);
    } else if is_font(&source) {
        fonts.push(source.clone());
    }
    if fonts.is_empty() {
        bail!("{arg} has no .ttf or .otf file");
    }
    let dir = fonts_dir(ctx);
    let mut added = 0;
    // The files that Windows shows as fonts. Another program can give the
    // value another name, so the path tells.
    let registered: Vec<String> = match ctx.host.os {
        Os::Windows => crate::winreg::values(ctx, FONTS_KEY)?
            .into_iter()
            .map(|(_, _, file)| file.to_lowercase())
            .collect(),
        _ => Vec::new(),
    };
    for font in &fonts {
        let Some(name) = font.file_name() else {
            continue;
        };
        let dest = dir.join(name);
        let register = ctx.host.os == Os::Windows
            && !registered.contains(&dest.to_string_lossy().to_lowercase());
        if dest.exists() && !register {
            continue;
        }
        if !dest.exists() {
            let bytes = std::fs::read(font)?;
            let step = Undo::RestoreFile {
                path: dest.clone(),
                before: None,
                after_sha256: state::sha256_hex(&bytes),
            };
            state::record(ctx, NAME, step)?;
            ctx.copy_file(font, &dest)?;
        }
        if register {
            let stem = font
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let value = format!("{stem} (TrueType)");
            let file = dest.to_string_lossy();
            crate::winreg::set(ctx, NAME, FONTS_KEY, &value, "REG_SZ", &file)?;
        }
        added += 1;
    }
    if ctx.host.os == Os::Linux && added > 0 && ctx.runner.on_path("fc-cache") {
        ctx.change("fc-cache", &["-f"])?;
    }
    let skipped = fonts.len() - added;
    ctx.done(&format!(
        "{added} font file(s) are in {}. {skipped} were there already.",
        dir.display()
    ));
    if added > 0 {
        ctx.done("Restart an app to see a new font in it.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::oddity::dispatch;
    use crate::run::Output;
    use crate::testing::TestCtx;

    fn odd(t: &mut TestCtx, args: &[&str]) -> Exit {
        let argv = ["odd", "font"].iter().chain(args).map(Into::into).collect();
        dispatch(argv, &mut t.ctx(), &[&Font])
    }

    /// Makes a fake `tar` or `unzip` unpack two fonts. The folder is the last
    /// argument of each.
    fn unpacks(t: &TestCtx, program: &str) {
        t.runner.answer(program, &[], Output::ok(""));
        t.runner.effect(program, |args| {
            let dir = Path::new(args.last().unwrap()).join("sub");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("Mono-Regular.ttf"), "ttf").unwrap();
            std::fs::write(dir.join("Mono-Bold.otf"), "otf").unwrap();
            std::fs::write(dir.join("README.md"), "no").unwrap();
        });
    }

    fn nerd(t: &TestCtx, file: &str) {
        t.http.bytes(
            &format!("https://github.com/ryanoasis/nerd-fonts/releases/latest/download/{file}"),
            b"archive".to_vec(),
        );
        unpacks(t, "tar");
        t.runner.answer("fc-cache", &[], Output::ok(""));
        t.runner.with_path(&["fc-cache"]);
    }

    #[test]
    fn a_name_downloads_the_nerd_font() {
        let mut t = TestCtx::new(Os::MacOs);
        nerd(&t, "JetBrainsMono.zip");
        assert_eq!(odd(&mut t, &["JetBrainsMono"]), Exit::Done);
        let tar = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c[0] == "tar")
            .unwrap();
        assert!(tar[2].ends_with("JetBrainsMono.zip"), "{tar:?}");
        assert!(t.home().join("Library/Fonts/Mono-Regular.ttf").exists());
        assert!(
            !t.state_dir().join("font-work").exists(),
            "the work folder goes away"
        );
    }

    #[test]
    fn linux_uses_tar_xz_and_fc_cache() {
        let mut t = TestCtx::new(Os::Linux);
        nerd(&t, "Hack.tar.xz");
        assert_eq!(odd(&mut t, &["Hack"]), Exit::Done);
        assert!(t.home().join(".local/share/fonts/Mono-Bold.otf").exists());
        assert!(t.runner.calls().iter().any(|c| c[0] == "fc-cache"));
    }

    #[test]
    fn finds_fonts_in_folders() {
        let mut t = TestCtx::new(Os::MacOs);
        let dir = t.dir.path().join("fonts/inner");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("A.ttf"), "a").unwrap();
        std::fs::write(dir.join("notes.txt"), "n").unwrap();
        std::fs::write(dir.join("._A.ttf"), "x").unwrap();
        std::fs::create_dir_all(dir.join("__MACOSX")).unwrap();
        std::fs::write(dir.join("__MACOSX/B.ttf"), "x").unwrap();
        let arg = t.dir.path().join("fonts").to_string_lossy().into_owned();
        assert_eq!(odd(&mut t, &[&arg]), Exit::Done);
        assert!(t.home().join("Library/Fonts/A.ttf").exists());
        let all = std::fs::read_dir(t.home().join("Library/Fonts")).unwrap();
        assert_eq!(all.count(), 1);
    }

    #[test]
    fn windows_registers_each_font() {
        let mut t = TestCtx::new(Os::Windows);
        t.env.insert(
            "LOCALAPPDATA".into(),
            t.dir.path().join("local").to_string_lossy().into_owned(),
        );
        t.runner
            .answer("reg", &["query"], Output::fail(1, "not found"));
        t.runner.answer("reg", &["add"], Output::ok(""));
        let file = t.dir.path().join("Code.ttf");
        std::fs::write(&file, "c").unwrap();
        assert_eq!(odd(&mut t, &[&file.to_string_lossy()]), Exit::Done);
        let add = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c[1] == "add")
            .unwrap();
        assert_eq!(add[4], "Code (TrueType)");
        assert!(add[8].ends_with("Code.ttf"));
    }

    #[test]
    fn a_font_that_is_there_is_skipped() {
        let mut t = TestCtx::new(Os::MacOs);
        let fonts = t.home().join("Library/Fonts");
        std::fs::create_dir_all(&fonts).unwrap();
        std::fs::write(fonts.join("A.ttf"), "old").unwrap();
        let file = t.dir.path().join("A.ttf");
        std::fs::write(&file, "new").unwrap();
        odd(&mut t, &[&file.to_string_lossy()]);
        assert_eq!(std::fs::read_to_string(fonts.join("A.ttf")).unwrap(), "old");
    }

    #[test]
    fn undo_deletes_the_copied_files() {
        let mut t = TestCtx::new(Os::MacOs);
        let file = t.dir.path().join("A.ttf");
        std::fs::write(&file, "a").unwrap();
        odd(&mut t, &[&file.to_string_lossy()]);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert!(!t.home().join("Library/Fonts/A.ttf").exists());
    }

    #[test]
    fn the_fonts_of_a_run_that_stopped_are_not_installed() {
        let mut t = TestCtx::new(Os::MacOs);
        unpacks(&t, "tar");
        let old = t.state_dir().join("font-work/unpacked");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("Other.ttf"), "other").unwrap();
        assert_eq!(odd(&mut t, &["/x/mine.zip"]), Exit::Done);
        assert!(t.home().join("Library/Fonts/Mono-Regular.ttf").exists());
        assert!(!t.home().join("Library/Fonts/Other.ttf").exists());
    }

    #[test]
    fn a_dry_run_downloads_and_unpacks_nothing() {
        // The fake network has no page, and the fake runner has no answer.
        for (font, step) in [("Hack", "Hack.zip"), ("/x/mine.zip", "tar -xf /x/mine.zip")] {
            let mut t = TestCtx::new(Os::MacOs);
            assert_eq!(odd(&mut t, &[font, "--dry-run"]), Exit::Done);
            let out = t.output();
            assert!(out.contains(step) && out.contains("would copy"), "{out}");
            assert!(!out.contains("Restart"), "{out}");
            assert!(!t.state_dir().exists());
        }
    }

    #[test]
    fn linux_unpacks_a_zip_with_unzip() {
        let mut t = TestCtx::new(Os::Linux);
        assert_eq!(odd(&mut t, &["/x/mine.zip"]), Exit::Failed);
        assert!(t.output().contains("package unzip"), "{}", t.output());

        unpacks(&t, "unzip");
        t.runner.with_path(&["unzip"]);
        assert_eq!(odd(&mut t, &["/x/mine.zip"]), Exit::Done);
        assert!(
            t.home()
                .join(".local/share/fonts/Mono-Regular.ttf")
                .exists()
        );
    }

    #[test]
    fn a_folder_that_exists_is_not_a_nerd_font() {
        // Cargo starts a test in the folder of the crate, which has `src`.
        let mut t = TestCtx::new(Os::MacOs);
        assert_eq!(odd(&mut t, &["src"]), Exit::Failed);
        assert!(t.output().contains("src has no .ttf"), "{}", t.output());
    }

    #[test]
    fn windows_registers_a_font_after_a_failure() {
        let mut t = TestCtx::new(Os::Windows);
        t.env.insert(
            "LOCALAPPDATA".into(),
            t.dir.path().join("local").to_string_lossy().into_owned(),
        );
        t.runner
            .answer("reg", &["query"], Output::fail(1, "not found"));
        t.runner.answer("reg", &["add"], Output::ok(""));
        t.runner
            .answer_once("reg", &["add"], Output::fail(1, "Access is denied."));
        let file = t.dir.path().join("Code.ttf");
        std::fs::write(&file, "c").unwrap();
        let arg = file.to_string_lossy().into_owned();
        let adds = |t: &TestCtx| t.runner.calls().iter().filter(|c| c[1] == "add").count();
        assert_eq!(odd(&mut t, &[&arg]), Exit::Failed);
        assert_eq!(odd(&mut t, &[&arg]), Exit::Done);
        assert_eq!(adds(&t), 2);

        // Now the value is there, with the name of another program.
        let dest = fonts_dir(&t.ctx()).join("Code.ttf");
        let line = format!(
            "\r\n{FONTS_KEY}\r\n    Code Regular (TrueType)    REG_SZ    {}\r\n",
            dest.display()
        );
        t.runner
            .answer("reg", &["query", FONTS_KEY], Output::ok(&line));
        assert_eq!(odd(&mut t, &[&arg]), Exit::Done);
        assert_eq!(adds(&t), 2);
    }
}
