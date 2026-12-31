//! The registry of Windows, through `reg.exe`, so the tests run on each host.

use anyhow::{Result, bail};

use crate::ctx::Ctx;
use crate::state::Undo;

/// The type, such as `REG_SZ`, and the data of a value, as `reg query`
/// prints them. None when the value does not exist.
pub fn read(ctx: &Ctx<'_>, key: &str, name: &str) -> Result<Option<(String, String)>> {
    let out = ctx.query("reg", &["query", key, "/v", name])?;
    if !out.success() {
        return Ok(None);
    }
    Ok(out.stdout.lines().find_map(|line| {
        let rest = line.trim_start().strip_prefix(name)?;
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        let rest = rest.trim_start();
        let kind_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let kind = &rest[..kind_end];
        if !kind.starts_with("REG_") {
            return None;
        }
        Some((kind.to_owned(), rest[kind_end..].trim().to_owned()))
    }))
}

/// As [`read`], for a text that `odd` writes back. `reg.exe` answers in the
/// code page of the console, which does not have each letter, and it gives the
/// same status for a value that is not there and for an error. PowerShell gives
/// the bytes of the text as hex, and an error is an error here.
pub fn read_exact(ctx: &Ctx<'_>, key: &str, name: &str) -> Result<Option<(String, String)>> {
    let (hive, path) = match key.split_once('\\') {
        Some(("HKCU", path)) => ("CurrentUser", path),
        Some(("HKLM", path)) => ("LocalMachine", path),
        _ => bail!("odd does not know the registry key {key}"),
    };
    let (path, value) = (path.replace('\'', "''"), name.replace('\'', "''"));
    let script = format!(
        "$ErrorActionPreference = 'Stop'; \
         $k = [Microsoft.Win32.Registry]::{hive}.OpenSubKey('{path}'); \
         if ($k -and $k.GetValueNames() -contains '{value}') {{ \
         [string]$k.GetValueKind('{value}'); \
         $v = [string]$k.GetValue('{value}', $null, 'DoNotExpandEnvironmentNames'); \
         [BitConverter]::ToString([Text.Encoding]::UTF8.GetBytes($v)) \
         }} else {{ 'None' }}"
    );
    let out = ctx.query("powershell", &["-NoProfile", "-Command", &script])?;
    if !out.success() {
        bail!("odd could not read {key} {name}: {}", out.reason());
    }
    let mut lines = out.stdout.lines().map(str::trim);
    let kind = match lines.next() {
        Some("None") => return Ok(None),
        Some("String") => "REG_SZ",
        Some("ExpandString") => "REG_EXPAND_SZ",
        // The other types have no text of the person.
        Some("DWord" | "QWord" | "Binary") => return read(ctx, key, name),
        _ => bail!("odd cannot read the value {name} of {key}"),
    };
    let hex = lines.next().unwrap_or_default();
    let bytes: Option<Vec<u8>> = hex
        .split('-')
        .filter(|b| !b.is_empty())
        .map(|b| u8::from_str_radix(b, 16).ok())
        .collect();
    match bytes.map(String::from_utf8) {
        Some(Ok(text)) => Ok(Some((kind.to_owned(), text))),
        _ => bail!("odd cannot read the value {name} of {key}"),
    }
}

/// The answer of PowerShell to [`read_exact`], for the tests.
#[cfg(test)]
pub fn exact(kind: &str, data: &str) -> crate::run::Output {
    let hex: Vec<String> = data.bytes().map(|b| format!("{b:02X}")).collect();
    crate::run::Output::ok(&format!("{kind}\r\n{}\r\n", hex.join("-")))
}

/// Each value of a key: its name, its type and its data. Empty when the key
/// does not exist.
pub fn values(ctx: &Ctx<'_>, key: &str) -> Result<Vec<(String, String, String)>> {
    let out = ctx.query("reg", &["query", key])?;
    if !out.success() {
        return Ok(Vec::new());
    }
    // A name can hold a space, so the type marks the end of the name.
    Ok(out
        .stdout
        .lines()
        .filter_map(|line| {
            let (name, rest) = line.strip_prefix("    ")?.split_once("    REG_")?;
            let (kind, data) = rest.split_once("    ").unwrap_or((rest, ""));
            Some((
                name.to_owned(),
                format!("REG_{}", kind.trim()),
                data.trim().to_owned(),
            ))
        })
        .collect())
}

/// Sets a value.
pub fn write(ctx: &mut Ctx<'_>, key: &str, name: &str, kind: &str, data: &str) -> Result<()> {
    let out = ctx.change(
        "reg",
        &["add", key, "/v", name, "/t", kind, "/d", data, "/f"],
    )?;
    if !out.success() {
        bail!("reg add {key} {name} failed: {}", out.reason());
    }
    Ok(())
}

/// Sets a value, and records how to put back the one before. Undo keeps a value
/// that the person set later. Use it in place of [`undo_step`] and [`write`].
pub fn set(
    ctx: &mut Ctx<'_>,
    oddity: &str,
    key: &str,
    name: &str,
    kind: &str,
    data: &str,
) -> Result<()> {
    let mut before = read(ctx, key, name)?;
    // The answer of reg.exe has a `?` or another letter for a letter that the
    // code page does not have, so it is not a text to put back.
    if before
        .as_ref()
        .is_some_and(|(_, d)| !d.is_ascii() || d.contains('?'))
    {
        before = read_exact(ctx, key, name)?;
    }
    set_from(ctx, oddity, key, name, before, (kind, data))
}

/// As [`set`], when the caller has the value before from [`read_exact`].
pub fn set_from(
    ctx: &mut Ctx<'_>,
    oddity: &str,
    key: &str,
    name: &str,
    before: Option<(String, String)>,
    (kind, data): (&str, &str),
) -> Result<()> {
    let Undo::Run { program, args } = undo_step(key, name, before) else {
        bail!("no undo step for {key} {name}");
    };
    let query = ["reg", "query", key, "/v", name];
    crate::state::change_value(ctx, oddity, &query, (&program, args), &mut |ctx| {
        write(ctx, key, name, kind, data)
    })
}

/// The undo step of a change to a value: put back the type and data
/// before, or delete a value that did not exist.
pub fn undo_step(key: &str, name: &str, before: Option<(String, String)>) -> Undo {
    let args: Vec<&str> = match &before {
        Some((kind, data)) => vec!["add", key, "/v", name, "/t", kind, "/d", data, "/f"],
        None => vec!["delete", key, "/v", name, "/f"],
    };
    Undo::Run {
        program: "reg".into(),
        args: args.into_iter().map(str::to_owned).collect(),
    }
}

/// True when a delete of [`undo_step`] failed because the value is gone. The
/// key must answer, so another error of `reg` does not look like that.
pub fn is_gone(ctx: &Ctx<'_>, program: &str, args: &[&str]) -> bool {
    let answers = |args: &[&str]| ctx.query("reg", args).is_ok_and(|o| o.success());
    match (program, args) {
        ("reg", ["delete", key, "/v", name, ..]) => {
            !answers(&["query", key, "/v", name]) && answers(&["query", key])
        }
        _ => false,
    }
}

/// Tells open programs, such as Explorer, that the environment changed. A
/// test sends no message, because the message reaches each real window.
#[cfg(all(windows, not(test)))]
#[allow(unsafe_code)]
pub fn broadcast_change() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };
    let what: Vec<u16> = "Environment\0".encode_utf16().collect();
    let mut result = 0;
    // SAFETY: `what` is a NUL-terminated UTF-16 string that lives for the
    // call, and `result` is a valid place for the answer.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            what.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            5000,
            &mut result,
        );
    }
}

/// Tells open programs that the environment changed. Only Windows has this.
#[cfg(any(not(windows), test))]
pub fn broadcast_change() {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Os;
    use crate::run::Output;
    use crate::testing::TestCtx;

    #[test]
    fn undo_step_deletes_a_value_that_did_not_exist() {
        let step = undo_step(r"HKCU\Environment", "FOO", None);
        assert_eq!(
            step,
            Undo::Run {
                program: "reg".into(),
                args: ["delete", r"HKCU\Environment", "/v", "FOO", "/f"]
                    .map(String::from)
                    .to_vec(),
            }
        );
    }

    #[test]
    fn undo_step_puts_back_the_old_type_and_data() {
        let before = Some(("REG_DWORD".to_owned(), "0x1".to_owned()));
        let Undo::Run { args, .. } = undo_step("HKCU\\X", "Hidden", before) else {
            panic!()
        };
        assert_eq!(
            args,
            [
                "add",
                "HKCU\\X",
                "/v",
                "Hidden",
                "/t",
                "REG_DWORD",
                "/d",
                "0x1",
                "/f"
            ]
        );
    }

    #[test]
    fn read_parses_the_type_and_the_data() {
        let mut t = TestCtx::new(Os::Windows);
        let out =
            "\r\nHKEY_CURRENT_USER\\Environment\r\n    Path    REG_EXPAND_SZ    a b;c\r\n\r\n";
        t.runner.answer("reg", &["query"], Output::ok(out));
        let got = read(&t.ctx(), r"HKCU\Environment", "Path").unwrap();
        assert_eq!(got, Some(("REG_EXPAND_SZ".into(), "a b;c".into())));
    }

    #[test]
    fn read_of_a_missing_value_is_none() {
        let mut t = TestCtx::new(Os::Windows);
        t.runner.answer(
            "reg",
            &["query"],
            Output::fail(
                1,
                "ERROR: The system was unable to find the specified registry key or value.",
            ),
        );
        assert_eq!(read(&t.ctx(), r"HKCU\Environment", "Nope").unwrap(), None);
    }

    #[test]
    fn read_of_an_empty_value_is_empty() {
        let mut t = TestCtx::new(Os::Windows);
        t.runner.answer(
            "reg",
            &["query"],
            Output::ok("\r\nHKEY_CURRENT_USER\\X\r\n    V    REG_SZ    \r\n"),
        );
        assert_eq!(
            read(&t.ctx(), "HKCU\\X", "V").unwrap(),
            Some(("REG_SZ".into(), String::new()))
        );
    }

    #[test]
    fn read_exact_keeps_each_letter() {
        let mut t = TestCtx::new(Os::Windows);
        let text = "C:\\Users\\Jos\u{e9}\\bin;%A%\\\u{101}?;";
        t.runner
            .answer("powershell", &[], exact("ExpandString", text));
        let got = read_exact(&t.ctx(), r"HKCU\Environment", "Path").unwrap();
        assert_eq!(got, Some(("REG_EXPAND_SZ".into(), text.into())));
        let script = t.runner.calls()[0][3].clone();
        assert!(
            script.contains("CurrentUser.OpenSubKey('Environment')"),
            "{script}"
        );
    }

    #[test]
    fn read_exact_knows_a_missing_value_from_an_error() {
        let mut t = TestCtx::new(Os::Windows);
        let mut read = |out: Output| {
            t.runner.answer("powershell", &[], out);
            read_exact(&t.ctx(), r"HKCU\Environment", "V")
        };
        assert_eq!(read(Output::ok("None\r\n")).unwrap(), None);
        let empty = Some(("REG_SZ".to_owned(), String::new()));
        assert_eq!(read(exact("String", "")).unwrap(), empty);
        assert!(read(Output::fail(1, "denied")).is_err());
        assert!(read(Output::ok("")).is_err());
        assert!(read(Output::ok("String\r\nxx\r\n")).is_err());
    }

    #[test]
    fn values_reads_names_with_spaces_and_no_subkeys() {
        let mut t = TestCtx::new(Os::Windows);
        t.runner.answer(
            "reg",
            &["query"],
            Output::ok(
                "\r\nHKEY_CURRENT_USER\\X\r\n    My App    REG_SZ    C:\\a b\\c.exe /q\r\n    Empty    REG_SZ    \r\n\r\nHKEY_CURRENT_USER\\X\\Sub\r\n",
            ),
        );
        let got = values(&t.ctx(), "HKCU\\X").unwrap();
        assert_eq!(
            got,
            [
                ("My App".into(), "REG_SZ".into(), "C:\\a b\\c.exe /q".into()),
                ("Empty".to_owned(), "REG_SZ".to_owned(), String::new()),
            ]
        );
    }

    #[test]
    fn values_of_a_missing_key_are_none() {
        let mut t = TestCtx::new(Os::Windows);
        t.runner.answer("reg", &["query"], Output::fail(1, "ERROR"));
        assert!(values(&t.ctx(), "HKCU\\X").unwrap().is_empty());
    }

    fn undo_a_new_value(value: Output, key: Output) -> usize {
        let mut t = TestCtx::new(Os::Windows);
        let step = undo_step("HKCU\\X", "V", None);
        crate::state::record(&mut t.ctx(), "x", step).unwrap();
        t.runner
            .answer("reg", &["delete"], Output::fail(1, "ERROR"));
        t.runner.answer("reg", &["query", "HKCU\\X"], key);
        t.runner
            .answer("reg", &["query", "HKCU\\X", "/v", "V"], value);
        let mut call = |_: &str, _: &str, _: &mut Ctx<'_>| Ok(());
        let report = crate::state::undo(&mut t.ctx(), "x", &mut call).unwrap();
        report.skipped.len()
    }

    #[test]
    fn undo_of_a_new_value_that_is_gone_is_done() {
        let (yes, no) = (Output::ok(""), Output::fail(1, "ERROR"));
        assert_eq!(undo_a_new_value(no.clone(), yes.clone()), 0);
        assert_eq!(undo_a_new_value(yes.clone(), yes), 1, "it is there");
        assert_eq!(undo_a_new_value(no.clone(), no), 1, "odd cannot tell");
    }

    fn query(data: &str) -> Output {
        Output::ok(&format!("\r\nK\r\n    V    REG_SZ    {data}\r\n"))
    }

    /// Sets the value to "odd". Then it is `later`, and undo runs.
    fn set_then_undo(later: Output) -> Vec<String> {
        let mut t = TestCtx::new(Os::Windows);
        t.runner.answer("reg", &["add"], Output::ok(""));
        t.runner.answer("reg", &["delete"], Output::ok(""));
        let get = ["query", "HKCU\\X", "/v", "V"];
        for _ in 0..2 {
            t.runner.answer_once("reg", &get, Output::fail(1, "ERROR"));
        }
        t.runner.answer("reg", &get, query("odd"));
        set(&mut t.ctx(), "x", "HKCU\\X", "V", "REG_SZ", "odd").unwrap();
        t.runner.answer("reg", &get, later);
        let mut call = |_: &str, _: &str, _: &mut Ctx<'_>| Ok(());
        crate::state::undo(&mut t.ctx(), "x", &mut call).unwrap();
        t.runner.calls().into_iter().map(|c| c[1].clone()).collect()
    }

    #[test]
    fn undo_of_set_puts_back_each_letter() {
        let mut t = TestCtx::new(Os::Windows);
        t.runner.answer("reg", &["add"], Output::ok(""));
        let get = ["query", "HKCU\\X", "/v", "V"];
        for _ in 0..2 {
            t.runner.answer_once("reg", &get, query("Jos\u{fffd}"));
        }
        t.runner.answer("reg", &get, query("odd"));
        t.runner
            .answer("powershell", &[], exact("String", "Jos\u{e9}"));
        set(&mut t.ctx(), "x", "HKCU\\X", "V", "REG_SZ", "odd").unwrap();
        let mut call = |_: &str, _: &str, _: &mut Ctx<'_>| Ok(());
        crate::state::undo(&mut t.ctx(), "x", &mut call).unwrap();
        assert_eq!(t.runner.calls().last().unwrap()[8], "Jos\u{e9}");
    }

    #[test]
    fn undo_of_set_deletes_only_the_value_of_odd() {
        let delete = "delete".to_owned();
        assert!(set_then_undo(query("odd")).contains(&delete));
        assert!(!set_then_undo(query("mine")).contains(&delete));
        assert!(!set_then_undo(Output::fail(1, "ERROR")).contains(&delete));
    }
}
