//! `odd devcert`: a local certificate authority, a certificate for localhost,
//! and the trust of the host in that authority.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use clap::{Arg, ArgAction, ArgMatches, Command};

use crate::ctx::Ctx;
use crate::exit::Exit;
use crate::host::Os;
use crate::oddity::Oddity;
use crate::state::{self, Undo};

const NAME: &str = "devcert";
const CA_NAME: &str = "odd devcert CA";
const MAC_KEYCHAIN: &str = "/Library/Keychains/System.keychain";
/// The folders where a Linux keeps the authorities of its owner, the command
/// that reads each one, and the ending of the file. openSUSE and Debian have
/// the same command, and so do Arch and Fedora, so the folder that exists
/// tells which system this is. The order is openSUSE, Arch, Fedora, Debian.
const ANCHORS: [(&str, &str, &str); 4] = [
    ("/etc/pki/trust/anchors", "update-ca-certificates", "pem"),
    (
        "/etc/ca-certificates/trust-source/anchors",
        "update-ca-trust",
        "pem",
    ),
    ("/etc/pki/ca-trust/source/anchors", "update-ca-trust", "pem"),
    (
        "/usr/local/share/ca-certificates",
        "update-ca-certificates",
        "crt",
    ),
];
/// The undo step of macOS. Its argument is the fingerprint of the authority.
const UNTRUST: &str = "remove the trust in the authority";
const GIT_OPENSSL: &str = r"C:\Program Files\Git\usr\bin\openssl.exe";

/// `odd devcert`.
pub struct Devcert;

impl Oddity for Devcert {
    fn name(&self) -> &'static str {
        NAME
    }
    fn summary(&self) -> &'static str {
        "Make a trusted HTTPS certificate for localhost, from a local certificate authority."
    }
    fn hosts(&self) -> &'static [Os] {
        &[Os::MacOs, Os::Linux, Os::Windows]
    }
    fn args(&self, cmd: Command) -> Command {
        cmd.arg(
            Arg::new("names")
                .action(ArgAction::Append)
                .help("More names for the certificate, such as myapp.test"),
        )
    }
    fn needs_admin(&self, _m: &ArgMatches, ctx: &Ctx<'_>) -> bool {
        ctx.host.os != Os::Windows
    }
    fn run(&self, m: &ArgMatches, ctx: &mut Ctx<'_>) -> Result<Exit> {
        let names: Vec<String> = m
            .get_many::<String>("names")
            .map(|v| v.cloned().collect())
            .unwrap_or_default();
        let openssl = openssl(ctx)?;
        let dir = dir(ctx);
        let was_open = dir.join("ca.key").exists() && is_open(&dir);
        ctx.make_private_dir(&dir)?;
        let had_ca = has_ca(&dir);
        let made = make_files(ctx, &openssl, &dir, &names);
        // Under sudo, openssl wrote the files as root, and a key that only
        // root can read is of no use to the server of the person.
        if dir.exists() {
            ctx.give_to_person(&dir);
        }
        made?;
        if was_open {
            ctx.done(&format!(
                "Warning: before this run, other users of this computer could open {}. For a new key, run odd devcert --undo, delete that folder, and run odd devcert again.",
                dir.display()
            ));
        }
        let p = |f: &str| dir.join(f).to_string_lossy().into_owned();
        if ctx.host.os == Os::MacOs {
            record_mac(ctx, &openssl, &p("ca.pem"), had_ca)?;
        }
        trust(ctx, &p("ca.pem"))?;
        ctx.say("Use these files in your server:");
        ctx.say(&format!("  certificate: {}", p("localhost.pem")));
        ctx.say(&format!("  key:         {}", p("localhost.key")));
        ctx.say("Firefox has its own store of authorities. Import ca.pem there, or turn on security.enterprise_roots.enabled.");
        Ok(Exit::Done)
    }
    fn undo_call(&self, action: &str, arg: &str, ctx: &mut Ctx<'_>) -> Result<()> {
        if action != UNTRUST {
            bail!("odd devcert has no undo step {action} {arg}");
        }
        untrust_mac(ctx, arg)
    }
}

/// True when another user can enter the folder.
#[cfg(unix)]
fn is_open(dir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(dir).is_ok_and(|m| m.permissions().mode() & 0o077 != 0)
}

/// On Windows, the folder has the rights of the profile of the person.
#[cfg(not(unix))]
fn is_open(_dir: &Path) -> bool {
    false
}

/// True when the folder has an authority with its key.
fn has_ca(dir: &Path) -> bool {
    let full = |f: &str| std::fs::metadata(dir.join(f)).is_ok_and(|m| m.len() > 0);
    full("ca.pem") && full("ca.key")
}

/// Makes the authority when it is not there, and a new certificate.
fn make_files(ctx: &mut Ctx<'_>, openssl: &str, dir: &Path, names: &[String]) -> Result<()> {
    let p = |f: &str| dir.join(f).to_string_lossy().into_owned();
    let (ca_key, ca_pem) = (p("ca.key"), p("ca.pem"));
    if !has_ca(dir) {
        // Some versions of openssl let each user read a new key. They keep
        // the mode of a file that exists.
        ctx.write_private(&dir.join("ca.key"), "")?;
        let subj = format!("/CN={CA_NAME}");
        run_ok(
            ctx,
            openssl,
            &[
                "req",
                "-x509",
                "-new",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-nodes",
                "-keyout",
                &ca_key,
                "-out",
                &ca_pem,
                "-days",
                "3650",
                "-subj",
                &subj,
                "-addext",
                "basicConstraints=critical,CA:TRUE",
                "-addext",
                "keyUsage=critical,keyCertSign,cRLSign",
            ],
        )?;
        ctx.done(&format!("The authority {CA_NAME} is in {}.", dir.display()));
    }
    let mut san = vec![
        "DNS:localhost".to_owned(),
        "IP:127.0.0.1".into(),
        "IP:::1".into(),
    ];
    for n in names {
        let kind = if n.parse::<std::net::IpAddr>().is_ok() {
            "IP"
        } else {
            "DNS"
        };
        san.push(format!("{kind}:{n}"));
    }
    let ext = format!(
        "subjectAltName={}\nextendedKeyUsage=serverAuth\nkeyUsage=critical,digitalSignature\n",
        san.join(",")
    );
    ctx.write_file(&dir.join("ext.cnf"), &ext)?;
    let (key, csr, pem, cnf) = (
        p("localhost.key"),
        p("localhost.csr"),
        p("localhost.pem"),
        p("ext.cnf"),
    );
    ctx.write_private(&dir.join("localhost.key"), "")?;
    run_ok(
        ctx,
        openssl,
        &[
            "req",
            "-new",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-keyout",
            &key,
            "-out",
            &csr,
            "-subj",
            "/CN=localhost",
        ],
    )?;
    run_ok(
        ctx,
        openssl,
        &[
            "x509",
            "-req",
            "-in",
            &csr,
            "-CA",
            &ca_pem,
            "-CAkey",
            &ca_key,
            "-CAcreateserial",
            "-out",
            &pem,
            "-days",
            "825",
            "-extfile",
            &cnf,
        ],
    )?;
    Ok(())
}

/// The folder of the files of odd devcert.
pub fn dir(ctx: &Ctx<'_>) -> PathBuf {
    match ctx.host.os {
        Os::Windows => ctx
            .env
            .get("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| ctx.home.join("AppData").join("Local"))
            .join("odd")
            .join("devcert"),
        _ => ctx
            .home
            .join(".local")
            .join("share")
            .join("odd")
            .join("devcert"),
    }
}

fn openssl(ctx: &Ctx<'_>) -> Result<String> {
    if ctx.runner.on_path("openssl") {
        return Ok("openssl".into());
    }
    let git = ctx.sys_path(GIT_OPENSSL);
    if ctx.host.os == Os::Windows && git.exists() {
        return Ok(git.to_string_lossy().into_owned());
    }
    bail!(
        "this computer has no openssl. Install openssl (Git for Windows has one), then run odd devcert again"
    );
}

fn run_ok(ctx: &mut Ctx<'_>, program: &str, args: &[&str]) -> Result<()> {
    let out = ctx.change(program, args)?;
    if !out.success() {
        bail!(
            "{program} {} failed: {}",
            args.first().unwrap_or(&""),
            out.reason()
        );
    }
    Ok(())
}

fn undo_run(ctx: &mut Ctx<'_>, program: &str, args: &[&str]) -> Result<()> {
    let step = Undo::Run {
        program: program.into(),
        args: args.iter().map(|s| (*s).to_owned()).collect(),
    };
    state::record(ctx, NAME, step)
}

/// The SHA-1 fingerprint of a certificate, in the form that `security` uses.
fn fingerprint(ctx: &Ctx<'_>, openssl: &str, pem: &str) -> Result<String> {
    let args = ["x509", "-in", pem, "-noout", "-fingerprint", "-sha1"];
    let out = ctx.query(openssl, &args)?;
    // The answer is `SHA1 Fingerprint=AA:BB:...`.
    let hash: String = out
        .stdout
        .trim()
        .rsplit('=')
        .next()
        .unwrap_or_default()
        .replace(':', "")
        .to_uppercase();
    if hash.len() != 40 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("openssl gave no fingerprint of {pem}: {}", out.reason());
    }
    Ok(hash)
}

/// Records the undo step of macOS. `had_ca` tells that the authority is from
/// an earlier run.
fn record_mac(ctx: &mut Ctx<'_>, openssl: &str, ca_pem: &str, had_ca: bool) -> Result<()> {
    if ctx.dry_run {
        return Ok(());
    }
    let step = Undo::Call {
        action: UNTRUST.into(),
        arg: fingerprint(ctx, openssl, ca_pem)?,
    };
    state::record(ctx, NAME, step)?;
    if had_ca {
        // An older odd recorded a step that finds this authority by its name.
        state::forget(ctx, NAME, &|s| {
            matches!(s, Undo::Run { program, args }
                if program == "security" && args.iter().any(|a| a == "-c"))
        })?;
    }
    Ok(())
}

/// Removes one authority of odd from macOS, with its trust settings.
fn untrust_mac(ctx: &mut Ctx<'_>, hash: &str) -> Result<()> {
    let args = ["find-certificate", "-a", "-Z", "-c", CA_NAME, MAC_KEYCHAIN];
    let found = ctx.query("security", &args)?;
    // 44 means that the keychain has no such certificate.
    if matches!(found.status, 0 | 44) && !found.stdout.contains(hash) {
        return Ok(());
    }
    // The settings are apart from the certificate, and macOS finds them only
    // with a file of the certificate.
    let pem = dir(ctx).join("ca.pem").to_string_lossy().into_owned();
    let same = openssl(ctx)
        .and_then(|openssl| fingerprint(ctx, &openssl, &pem))
        .is_ok_and(|now| now == hash);
    if same {
        let out = ctx.change("security", &["remove-trusted-cert", "-d", &pem])?;
        if !out.success() {
            let why = out.reason();
            ctx.say(&format!(
                "macOS did not remove the trust settings of {CA_NAME}: {why}"
            ));
        }
    } else {
        ctx.say(&format!(
            "{pem} is not the authority that odd removes now, so its trust settings can stay in macOS."
        ));
    }
    run_ok(
        ctx,
        "security",
        &["delete-certificate", "-Z", hash, MAC_KEYCHAIN],
    )
}

fn trust(ctx: &mut Ctx<'_>, ca_pem: &str) -> Result<()> {
    match ctx.host.os {
        Os::MacOs => {
            run_ok(
                ctx,
                "security",
                &[
                    "add-trusted-cert",
                    "-d",
                    "-r",
                    "trustRoot",
                    "-k",
                    MAC_KEYCHAIN,
                    ca_pem,
                ],
            )?;
        }
        Os::Windows => {
            undo_run(ctx, "certutil", &["-user", "-delstore", "Root", CA_NAME])?;
            ctx.say("Windows asks you to trust the authority. Select Yes.");
            run_ok(ctx, "certutil", &["-user", "-addstore", "Root", ca_pem])?;
        }
        Os::Linux => {
            let usable: Vec<_> = ANCHORS
                .into_iter()
                .filter(|(_, update, _)| ctx.runner.on_path(update))
                .collect();
            // The folder of Debian and Fedora can be missing on a small system.
            let Some((folder, update, ending)) = usable
                .iter()
                .find(|(folder, ..)| ctx.sys_path(folder).is_dir())
                .or(usable.last())
                .copied()
            else {
                bail!(
                    "odd does not know how this Linux trusts an authority. Add {ca_pem} to its store by hand"
                );
            };
            let path = ctx.sys_path(folder).join(format!("odd-devcert.{ending}"));
            let text = if ctx.dry_run {
                String::new()
            } else {
                std::fs::read_to_string(ca_pem)?
            };
            // Undo runs newest first: it removes the file, then updates.
            undo_run(ctx, update, &[])?;
            let before = state::read_text(&path)?;
            state::record(
                ctx,
                NAME,
                Undo::RestoreFile {
                    path: path.clone(),
                    before,
                    after_sha256: state::sha256_hex(text.as_bytes()),
                },
            )?;
            ctx.write_file(&path, &text)?;
            run_ok(ctx, update, &[])?;
        }
    }
    ctx.done(&format!("This computer trusts {CA_NAME}."));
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
        let argv = ["odd", "devcert"]
            .iter()
            .chain(args)
            .map(Into::into)
            .collect();
        dispatch(argv, &mut t.ctx(), &[&Devcert])
    }

    fn host(os: Os) -> TestCtx {
        let t = TestCtx::new(os);
        t.runner.with_path(&["openssl", "update-ca-certificates"]);
        for p in [
            "openssl",
            "security",
            "update-ca-certificates",
            "update-ca-trust",
            "certutil",
        ] {
            t.runner.answer(p, &[], Output::ok(""));
        }
        t.runner
            .answer("openssl", &["x509", "-in"], Output::ok(PRINT));
        t.runner
            .answer("security", &["find-certificate"], keychain(&[HASH]));
        t
    }

    const HASH: &str = "68DA0C03287A4B014ED7C580F72123FB740FDE00";
    const PRINT: &str =
        "SHA1 Fingerprint=68:DA:0C:03:28:7A:4B:01:4E:D7:C5:80:F7:21:23:FB:74:0F:DE:00\n";

    /// The answer of `find-certificate -a -Z`.
    fn keychain(hashes: &[&str]) -> Output {
        let lines = hashes.iter().map(|h| format!("SHA-1 hash: {h}\n"));
        Output::ok(&lines.collect::<String>())
    }

    fn changes(t: &TestCtx) -> Vec<Vec<String>> {
        let read = ["find-certificate"];
        let calls = t.runner.calls().into_iter();
        calls
            .filter(|c| c[0] == "security" && !read.contains(&c[1].as_str()))
            .collect()
    }

    /// The fake openssl writes no file, so a test that needs ca.pem makes it.
    fn with_ca(t: &mut TestCtx) {
        let dir = super::dir(&t.ctx());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ca.pem"), "-----BEGIN CERTIFICATE-----\n").unwrap();
        std::fs::write(dir.join("ca.key"), "key").unwrap();
    }

    fn reqs(t: &TestCtx) -> Vec<Vec<String>> {
        t.runner
            .calls()
            .into_iter()
            .filter(|c| c[0] == "openssl")
            .collect()
    }

    #[test]
    fn no_openssl_fails() {
        let mut t = TestCtx::new(Os::Linux);
        assert_eq!(odd(&mut t, &[]), Exit::Failed);
        assert!(t.output().contains("openssl"), "{}", t.output());
        assert!(t.runner.calls().is_empty());
    }

    #[test]
    fn makes_the_ca_once() {
        let mut t = host(Os::Linux);
        odd(&mut t, &[]);
        assert!(reqs(&t).iter().any(|c| c.contains(&"-x509".to_owned())));
        let dir = super::dir(&t.ctx());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ca.pem"), "ca").unwrap();
        std::fs::write(dir.join("ca.key"), "key").unwrap();
        let mut u = host(Os::Linux);
        u.dir = t.dir;
        odd(&mut u, &[]);
        assert!(!reqs(&u).iter().any(|c| c.contains(&"-x509".to_owned())));
    }

    #[test]
    fn the_names_go_in_the_san() {
        let mut t = host(Os::MacOs);
        odd(&mut t, &["myapp.test"]);
        let ext = std::fs::read_to_string(super::dir(&t.ctx()).join("ext.cnf")).unwrap();
        assert!(
            ext.contains("subjectAltName=DNS:localhost,IP:127.0.0.1,IP:::1,DNS:myapp.test"),
            "{ext}"
        );
        assert!(ext.contains("extendedKeyUsage=serverAuth"), "{ext}");
    }

    #[test]
    fn macos_trusts_in_the_system_keychain() {
        let mut t = host(Os::MacOs);
        odd(&mut t, &[]);
        let call = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c[0] == "security")
            .unwrap();
        assert_eq!(
            call[1..6],
            ["add-trusted-cert", "-d", "-r", "trustRoot", "-k"]
        );
    }

    #[test]
    fn macos_undo_removes_the_authority_of_odd_with_its_trust() {
        let mut t = host(Os::MacOs);
        odd(&mut t, &[]);
        // Another certificate has the same name.
        let two = keychain(&["0000000000000000000000000000000000000000", HASH]);
        t.runner.answer("security", &["find-certificate"], two);
        let before = changes(&t).len();
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        let pem = super::dir(&t.ctx()).join("ca.pem");
        let calls = changes(&t).split_off(before);
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(
            calls[0][1..],
            ["remove-trusted-cert", "-d", pem.to_str().unwrap()]
        );
        assert_eq!(
            calls[1][1..],
            ["delete-certificate", "-Z", HASH, MAC_KEYCHAIN]
        );
    }

    #[test]
    fn macos_undo_is_done_when_the_person_removed_the_authority() {
        let mut t = host(Os::MacOs);
        odd(&mut t, &[]);
        t.runner
            .answer("security", &["find-certificate"], Output::ok(""));
        let before = changes(&t).len();
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert_eq!(changes(&t).len(), before);
    }

    #[test]
    fn macos_undo_does_not_touch_the_trust_of_another_authority() {
        let mut t = host(Os::MacOs);
        odd(&mut t, &[]);
        let other = PRINT.replace("68:DA", "11:22");
        t.runner
            .answer("openssl", &["x509", "-in"], Output::ok(&other));
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        let calls = changes(&t);
        assert!(!calls.iter().any(|c| c[1] == "remove-trusted-cert"));
        assert_eq!(
            calls.last().unwrap()[1..4],
            ["delete-certificate", "-Z", HASH]
        );
    }

    /// The step that odd 2026.12.1 recorded.
    fn old_step(t: &mut TestCtx) {
        let args = ["delete-certificate", "-c", CA_NAME, MAC_KEYCHAIN];
        undo_run(&mut t.ctx(), "security", &args).unwrap();
    }

    #[test]
    fn macos_undo_works_with_an_old_record() {
        let mut t = host(Os::MacOs);
        old_step(&mut t);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert_eq!(
            changes(&t).last().unwrap()[1..3],
            ["delete-certificate", "-c"]
        );
    }

    #[test]
    fn macos_a_new_run_replaces_the_old_step_of_the_same_authority() {
        let mut t = host(Os::MacOs);
        with_ca(&mut t);
        old_step(&mut t);
        odd(&mut t, &[]);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        let calls = changes(&t);
        assert!(
            !calls.iter().any(|c| c.contains(&"-c".to_owned())),
            "{calls:?}"
        );
    }

    #[test]
    fn macos_a_new_authority_keeps_the_old_step() {
        let mut t = host(Os::MacOs);
        old_step(&mut t);
        odd(&mut t, &[]);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        let calls = changes(&t);
        assert!(
            calls.iter().any(|c| c.contains(&"-c".to_owned())),
            "{calls:?}"
        );
    }

    #[test]
    fn linux_debian_and_fedora_trust() {
        let mut t = host(Os::Linux);
        with_ca(&mut t);
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        assert!(
            t.sys("/usr/local/share/ca-certificates/odd-devcert.crt")
                .exists()
        );
        assert!(
            t.runner
                .calls()
                .iter()
                .any(|c| c[0] == "update-ca-certificates")
        );

        let mut f = TestCtx::new(Os::Linux);
        f.runner.with_path(&["openssl", "update-ca-trust"]);
        f.runner.answer("openssl", &[], Output::ok(""));
        f.runner.answer("update-ca-trust", &[], Output::ok(""));
        with_ca(&mut f);
        assert_eq!(odd(&mut f, &[]), Exit::Done);
        assert!(
            f.sys("/etc/pki/ca-trust/source/anchors/odd-devcert.pem")
                .exists()
        );
    }

    #[test]
    fn linux_trusts_in_the_folder_that_the_system_reads() {
        for (tool, folder) in [
            ("update-ca-certificates", "/etc/pki/trust/anchors"),
            (
                "update-ca-trust",
                "/etc/ca-certificates/trust-source/anchors",
            ),
        ] {
            let mut t = TestCtx::new(Os::Linux);
            t.runner.with_path(&["openssl", tool]);
            t.runner.answer("openssl", &[], Output::ok(""));
            t.runner.answer(tool, &[], Output::ok(""));
            with_ca(&mut t);
            std::fs::create_dir_all(t.sys(folder)).unwrap();
            assert_eq!(odd(&mut t, &[]), Exit::Done);
            let file = t.sys(folder).join("odd-devcert.pem");
            assert!(file.exists(), "{tool}: {}", t.output());
            assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
            assert!(!file.exists());
        }
    }

    #[test]
    fn windows_trusts_in_the_user_store() {
        let mut t = host(Os::Windows);
        t.is_admin = false;
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        let call = t
            .runner
            .calls()
            .into_iter()
            .find(|c| c[0] == "certutil")
            .unwrap();
        assert_eq!(call[1..4], ["-user", "-addstore", "Root"]);
    }

    #[test]
    fn under_sudo_the_files_go_to_the_person() {
        let mut t = host(Os::Linux);
        with_ca(&mut t);
        t.env.insert("SUDO_USER".into(), "you".into());
        t.runner.answer("chown", &[], Output::ok(""));
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        let dir = super::dir(&t.ctx()).to_string_lossy().into_owned();
        assert!(
            t.runner
                .calls()
                .contains(&vec!["chown".into(), "-R".into(), "you".into(), dir])
        );
    }

    #[test]
    fn under_sudo_each_new_folder_goes_to_the_person() {
        let mut t = host(Os::MacOs);
        std::fs::create_dir_all(t.home()).unwrap();
        t.env.insert("SUDO_USER".into(), "you".into());
        t.runner.answer("chown", &[], Output::ok(""));
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        let local = t.home().join(".local").to_string_lossy().into_owned();
        let chown = ["chown".into(), "-R".into(), "you".into(), local];
        assert!(t.runner.calls().contains(&chown.to_vec()));
    }

    #[test]
    fn under_sudo_the_files_go_to_the_person_after_a_failure() {
        let mut t = host(Os::Linux);
        with_ca(&mut t);
        t.env.insert("SUDO_USER".into(), "you".into());
        t.runner.answer("chown", &[], Output::ok(""));
        t.runner.answer("openssl", &[], Output::fail(1, "no"));
        assert_eq!(odd(&mut t, &[]), Exit::Failed);
        let dir = super::dir(&t.ctx()).to_string_lossy().into_owned();
        let last = t.runner.calls().pop().unwrap();
        assert_eq!(last, ["chown", "-R", "you", dir.as_str()]);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_person_can_read_the_keys() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let mut t = host(Os::MacOs);
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        let dir = super::dir(&t.ctx());
        assert_eq!(mode(&dir), 0o700);
        // The fake openssl writes nothing, so these are the files of odd.
        assert_eq!(mode(&dir.join("ca.key")), 0o600);
        assert_eq!(mode(&dir.join("localhost.key")), 0o600);
        assert!(!t.output().contains("Warning"), "{}", t.output());
    }

    #[cfg(unix)]
    #[test]
    fn an_old_folder_gets_the_new_mode_and_a_warning() {
        use std::os::unix::fs::PermissionsExt;
        let mut t = host(Os::MacOs);
        with_ca(&mut t);
        let dir = super::dir(&t.ctx());
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(odd(&mut t, &[]), Exit::Done);
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        assert!(t.output().contains("For a new key"), "{}", t.output());
        assert_eq!(std::fs::read(dir.join("ca.key")).unwrap(), b"key");
    }

    #[test]
    fn an_empty_key_from_a_failed_run_gives_a_new_authority() {
        let mut t = host(Os::MacOs);
        with_ca(&mut t);
        std::fs::write(super::dir(&t.ctx()).join("ca.key"), "").unwrap();
        odd(&mut t, &[]);
        assert!(reqs(&t).iter().any(|c| c.contains(&"-x509".to_owned())));
    }

    #[test]
    fn undo_removes_the_trust() {
        let mut t = host(Os::Linux);
        with_ca(&mut t);
        odd(&mut t, &[]);
        assert_eq!(odd(&mut t, &["--undo"]), Exit::Done);
        assert!(
            !t.sys("/usr/local/share/ca-certificates/odd-devcert.crt")
                .exists()
        );
        let n = t
            .runner
            .calls()
            .iter()
            .filter(|c| c[0] == "update-ca-certificates")
            .count();
        assert_eq!(n, 2);
    }
}
