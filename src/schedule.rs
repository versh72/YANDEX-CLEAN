//! Autostart through the Task Scheduler, without administrator rights.
//!
//! The trimmer only matters when the browser is being used, which means it has
//! to already be running at logon. A `Run` registry key would put `yc` in the
//! startup list where every user sees and disables it; a limited-privilege
//! scheduled task does the same job, survives the browser being reinstalled, and
//! can be inspected with a single `schtasks /Query`.
//!
//! `/RL LIMITED` matters: a task created without it asks for elevation on every
//! logon and gets silently skipped when nobody is there to click. Trimming a
//! working set needs no elevation at all.

use std::process::Command;

/// Hidden console window for the child process. `schtasks` is a console program
/// and would otherwise flash a black window at every logon.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn task_name() -> &'static str {
    "yandex-clean-trim"
}

fn schtasks(args: &[String]) -> Option<(bool, String)> {
    let mut command = Command::new("schtasks");
    command.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command.output().ok()?;
    let mut text = String::from_utf8_lossy(&output.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Some((output.status.success(), text))
}

/// Exists and is enabled? Returns the status line `schtasks` reports.
pub fn query() -> Option<String> {
    let (ok, text) = schtasks(&[
        "/Query".into(),
        "/TN".into(),
        task_name().into(),
        "/FO".into(),
        "LIST".into(),
    ])?;
    if !ok {
        return None;
    }
    let status = text
        .lines()
        .find(|line| line.trim_start().starts_with("Status:"))
        .map(|line| line.trim().to_string());
    Some(status.unwrap_or_else(|| "present".to_string()))
}

/// The exact `schtasks` invocation that would be run, so `--dry-run` can be
/// pasted into a terminal that is already elevated if the user prefers that.
pub fn command_line(exe: &str, interval: u64) -> String {
    format!(
        "schtasks /Create /TN {} /SC ONLOGON /RL LIMITED /F /TR \"\\\"{}\\\" trim --idle --quiet --interval {}\"",
        task_name(),
        exe,
        interval
    )
}

pub fn create(exe: &str, interval: u64) -> Result<(), String> {
    let action = format!("\"{exe}\" trim --idle --quiet --interval {interval}");
    let (ok, text) = schtasks(&[
        "/Create".into(),
        "/TN".into(),
        task_name().into(),
        "/SC".into(),
        "ONLOGON".into(),
        "/RL".into(),
        "LIMITED".into(),
        "/F".into(),
        "/TR".into(),
        action,
    ])
    .ok_or_else(|| "schtasks.exe not found".to_string())?;

    if ok {
        Ok(())
    } else {
        Err(text.trim().to_string())
    }
}

pub fn delete() -> Result<(), String> {
    let (ok, text) = schtasks(&[
        "/Delete".into(),
        "/TN".into(),
        task_name().into(),
        "/F".into(),
    ])
    .ok_or_else(|| "schtasks.exe not found".to_string())?;
    if ok {
        Ok(())
    } else {
        Err(text.trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_quotes_the_exe_path() {
        let line = command_line(r"C:\Program Files\Yandex\browser.exe", 300);
        // `/TR` receives a whole command line, so the executable has to be
        // double-quoted *inside* it; cmd.exe spells that with backslashes.
        assert!(
            line.contains(r#"\"C:\Program Files\Yandex\browser.exe\" trim"#),
            "{line}"
        );
        assert!(line.contains("/RL LIMITED"));
        assert!(line.contains("/SC ONLOGON"));
        assert!(line.contains("--interval 300"));
    }

    #[test]
    fn task_name_is_stable() {
        // The name is the handle for `/Delete`, so it must not drift per build.
        assert_eq!(task_name(), "yandex-clean-trim");
    }
}
