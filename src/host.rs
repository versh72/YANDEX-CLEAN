//! Running the browser as a supervised child instead of a cold start.
//!
//! The premise: the engine stays, the profile stays, the number of `browser.exe`
//! processes and the memory they hold is decided by who is watching. A launcher
//! that starts the engine and then walks away is a launcher that has no opinion.
//! This one keeps a tick, re-applies the idle-renderer demotion on a timer, and
//! exits when the browser does.
//!
//! What it deliberately does not do: pass `--disable-extensions`,
//! `--disable-sync`, `--disable-features` that touch passwords or the account.
//! The profile is not ours to trim. `--lean` turns off background *machinery*
//! (component updater, breakpad, domain reliability, optimisation hints), and
//! every one of those comes with its cost printed in `notes()`.

use std::process::{Child, Command as Process, Stdio};
use std::time::{Duration, Instant};

use crate::flags::Preset;
use crate::proc;
use crate::relief;
use crate::report;

/// How often the memory policy is re-applied. Long enough that the CPU sampling
/// inside `relief` is noise in the profile, short enough that a tab which went
/// quiet two minutes ago is already demoted.
pub const DEFAULT_TICK: u64 = 120;

/// The process image every Yandex Browser build ships. `relief` and `proc` both
/// key on it, so the host must too.
pub const TARGET: &str = "browser.exe";

/// Everything needed to start the engine, ready to be printed before anything
/// is spawned. Pure data so the decision can be inspected and tested.
#[derive(Debug, Clone)]
pub struct Plan {
    pub exe: String,
    pub user_data: String,
    pub args: Vec<String>,
}

impl Plan {
    pub fn command_line(&self) -> String {
        format!("\"{}\" {}", self.exe, self.args.join(" "))
    }

    fn spawn(&self) -> Result<Child, String> {
        Process::new(&self.exe)
            .args(&self.args)
            // The browser inherits a console otherwise, and closing the terminal
            // would take the browser with it.
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", self.exe))
    }
}

/// Switches that stop background machinery without touching anything the user
/// can see. Each line is a thing that stops happening, not a feature removed.
pub fn lean_flags() -> Vec<String> {
    vec![
        // Component updater polls for CRLSet, PHONE-ASN lists, widevine and
        // other component CRXs. Cost: those stop refreshing until the next
        // normal launch.
        "--disable-component-update".to_string(),
        // Any background fetch Chromium schedules: variations, safe-browsing
        // pings on a timer, field trials.
        "--disable-background-networking".to_string(),
        // Crash dumps go to the profile and get uploaded. Cost: no crash
        // reports, which also means no crash-restore prompt after a hard kill.
        "--disable-breakpad".to_string(),
        // Domain reliability: periodic beaconing about which hosts failed.
        "--disable-domain-reliability".to_string(),
        // Optimization hints fetch a model to preload pages. Cost: slightly
        // slower first navigation to a site you visit often.
        "--disable-features=OptimizationHints,MediaRouter".to_string(),
        // Do not register the browser as a service for other apps to poke.
        "--no-service-autorun".to_string(),
    ]
}

/// Builds the start line. `debug` adds the loopback DevTools endpoint that
/// `relief --flush` needs; `lean` adds the background switches above.
pub fn plan(
    exe: &str,
    user_data: &str,
    preset: Preset,
    debug: bool,
    lean: bool,
    debug_port: u16,
) -> Plan {
    let mut args = preset.flags();

    // Explicit, not implicit. Chromium 136+ refuses remote debugging on an
    // implicit profile, and a host that is going to be restarted by an update
    // must not depend on which directory the engine thinks it owns.
    args.push(format!("--user-data-dir=\"{user_data}\""));

    if debug {
        args.push(format!("--remote-debugging-port={debug_port}"));
        args.push("--remote-debugging-address=127.0.0.1".to_string());
    }

    if lean {
        args.extend(lean_flags());
    }

    Plan {
        exe: exe.to_string(),
        user_data: user_data.to_string(),
        args,
    }
}

/// One tick of the policy. Returns the line that goes to the console, or `None`
/// when there is nothing worth saying.
fn tick(user_data: &str, quiet: bool) -> Option<String> {
    let outcome = relief::run(std::path::Path::new(user_data), TARGET, false, false).ok()?;
    if quiet && outcome.demoted == 0 {
        return None;
    }
    Some(format!(
        "{} idle of {} — {} demoted — resident {} → {}  ({})",
        outcome.demoted,
        outcome.seen,
        outcome.demoted,
        report::mb(outcome.resident_before_mb),
        report::mb(outcome.resident_after_mb),
        report::delta(outcome.resident_after_mb - outcome.resident_before_mb)
    ))
}

/// Starts the engine and keeps the tick running until the browser is gone.
///
/// Two lifetimes are possible and both are normal:
/// - **owned** — the spawned process is the browser, and its exit is the end;
/// - **attached** — an instance was already running, so the spawn forwarded the
///   command line and exited within a second. The host then watches the pid tree
///   it did not create and leaves it alone when it ends.
///
/// Returns how many ticks were applied. `on_tick` is called with the line, so the
/// caller owns formatting and the tests can pass a closure.
pub fn supervise(
    plan: &Plan,
    tick_every: Duration,
    quiet: bool,
    mut on_tick: impl FnMut(&str),
) -> Result<u64, String> {
    let mut child = plan.spawn()?;

    // A second launch against a live profile forwards its arguments to the
    // instance that owns it and exits almost immediately. That is the browser's
    // documented behaviour, not a failure, so it is detected rather than
    // reported as one.
    let started = Instant::now();
    let mut attached = false;
    while started.elapsed() < Duration::from_secs(4) {
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            attached = !proc::find(TARGET).is_empty();
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    let mut ticks = 0u64;
    loop {
        std::thread::sleep(tick_every);

        if attached {
            if proc::find(TARGET).is_empty() {
                break;
            }
        } else if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            break;
        }

        if let Some(line) = tick(&plan.user_data, quiet) {
            ticks += 1;
            on_tick(&line);
        } else if !quiet {
            on_tick("browser is gone");
            break;
        }
    }

    Ok(ticks)
}

/// Text for `yc host --dry-run`: the exact start line and the exact cost.
pub fn describe(plan: &Plan, tick_every: Duration, lean: bool) -> Vec<String> {
    let mut out = Vec::new();
    out.push(format!("start:     {}", plan.command_line()));
    out.push(format!(
        "policy:    every {} s — demote renderers measured idle, trim them, restore on demand",
        tick_every.as_secs()
    ));
    if lean {
        out.push(
            "lean:      background machinery off (list below), extensions and sync untouched"
                .to_string(),
        );
        for flag in lean_flags() {
            out.push(format!("           {flag}"));
        }
    } else {
        out.push("lean:      off — the engine starts with its normal background set".to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan_for(debug: bool, lean: bool) -> Plan {
        plan(
            r"C:\Program Files\Yandex\YandexBrowser\Application\browser.exe",
            r"C:\Users\you\AppData\Local\Yandex\YandexBrowser\User Data",
            Preset::Compact,
            debug,
            lean,
            9222,
        )
    }

    #[test]
    fn plan_pins_the_profile_explicitly() {
        let p = plan_for(false, false);
        assert!(
            p.args.iter().any(|a| a.starts_with("--user-data-dir=")),
            "the profile must be explicit"
        );
        assert!(p.args.iter().any(|a| a.contains("User Data")));
    }

    #[test]
    fn plan_never_disables_extensions_or_sync() {
        for lean in [false, true] {
            let p = plan_for(false, lean);
            for arg in &p.args {
                assert!(!arg.contains("disable-extensions"), "extensions: {arg}");
                assert!(!arg.contains("disable-sync"), "sync: {arg}");
                assert!(!arg.contains("incognito"), "mode: {arg}");
                assert!(!arg.contains("disable-javascript"), "engine: {arg}");
            }
        }
    }

    #[test]
    fn debug_adds_loopback_only() {
        let p = plan_for(true, false);
        assert!(p.args.contains(&"--remote-debugging-port=9222".to_string()));
        assert!(p
            .args
            .contains(&"--remote-debugging-address=127.0.0.1".to_string()));
    }

    #[test]
    fn lean_does_not_change_the_preset() {
        let plain = plan_for(false, false);
        let lean = plan_for(false, true);
        assert!(lean.args.len() > plain.args.len());
        for arg in &plain.args {
            assert!(lean.args.contains(arg), "preset arg lost: {arg}");
        }
    }

    #[test]
    fn command_line_quotes_the_executable() {
        let p = plan_for(false, false);
        assert!(p.command_line().starts_with('"'));
        assert!(p.command_line().contains("browser.exe\""));
    }

    #[test]
    fn describe_names_the_cost_when_lean_is_on() {
        let p = plan_for(false, true);
        let lines = describe(&p, Duration::from_secs(120), true);
        let text = lines.join("\n");
        assert!(text.contains("--disable-component-update"));
        assert!(text.contains("extensions and sync untouched"));
    }
}
