//! `yc` — maintenance and RAM tooling for Yandex Browser.
//!
//! One binary, no dependencies beyond `windows-sys`, built to be read as much as
//! run. Every number it prints is measured on the machine it runs on.

mod bench;
mod cdp;
mod cli;
mod code;
mod console;
mod detect;
mod flags;
mod fork;
mod gui;
mod health;
mod host;
mod json;
mod mem;
mod port;
mod proc;
mod profile;
mod prune;
mod relief;
mod report;
mod schedule;
mod shortcuts;
mod smart;
mod stale;
mod trial;
mod tune;
mod watch;

use std::time::Duration;

use cli::{Command, VERSION};
use console::{Out, Paint};

/// The loopback port `yc flags --debug` and `yc relief --flush` agree on. Fixed
/// rather than random because the tool has to find it without a discovery scan;
/// a single well-known port that only listens on 127.0.0.1 is the smaller
/// surface than probing every listening socket on the machine.
const DEFAULT_DEBUG_PORT: u16 = 9222;

struct Ctx {
    exe: String,
    user_data: String,
    profile: String,
    out: Out,
}

fn resolve(cli_exe: &str, cli_user_data: &str) -> (String, String, Option<String>) {
    let install = detect::detect();
    let exe = if !cli_exe.is_empty() {
        cli_exe.to_string()
    } else {
        install.exe_string()
    };
    let user_data = if !cli_user_data.is_empty() {
        cli_user_data.to_string()
    } else {
        install.user_data_string()
    };
    (exe, user_data, install.version)
}

// ---------------------------------------------------------------- diagnose

fn cmd_report(target: &str, json: bool) {
    let mem_info = mem::read();
    let procs = proc::find(target);

    if json {
        let total: f64 = procs.iter().map(|p| p.working_set_mb).sum();
        let commit: f64 = procs.iter().map(|p| p.private_mb).sum();
        println!("{{");
        println!("  \"process_count\": {},", procs.len());
        println!("  \"resident_mb\": {total:.1},");
        println!("  \"private_mb\": {commit:.1},");
        if let Some(m) = &mem_info {
            println!("  \"system_load_pct\": {},", m.load_pct);
            println!("  \"system_free_mb\": {},", m.avail_mb);
        }
        println!("  \"processes\": [");
        for (i, p) in procs.iter().enumerate() {
            let comma = if i + 1 == procs.len() { "" } else { "," };
            println!(
                "    {{ \"pid\": {}, \"ppid\": {}, \"resident_mb\": {:.1}, \"private_mb\": {:.1} }}{comma}",
                p.pid, p.ppid, p.working_set_mb, p.private_mb
            );
        }
        println!("  ]");
        println!("}}");
        return;
    }

    report::header(&format!("Yandex Browser — {target}"));
    if let Some(m) = &mem_info {
        report::memory_line(m);
    }
    println!();
    report::process_table(&procs, target);

    if procs.is_empty() {
        println!("\n  Nothing to measure. Start the browser from: yc flags --out yandex-clean.cmd");
        return;
    }

    let total: f64 = procs.iter().map(|p| p.working_set_mb).sum();
    let commit: f64 = procs.iter().map(|p| p.private_mb).sum();
    let free_mb = mem_info.map(|m| m.avail_mb).unwrap_or(0);

    report::header("Verdict");
    println!(
        "  {} resident, {} committed, across {} processes.",
        report::mb(total),
        report::mb(commit),
        procs.len()
    );
    println!("  Resident is volatile: Windows hands pages back the moment you click a tab.");
    println!(
        "  Commit is the number that does not lie. It only moves when processes or work go away."
    );
    println!("  Next: yc health   |   yc bench   |   yc prune");
    let _ = free_mb;
}

fn cmd_health(ctx: &Ctx, json: bool) {
    let procs = proc::find("browser.exe");
    let mem_info = mem::read();
    let profile_info = if ctx.user_data.is_empty() {
        None
    } else {
        let path = std::path::Path::new(&ctx.user_data);
        if path.exists() {
            Some(profile::inspect(path))
        } else {
            None
        }
    };

    let report_card = health::evaluate(&procs, mem_info.as_ref(), profile_info.as_ref());

    if json {
        println!("{{");
        println!("  \"score\": {:.1},", report_card.score);
        println!("  \"grade\": \"{}\",", report_card.grade);
        println!("  \"signals\": [");
        for (i, s) in report_card.signals.iter().enumerate() {
            let comma = if i + 1 == report_card.signals.len() {
                ""
            } else {
                ","
            };
            println!(
                "    {{ \"name\": \"{}\", \"value\": \"{}\", \"score\": {:.1}, \"weight\": {:.2} }}{comma}",
                s.name, s.value, s.score, s.weight
            );
        }
        println!("  ]");
        println!("}}");
        return;
    }

    report::header(&format!("Browser Health — yc {VERSION}"));

    let grade_colour = if report_card.score >= 80.0 {
        Paint::Green
    } else if report_card.score >= 65.0 {
        Paint::Yellow
    } else {
        Paint::Red
    };

    println!(
        "  {}  {} {}",
        ctx.out
            .paint(Paint::Bold, &report::bar(report_card.score, 100.0, 24)),
        ctx.out
            .paint(grade_colour, &format!("{:>5.1}", report_card.score)),
        ctx.out.paint(grade_colour, report_card.grade),
    );
    println!();

    for s in &report_card.signals {
        let colour = if s.score >= 80.0 {
            Paint::Green
        } else if s.score >= 50.0 {
            Paint::Yellow
        } else {
            Paint::Red
        };
        println!(
            "  {}  {:<18} {:<28} weight {:.0}%",
            ctx.out.paint(colour, &report::bar(s.score, 100.0, 12)),
            s.name,
            s.value,
            s.weight * 100.0
        );
    }

    let worst = report_card.worst();
    if !worst.is_empty() {
        report::header("What to fix first");
        for s in worst.iter().take(4) {
            println!("  {}  {}", ctx.out.paint(Paint::Yellow, "→"), s.fix);
        }
    } else {
        println!();
        println!("  Nothing is dragging the score down. Keep the process count low.");
    }
}

fn cmd_doctor(ctx: &Ctx, version: &Option<String>) {
    report::header(&format!("yc {VERSION} — doctor"));

    if !ctx.exe.is_empty() && std::path::Path::new(&ctx.exe).exists() {
        let size = std::fs::metadata(&ctx.exe).map(|m| m.len()).unwrap_or(0);
        println!(
            "  browser.exe   OK        {} ({})",
            ctx.exe,
            report::bytes(size)
        );
    } else {
        println!("  browser.exe   MISSING   autodetection failed, pass --exe");
    }

    match version {
        Some(v) => println!("  version       {v}"),
        None => println!("  version       unknown (no versioned Application subdirectory)"),
    }

    if !ctx.user_data.is_empty() && std::path::Path::new(&ctx.user_data).exists() {
        println!("  User Data     OK        {}", ctx.user_data);
        let profiles = if std::path::Path::new(&ctx.user_data)
            .join(&ctx.profile)
            .join("Preferences")
            .exists()
        {
            "profile present"
        } else {
            "profile missing"
        };
        println!("  profile       {} ({profiles})", ctx.profile);
    } else {
        println!("  User Data     MISSING   pass --user-data");
    }

    println!(
        "  running       {}",
        if proc::is_running("browser.exe") {
            "yes — command-line flags need a cold start to apply"
        } else {
            "no — a cold start will apply the flags"
        }
    );

    let backup = std::path::Path::new(&ctx.user_data)
        .join(&ctx.profile)
        .join("Preferences.yc-backup");
    if backup.exists() {
        println!("  tune backup   present, revert with: yc tune --revert");
    }

    if let Some(m) = mem::read() {
        println!();
        report::memory_line(&m);
    }

    if let Ok(out) = std::process::Command::new("sc")
        .args(["query", "YandexBrowserService"])
        .output()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        let state = if text.contains("RUNNING") {
            "RUNNING (auto-updater)"
        } else {
            "stopped"
        };
        println!("  updater svc   {state}");
    }
}

// ---------------------------------------------------------------- fix

fn cmd_trim(ctx: &Ctx, cfg: &Command) {
    let Command::Trim {
        target,
        once,
        interval,
        pressure,
        min_free_mb,
        dry_run,
        quiet,
        idle_only,
        cpu_threshold,
        window_ms,
    } = cfg
    else {
        return;
    };

    let prefix = if *dry_run { "[dry] " } else { "" };
    let _ = ctx;

    loop {
        let Some(m) = mem::read() else {
            eprintln!("GlobalMemoryStatusEx failed");
            std::process::exit(1);
        };

        let pressured = m.load_pct >= *pressure || m.avail_mb < *min_free_mb;

        if pressured || *once {
            if *idle_only {
                let loads = smart::measure(target, Duration::from_millis(*window_ms));
                let idle: Vec<u32> = loads
                    .iter()
                    .filter(|p| p.is_idle(*cpu_threshold, 8.0))
                    .map(|p| p.pid)
                    .collect();
                let busy = loads.len() - idle.len();
                let r = proc::trim_pids(&idle, *dry_run);
                if !quiet {
                    println!(
                        "{prefix}{}  RAM {}%  free {}  idle {}/{} ({busy} busy, skipped)  released ~{}",
                        if pressured { "pressure" } else { "forced  " },
                        m.load_pct,
                        report::bytes(m.avail_mb * 1024 * 1024),
                        r.trimmed,
                        loads.len(),
                        report::mb(r.released_mb)
                    );
                }
            } else {
                let r = proc::trim(target, *dry_run);
                if !quiet {
                    println!(
                        "{prefix}{}  RAM {}%  free {}  →  trimmed {}/{}  released ~{}",
                        if pressured { "pressure" } else { "forced  " },
                        m.load_pct,
                        report::bytes(m.avail_mb * 1024 * 1024),
                        r.trimmed,
                        r.seen,
                        report::mb(r.released_mb)
                    );
                }
            }
        } else if !quiet {
            println!(
                "{prefix}idle      RAM {}%  free {}  below threshold ({pressure}% / {min_free_mb} MB)",
                m.load_pct,
                report::bytes(m.avail_mb * 1024 * 1024)
            );
        }

        if *once {
            return;
        }
        std::thread::sleep(Duration::from_secs(*interval));
    }
}

fn cmd_flags(ctx: &Ctx, preset: flags::Preset, out: Option<String>, debug: bool) {
    let exe = if ctx.exe.is_empty() {
        r"C:\Program Files\Yandex\YandexBrowser\Application\browser.exe".to_string()
    } else {
        ctx.exe.clone()
    };
    let extra = if debug {
        flags::debug_arguments(&ctx.user_data, DEFAULT_DEBUG_PORT)
    } else {
        String::new()
    };

    match out {
        Some(path) => {
            let mut body = flags::launcher_script(&exe, preset);
            if debug {
                // The generated script ends with a newline; splice the extra
                // arguments onto the `start` line instead of adding a second one.
                body = body.trim_end().to_string();
                body.push(' ');
                body.push_str(&extra);
                body.push_str("\r\n");
            }
            match std::fs::write(&path, body) {
                Ok(()) => println!("wrote {path}  (preset: {})", preset.name()),
                Err(e) => {
                    eprintln!("cannot write {path}: {e}");
                    std::process::exit(1);
                }
            }
        }
        None => {
            println!("preset: {}\n", preset.name());
            let line = flags::command_line(&exe, preset);
            if debug {
                println!("{line} {extra}");
            } else {
                println!("{line}");
            }
        }
    }
    println!();
    for note in flags::notes(preset) {
        println!("  • {note}");
    }
    if debug {
        println!();
        println!(
            "  • --debug opens a DevTools socket on 127.0.0.1:{DEFAULT_DEBUG_PORT}. Any local process that can reach loopback can drive the browser through it while it runs. That is the price of `yc relief --flush`."
        );
    }
}

fn cmd_prune(ctx: &Ctx, level: prune::Level, apply: bool, backup: bool, json: bool, all: bool) {
    if ctx.user_data.is_empty() {
        eprintln!("User Data not found. Pass --user-data.");
        std::process::exit(1);
    }

    let user_data = std::path::Path::new(&ctx.user_data);
    let plan = if all {
        prune::plan_all(user_data, level)
    } else {
        prune::plan(user_data, &ctx.profile, level)
    };
    let scope = if all {
        let names = prune::profiles(user_data);
        if names.is_empty() {
            "all profiles".to_string()
        } else {
            format!("all profiles ({})", names.join(", "))
        }
    } else {
        format!("profile {}", ctx.profile)
    };

    if !apply {
        if json {
            println!(
                "{{ \"level\": \"{}\", \"total_bytes\": {}, \"targets\": [",
                level.name(),
                plan.total_bytes
            );
            for (i, t) in plan.targets.iter().enumerate() {
                let comma = if i + 1 == plan.targets.len() { "" } else { "," };
                println!(
                    "  {{ \"label\": \"{}\", \"bytes\": {} }}{comma}",
                    t.label.replace('\\', "\\\\"),
                    t.bytes
                );
            }
            println!("]}}");
            return;
        }

        report::header(&format!("Prune plan — level: {}, {}", level.name(), scope));
        if plan.targets.is_empty() {
            println!("  Nothing to remove.");
            return;
        }
        for t in &plan.targets {
            println!("  {:>9}  {}", report::bytes(t.bytes), t.label);
        }
        println!();
        println!(
            "  Total: {} across {} directories.",
            report::bytes(plan.total_bytes),
            plan.targets.len()
        );
        println!(
            "  Dry run. Re-run with --apply to delete, or --apply --backup to move to %TEMP%."
        );
        return;
    }

    if proc::is_running("browser.exe") && is_live_profile(&ctx.user_data) {
        eprintln!("Refusing: browser.exe is running. Close it — Chromium keeps these files open.");
        eprintln!("Locked files would be skipped and the delete would be partial.");
        eprintln!("Working on a copy? Point --user-data at it and this guard steps aside.");
        std::process::exit(1);
    }

    let backup_root = std::env::temp_dir().join(format!(
        "yandex-clean-backup-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    ));

    let result = prune::run(&plan, backup, &backup_root);

    if json {
        println!(
            "{{ \"removed\": {}, \"failed\": {}, \"freed_bytes\": {} }}",
            result.removed, result.failed, result.freed_bytes
        );
    } else {
        report::header("Prune result");
        println!(
            "  Removed {} of {} directories, freed {}.",
            result.removed,
            plan.targets.len(),
            report::bytes(result.freed_bytes)
        );
        if result.failed > 0 {
            println!(
                "  {} directories could not be removed (permissions or locks).",
                result.failed
            );
        }
        if backup {
            println!("  Backup kept at: {}", backup_root.display());
        }
        println!("  Sites reload slower once, then it is back to normal.");
    }
}

fn cmd_tune(ctx: &Ctx, mode: tune::Mode, dry_run: bool, revert: bool) {
    if ctx.user_data.is_empty() {
        eprintln!("User Data not found. Pass --user-data.");
        std::process::exit(1);
    }
    let user_data = std::path::Path::new(&ctx.user_data);

    if revert {
        if tune::revert(user_data, &ctx.profile) {
            println!("Restored Preferences from the .yc-backup copy.");
        } else {
            eprintln!("No backup found for profile {}.", ctx.profile);
            std::process::exit(1);
        }
        return;
    }

    if proc::is_running("browser.exe") && is_live_profile(&ctx.user_data) {
        eprintln!("Refusing: close the browser first. Chromium rewrites Preferences on exit.");
        eprintln!("Working on a copy? Point --user-data at it and this guard steps aside.");
        std::process::exit(1);
    }

    let changes = tune::apply(user_data, &ctx.profile, mode, dry_run);
    if changes.is_empty() {
        eprintln!("Could not read Preferences for profile {}.", ctx.profile);
        std::process::exit(1);
    }

    report::header(&format!(
        "Preferences tune — profile {}, mode {}",
        ctx.profile,
        if mode == tune::Mode::Balanced {
            "balanced"
        } else {
            "aggressive"
        }
    ));

    for c in &changes {
        let status = if c.applied {
            ctx.out.paint(Paint::Green, "set   ")
        } else {
            ctx.out.paint(Paint::Yellow, "skip  ")
        };
        println!("  {status} {:<46} {}", c.path.join("."), c.note);
        if dry_run {
            if let Some(before) = &c.before {
                println!("         was: {}", truncate(before, 72));
            }
            println!("         new: {}", truncate(c.raw, 72));
        }
    }

    if dry_run {
        println!();
        println!("  Dry run. Nothing written. Drop --dry-run to apply.");
    } else {
        println!();
        println!("  Written. Backup: Preferences.yc-backup — undo with: yc tune --revert");
        println!("  Start the browser and check yandex://settings/performance.");
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max).collect();
        format!("{head}…")
    }
}

/// True when the `--user-data` path is the profile the running browser owns.
/// A copy elsewhere is fair game: that is how you test this safely.
fn is_live_profile(user_data: &str) -> bool {
    let live = detect::detect().user_data_string();
    if live.is_empty() {
        return false;
    }
    let a = std::fs::canonicalize(user_data).ok();
    let b = std::fs::canonicalize(&live).ok();
    match (a, b) {
        (Some(a), Some(b)) => a == b,
        _ => user_data.eq_ignore_ascii_case(&live),
    }
}

fn cmd_bench(_ctx: &Ctx, settle_ms: u64, json: bool) {
    let settle = Duration::from_millis(settle_ms);
    println!(
        "Measuring, trimming, then waiting {} for the browser to pull pages back…",
        format_args!("{settle_ms} ms")
    );
    let b = bench::run("browser.exe", settle);

    if json {
        println!("{{");
        println!(
            "  \"before\": {{ \"processes\": {}, \"resident_mb\": {:.1}, \"private_mb\": {:.1} }},",
            b.before.processes, b.before.resident_mb, b.before.commit_mb
        );
        println!(
            "  \"after\": {{ \"processes\": {}, \"resident_mb\": {:.1}, \"private_mb\": {:.1} }},",
            b.after.processes, b.after.resident_mb, b.after.commit_mb
        );
        println!("  \"settled\": {{ \"processes\": {}, \"resident_mb\": {:.1}, \"private_mb\": {:.1} }},",
            b.later.processes, b.later.resident_mb, b.later.commit_mb);
        println!("  \"released_mb\": {:.1},", b.released_mb);
        println!("  \"trim_duration_ms\": {}", b.duration.as_millis());
        println!("}}");
        return;
    }

    report::header("Benchmark — trim");
    println!();
    println!(
        "  {:<22} {:>12} {:>12} {:>12}",
        "", "BEFORE", "AFTER", "+SETTLE"
    );
    println!(
        "  {:<22} {:>12} {:>12} {:>12}",
        "Resident (Working Set)",
        report::mb(b.before.resident_mb),
        report::mb(b.after.resident_mb),
        report::mb(b.later.resident_mb)
    );
    println!(
        "  {:<22} {:>12} {:>12} {:>12}",
        "Private commit",
        report::mb(b.before.commit_mb),
        report::mb(b.after.commit_mb),
        report::mb(b.later.commit_mb)
    );
    println!(
        "  {:<22} {:>12} {:>12} {:>12}",
        "Processes", b.before.processes, b.after.processes, b.later.processes
    );
    println!();

    let returned = (b.later.resident_mb - b.after.resident_mb).max(0.0);
    let commit_delta = b.later.commit_mb - b.before.commit_mb;

    println!("  Trim pass took {} ms.", b.duration.as_millis());
    println!("  Released {} of resident.", report::mb(b.released_mb));
    println!(
        "  After {} ms the browser had pulled back {} — {} of the release survived.",
        b.settled_ms,
        report::mb(returned),
        if b.released_mb > 0.0 {
            format!("{:.0}%", 100.0 * (b.released_mb - returned) / b.released_mb)
        } else {
            "n/a".to_string()
        }
    );
    println!(
        "  System free RAM: {} before, {} after the settle.",
        report::bytes(b.before.free_mb * 1024 * 1024),
        report::bytes(b.later.free_mb * 1024 * 1024)
    );
    println!(
        "  Commit moved by {} — trimming does not reduce real allocation, and should not pretend to.",
        format_args!("{:+.0} MB", commit_delta)
    );
    println!();
    println!(
        "  A trim is a pause, not a cure. The cure is fewer processes: yc flags --preset balanced"
    );
}

// ---------------------------------------------------------------- relief

fn cmd_relief(ctx: &Ctx, flush: bool, restore: bool, dry_run: bool, json: bool) {
    if restore {
        match relief::restore("browser.exe") {
            Ok(count) => {
                println!("Returned {count} browser processes to normal memory priority.");
                println!("Nothing was closed and no tab was touched.");
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return;
    }

    if ctx.user_data.is_empty() || !std::path::Path::new(&ctx.user_data).exists() {
        eprintln!("User Data not found. Pass --user-data.");
        std::process::exit(1);
    }

    let user_data = std::path::Path::new(&ctx.user_data);

    if flush && !relief::endpoint_ready(user_data) && !json {
        println!(
            "No DevTools endpoint: the running browser was not launched with --remote-debugging-port."
        );
        println!("Renderer caches will stay as they are. To enable it, write a shortcut with:");
        println!();
        println!(
            "  yc shortcut --desktop --preset compact --debug    (port {DEFAULT_DEBUG_PORT}, loopback only)"
        );
        println!();
    }

    let outcome = match relief::run(user_data, "browser.exe", dry_run, flush) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    if json {
        let targets: Vec<String> = outcome
            .targets
            .iter()
            .map(|t| format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\"")))
            .collect();
        println!("{{");
        println!("  \"dry_run\": {dry_run},");
        println!("  \"seen\": {},", outcome.seen);
        println!("  \"idle\": {},", outcome.demoted);
        println!("  \"busy\": {},", outcome.busy);
        println!("  \"flushed\": {},", outcome.flushed);
        println!("  \"flush_failed\": {},", outcome.failed);
        println!("  \"commit_before_mb\": {:.1},", outcome.commit_before_mb);
        println!("  \"commit_after_mb\": {:.1},", outcome.commit_after_mb);
        println!(
            "  \"resident_before_mb\": {:.1},",
            outcome.resident_before_mb
        );
        println!("  \"resident_after_mb\": {:.1},", outcome.resident_after_mb);
        println!("  \"targets\": [{}]", targets.join(", "));
        println!("}}");
        return;
    }

    report::header(&format!(
        "Relief — browser.exe, idle window {} ms",
        relief::IDLE_WINDOW.as_millis()
    ));

    println!(
        "  processes   {} seen — {} idle, {} using CPU (left alone)",
        outcome.seen, outcome.demoted, outcome.busy
    );
    if dry_run {
        println!("  priority    would demote {} to very low", outcome.demoted);
    } else {
        println!(
            "  priority    {} demoted to very low, reversible with --restore",
            outcome.demoted
        );
    }

    if flush {
        println!(
            "  flushed     {} pages, {} refused",
            outcome.flushed, outcome.failed
        );
        if !outcome.targets.is_empty() {
            let shown: Vec<String> = outcome.targets.iter().take(8).cloned().collect();
            let more = outcome.targets.len().saturating_sub(shown.len());
            let tail = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            println!("  targets     {}{tail}", shown.join(", "));
        }
    }

    if dry_run {
        println!();
        println!(
            "  idle pages  {} resident held by processes nobody is using",
            report::mb(outcome.idle_resident_mb)
        );
        println!("  Dry run: nothing was changed. Drop --dry-run to apply.");
        return;
    }

    // A pass that frees nothing is not a failure — the renderers may simply
    // have been already thin — but printing "-0 MB" would hide that.
    let trend = |before: f64, after: f64, freed: f64| {
        if freed > 0.0 {
            format!("-{}", report::mb(freed))
        } else if after > before {
            format!("+{}", report::mb(after - before))
        } else {
            "no change".to_string()
        }
    };

    println!();
    println!(
        "  commit      {} → {}   {}",
        report::mb(outcome.commit_before_mb),
        report::mb(outcome.commit_after_mb),
        trend(
            outcome.commit_before_mb,
            outcome.commit_after_mb,
            outcome.commit_freed_mb()
        )
    );
    println!(
        "  resident    {} → {}   {}",
        report::mb(outcome.resident_before_mb),
        report::mb(outcome.resident_after_mb),
        trend(
            outcome.resident_before_mb,
            outcome.resident_after_mb,
            outcome.resident_freed_mb()
        )
    );
}
// ---------------------------------------------------------------- port

/// Answers "what can actually be carried to a different engine" with a tool.
///
/// Reads the three things a switch would otherwise destroy — bookmark tree,
/// visited URLs, installed extension ids — and writes them as files any browser
/// can import. The profile is opened read-only; the output goes to `--out`.
fn cmd_port(ctx: &Ctx, out: &str, export: bool, json: bool, limit: usize) {
    if ctx.user_data.is_empty() || !std::path::Path::new(&ctx.user_data).exists() {
        eprintln!("User Data not found. Pass --user-data.");
        std::process::exit(1);
    }
    let user_data = std::path::Path::new(&ctx.user_data);
    let data = port::collect(user_data, &ctx.profile, limit);

    if json {
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        println!("{{");
        println!("  \"profile\": \"{}\",", esc(&ctx.profile));
        println!("  \"bookmarks\": {},", data.bookmarks.len());
        println!("  \"history_urls\": {},", data.history.len());
        println!("  \"history_bytes\": {},", data.history_bytes);
        println!("  \"extensions\": {},", data.extensions.len());
        println!("  \"exported\": {export}");
        println!("}}");
        return;
    }

    report::header("Port — what a different engine can inherit");
    println!("  profile     {}", ctx.profile);
    println!(
        "  bookmarks   {} links in {} folders",
        data.bookmarks.len(),
        {
            let mut folders: Vec<&str> = data.bookmarks.iter().map(|b| b.folder.as_str()).collect();
            folders.sort_unstable();
            folders.dedup();
            folders.len()
        }
    );
    println!(
        "  history     {} distinct URLs recovered from {}",
        data.history.len(),
        report::mb(data.history_bytes as f64 / (1024.0 * 1024.0))
    );
    println!("  extensions  {}", data.extensions.len());
    for e in &data.extensions {
        println!("              {:<34} {:<12} {}", e.id, e.version, e.name);
    }
    println!();
    println!("  Not recoverable from this profile, by design of the store:");
    println!("    passwords   Login Data is absent — they live in the Yandex account");
    println!("    cookies     encrypted with an app-bound key, unreadable without the engine");
    println!("    sessions    tabs, IndexedDB and Local Storage are engine-private formats");

    if !export {
        println!();
        println!(
            "  Dry run. Re-run with --export to write the files, --out <dir> to choose where."
        );
        return;
    }

    match port::write_all(std::path::Path::new(out), &data) {
        Ok(paths) => {
            println!();
            println!("  Written:");
            for p in paths {
                println!("    {}", p.display());
            }
            println!();
            println!("  bookmarks.html imports into any browser: Chrome, Firefox, Servo shell.");
            println!("  history.tsv and extensions.tsv are for your records, not for import.");
        }
        Err(e) => {
            eprintln!("cannot write to {out}: {e}");
            std::process::exit(1);
        }
    }
}

// ---------------------------------------------------------------- host

/// Starts the browser as a supervised child and keeps the memory policy running
/// for as long as it lives.
///
/// This is the command that turns the whole tool into "your browser": the same
/// executable, the same `User Data` directory, so passwords, cookies, extensions
/// and the account are not migrated — they are simply still there — while the
/// process model is decided by the flags and the tick instead of by whatever
/// Yandex chose.
fn cmd_host(
    ctx: &Ctx,
    preset: flags::Preset,
    interval: u64,
    lean: bool,
    debug: bool,
    dry_run: bool,
    quiet: bool,
) {
    let exe = if ctx.exe.is_empty() {
        eprintln!("browser.exe not found. Pass --exe.");
        std::process::exit(1);
    } else {
        ctx.exe.clone()
    };
    if ctx.user_data.is_empty() || !std::path::Path::new(&ctx.user_data).exists() {
        eprintln!("User Data not found. Pass --user-data.");
        std::process::exit(1);
    }
    if interval < 15 {
        eprintln!("--interval must be at least 15 seconds: the idle window is 800 ms and a");
        eprintln!("tick more frequent than that would measure itself instead of the browser.");
        std::process::exit(1);
    }

    let plan = host::plan(
        &exe,
        &ctx.user_data,
        preset,
        debug,
        lean,
        DEFAULT_DEBUG_PORT,
    );
    let tick = Duration::from_secs(interval);

    if dry_run {
        report::header("Host — what would start");
        for line in host::describe(&plan, tick, lean) {
            println!("  {line}");
        }
        println!();
        println!("  Dry run: nothing was started.");
        return;
    }

    if !quiet {
        report::header("Host");
        println!("  engine      {exe}");
        println!(
            "  profile     {}  (same directory, nothing migrated)",
            ctx.user_data
        );
        println!("  preset      {}", preset.name());
        println!("  policy      every {interval} s");
        println!("  lean        {}", if lean { "on" } else { "off" });
        println!();
    }

    let result = host::supervise(&plan, tick, quiet, |line| {
        println!("  {}   {line}", report::clock());
    });

    match result {
        Ok(ticks) => {
            if !quiet {
                println!();
                println!("  Browser exited. {ticks} policy ticks applied.");
                println!("  Memory priority stays as it was set; `yc relief --restore` undoes it.");
            }
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

// ---------------------------------------------------------------- stale

fn cmd_stale(ctx: &Ctx, min_age_days: u64, apply: bool, json: bool) {
    if ctx.user_data.is_empty() || !std::path::Path::new(&ctx.user_data).exists() {
        eprintln!("User Data not found. Pass --user-data.");
        std::process::exit(1);
    }

    let user_data = std::path::Path::new(&ctx.user_data);
    let plan = stale::plan(user_data, &ctx.profile, min_age_days);

    if json && !apply {
        println!(
            "{{ \"min_age_days\": {min_age_days}, \"total_bytes\": {}, \"findings\": [",
            plan.total_bytes
        );
        for (i, f) in plan.findings.iter().enumerate() {
            let comma = if i + 1 == plan.findings.len() {
                ""
            } else {
                ","
            };
            println!(
                "  {{ \"label\": \"{}\", \"kind\": \"{}\", \"bytes\": {}, \"files\": {} }}{comma}",
                f.label.replace('\\', "\\\\").replace('"', "\\\""),
                f.kind.label(),
                f.bytes,
                f.files
            );
        }
        println!("]}}");
        return;
    }

    report::header(&format!(
        "Leftovers — profile {}, age gate {} days",
        ctx.profile, min_age_days
    ));

    if plan.findings.is_empty() {
        println!("  Nothing aged out. Extension folders, dumps and spools are all current.");
        return;
    }

    for f in &plan.findings {
        println!(
            "  {:>9}  {:<14} {}",
            report::bytes(f.bytes),
            f.kind.label(),
            f.label
        );
    }
    println!();
    println!(
        "  Total: {} in {} findings.",
        report::bytes(plan.total_bytes),
        plan.findings.len()
    );

    if !apply {
        println!("  Dry run. Re-run with --apply to delete.");
        println!("  The newest version of every extension is never proposed.");
        return;
    }

    if proc::is_running("browser.exe") && is_live_profile(&ctx.user_data) {
        eprintln!("Refusing: close the browser. It rewrites Preferences on exit, so the");
        eprintln!("reference check would run against a file it is about to replace.");
        eprintln!("Working on a copy? Point --user-data at it and this guard steps aside.");
        std::process::exit(1);
    }

    let result = stale::run(&plan);
    println!();
    println!(
        "  Removed {} of {} findings, freed {}.",
        result.removed,
        plan.findings.len(),
        report::bytes(result.freed_bytes)
    );
    if result.failed > 0 {
        println!(
            "  {} could not be removed (locked or permission denied) — skipped, not partially written.",
            result.failed
        );
    }
    println!("  Every extension in use keeps its current version. Restart is not needed.");
}

// ---------------------------------------------------------------- schedule

fn cmd_schedule(interval: u64, apply: bool, remove: bool) {
    if remove {
        match schedule::delete() {
            Ok(()) => {
                println!("Removed scheduled task '{}'.", schedule::task_name());
            }
            Err(e) => {
                eprintln!("cannot remove '{}': {e}", schedule::task_name());
                std::process::exit(1);
            }
        }
        return;
    }

    // The task runs *this* binary, not the browser: trimming is what has to be
    // running at logon, and the browser must not be started by a background job.
    let yc = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "yc.exe".to_string());

    report::header(&format!("Scheduled task — {}", schedule::task_name()));
    match schedule::query() {
        Some(status) => println!("  state     {status}"),
        None => println!("  state     not registered"),
    }
    println!();

    if !apply {
        println!("  Would run at every logon as the current user, limited privileges:");
        println!("    {}", schedule::command_line(&yc, interval));
        println!();
        println!("  Dry run. Add --apply to register it. No administrator rights needed.");
        return;
    }

    match schedule::create(&yc, interval) {
        Ok(()) => {
            println!("  registered  {}", schedule::task_name());
            println!("  action      {yc} trim --idle --quiet --interval {interval}");
            println!("  trigger     at logon, /RL LIMITED — no UAC prompt");
            println!();
            println!("  Remove with: yc schedule --remove");
        }
        Err(e) => {
            eprintln!("cannot register '{}': {e}", schedule::task_name());
            std::process::exit(1);
        }
    }
}

// ---------------------------------------------------------------- trial
fn cmd_trial(ctx: &Ctx, preset: flags::Preset, settle_ms: u64, json: bool, force: bool) {
    if ctx.exe.is_empty() || !std::path::Path::new(&ctx.exe).exists() {
        eprintln!("browser.exe not found. Pass --exe.");
        std::process::exit(1);
    }

    // The trial starts real browser processes. If one is already running the two
    // instances compete for RAM and the numbers describe the interference, not
    // the flag set. It is also the case where a stray teardown could touch
    // windows that belong to the user's own session, so it is refused by
    // default rather than merely warned about.
    if proc::is_running("browser.exe") && !force {
        eprintln!("Refusing: browser.exe is already running.");
        eprintln!("Close the browser and run the trial again — two instances on one");
        eprintln!("machine share nothing but they do share the ruler.");
        eprintln!("Testing an isolated copy? Start with --user-data on that copy.");
        eprintln!("Override only if you know the running instance is not in the way: --force");
        std::process::exit(1);
    }

    let arms = [
        trial::Arm {
            label: "stock".to_string(),
            preset: None,
        },
        trial::Arm {
            label: "compact".to_string(),
            preset: Some(flags::Preset::Compact),
        },
        trial::Arm {
            label: preset.name().to_string(),
            preset: Some(preset),
        },
    ];
    let settle = Duration::from_millis(settle_ms);
    let urls = &trial::DEFAULT_URLS[..];

    if !json {
        println!();
        println!("  Three cold starts, same pages, same machine, throwaway profiles.");
        println!("  Each arm opens one temporary browser window with 12 tabs, then closes");
        println!("  only that instance. Your own profile and open browser are not touched.");
        println!("  Duration: about {} seconds.", settle_ms * 3 / 1000 + 30);
        println!();
    }

    let results = trial::compare(&ctx.exe, &arms, urls, settle, &mut |label, index, total| {
        if !json {
            println!("  [{index}/{total}] {label} — loading pages, then measuring…");
        }
    });

    if json {
        println!(
            "{{ \"settle_ms\": {settle_ms}, \"pages\": {}, \"arms\": [",
            urls.len()
        );
        for (i, r) in results.iter().enumerate() {
            let comma = if i + 1 == results.len() { "" } else { "," };
            println!(
                "  {{ \"label\": \"{}\", \"processes\": {}, \"resident_mb\": {:.1}, \"commit_mb\": {:.1}, \"peak_commit_mb\": {:.1} }}{comma}",
                r.label, r.processes, r.resident_mb, r.commit_mb, r.peak_commit_mb
            );
        }
        println!("]}}");
        return;
    }

    trial::print(&results, settle, urls.len());
}

fn cmd_shortcut(
    ctx: &Ctx,
    preset: flags::Preset,
    path: Option<String>,
    desktop: bool,
    debug: bool,
) {
    let exe = if ctx.exe.is_empty() {
        eprintln!("browser.exe not found. Pass --exe.");
        std::process::exit(1);
    } else {
        ctx.exe.clone()
    };

    let arguments = if debug {
        format!(
            "{} {}",
            flags::arguments(preset),
            flags::debug_arguments(&ctx.user_data, DEFAULT_DEBUG_PORT)
        )
    } else {
        flags::arguments(preset)
    };

    let target = match path {
        Some(p) => std::path::PathBuf::from(p),
        None => {
            let dir = if desktop {
                shortcuts::desktop_dir()
            } else {
                None
            };
            let dir = dir.unwrap_or_else(|| {
                std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
            });
            dir.join(format!("Yandex Browser ({})", preset.name()))
        }
    };
    let target = if target.extension().map(|e| e.eq_ignore_ascii_case("lnk")) == Some(true) {
        target
    } else {
        target.with_extension("lnk")
    };

    let workdir = std::path::Path::new(&exe)
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_default();

    let description = format!(
        "Yandex Browser, {} preset — written by yandex-clean",
        preset.name()
    );

    match shortcuts::create(
        &target.display().to_string(),
        &exe,
        &arguments,
        &workdir,
        &description,
    ) {
        Ok(()) => {
            println!("wrote {}", target.display());
            println!();
            println!("  Target:    {exe}");
            println!("  Arguments: {arguments}");
        }
        Err(e) => {
            eprintln!("cannot write {}: {e}", target.display());
            std::process::exit(1);
        }
    }

    println!();
    for note in flags::notes(preset) {
        println!("  • {note}");
    }
}

// ---------------------------------------------------------------- main

fn main() {
    let args: Vec<String> = std::env::args().collect();

    let parsed = match cli::parse(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("yc: {e}\n");
            print!("{}", cli::usage());
            std::process::exit(2);
        }
    };

    let (exe, user_data, version) = resolve(&parsed.exe, &parsed.user_data);
    let ctx = Ctx {
        exe,
        user_data,
        profile: parsed.profile.clone(),
        out: Out::new(),
    };

    match &parsed.command {
        Command::Help => print!("{}", cli::usage()),
        Command::Report { target, json } => cmd_report(target, *json),
        Command::Health { json } => cmd_health(&ctx, *json),
        Command::Doctor => cmd_doctor(&ctx, &version),
        Command::Trim { .. } => cmd_trim(&ctx, &parsed.command),
        Command::Flags { preset, out, debug } => cmd_flags(&ctx, *preset, out.clone(), *debug),
        Command::Prune {
            level,
            apply,
            backup,
            json,
            all,
        } => cmd_prune(&ctx, *level, *apply, *backup, *json, *all),
        Command::Tune {
            mode,
            dry_run,
            revert,
            ..
        } => cmd_tune(&ctx, *mode, *dry_run, *revert),
        Command::Bench { settle_ms, json } => cmd_bench(&ctx, *settle_ms, *json),
        Command::Watch { interval_ms } => {
            watch::run("browser.exe", Duration::from_millis(*interval_ms))
        }
        Command::Gui => {
            std::process::exit(gui::run());
        }
        Command::Trial {
            settle_ms,
            preset,
            json,
            force,
        } => cmd_trial(&ctx, *preset, *settle_ms, *json, *force),
        Command::Shortcut {
            preset,
            path,
            desktop,
            debug,
        } => cmd_shortcut(&ctx, *preset, path.clone(), *desktop, *debug),
        Command::Relief {
            flush,
            restore,
            dry_run,
            json,
        } => cmd_relief(&ctx, *flush, *restore, *dry_run, *json),
        Command::Host {
            preset,
            interval,
            lean,
            debug,
            dry_run,
            quiet,
        } => cmd_host(&ctx, *preset, *interval, *lean, *debug, *dry_run, *quiet),
        Command::Stale {
            min_age_days,
            apply,
            json,
        } => cmd_stale(&ctx, *min_age_days, *apply, *json),
        Command::Port {
            out,
            export,
            json,
            limit,
        } => cmd_port(&ctx, out, *export, *json, *limit),
        Command::Fork { out, json } => {
            let root = std::path::Path::new(&ctx.user_data);
            if ctx.user_data.is_empty() || !root.exists() {
                eprintln!("User Data not found. Pass --user-data.");
                std::process::exit(1);
            }
            if let Err(e) = fork::cmd_fork(root, &ctx.profile, out, *json) {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        Command::Code {
            action,
            target,
            pattern,
            from,
            to,
            apply,
            limit,
            json,
        } => {
            let target = target.as_deref();
            match action {
                cli::CodeAction::Info => code::cmd_info(target, *json),
                cli::CodeAction::Modules => code::cmd_modules(target, *json),
                cli::CodeAction::Strings => {
                    if pattern.is_empty() {
                        eprintln!("code strings: pass a pattern");
                    } else {
                        code::cmd_strings(target, pattern, *limit, *json);
                    }
                }
                cli::CodeAction::Patch => {
                    if from.is_empty() || to.is_empty() {
                        eprintln!("code patch: pass <old> <new>, equal length");
                    } else {
                        code::cmd_patch(target, from, to, *apply);
                    }
                }
            }
        }
        Command::Schedule {
            interval,
            apply,
            remove,
        } => cmd_schedule(*interval, *apply, *remove),
        Command::Audit => {
            if ctx.user_data.is_empty() || !std::path::Path::new(&ctx.user_data).exists() {
                eprintln!("User Data not found. Pass --user-data.");
                std::process::exit(1);
            }
            report::header("Profile audit");
            let info = profile::inspect(std::path::Path::new(&ctx.user_data));
            report::audit_report(&info);
        }
    }
}
