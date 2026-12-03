//! `yc` — make Yandex Browser stop eating RAM.
//!
//! Four commands, no dependencies beyond `windows-sys`, one binary.

mod cli;
mod flags;
mod mem;
mod proc;
mod profile;
mod report;

use std::time::Duration;

use cli::{Command, VERSION};

fn cmd_report(target: &str, json: bool) {
    let mem_info = mem::read();
    let procs = proc::find(target);

    if json {
        let total: f64 = procs.iter().map(|p| p.working_set_mb).sum();
        let commit: f64 = procs.iter().map(|p| p.private_mb).sum();
        println!("{{");
        println!("  \"process_count\": {},", procs.len());
        println!("  \"resident_mb\": {:.1},", total);
        println!("  \"private_mb\": {:.1},", commit);
        if let Some(m) = &mem_info {
            println!("  \"system_load_pct\": {},", m.load_pct);
            println!("  \"system_free_mb\": {},", m.avail_mb);
        }
        println!("  \"processes\": [");
        for (i, p) in procs.iter().enumerate() {
            let comma = if i + 1 == procs.len() { "" } else { "," };
            println!(
                "    {{ \"pid\": {}, \"ppid\": {}, \"name\": \"{}\", \"resident_mb\": {:.1}, \"private_mb\": {:.1} }}{comma}",
                p.pid, p.ppid, p.name, p.working_set_mb, p.private_mb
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
        println!("\n  Nothing to measure. Start the browser with: yc flags --out yandex-clean.cmd");
        return;
    }

    let total: f64 = procs.iter().map(|p| p.working_set_mb).sum();
    let free_mb = mem_info.map(|m| m.avail_mb).unwrap_or(0) as f64;

    report::header("Verdict");
    println!(
        "  The browser holds {} resident across {} processes. That is {} of your free RAM.",
        report::mb(total),
        procs.len(),
        if free_mb > 0.0 {
            format!("{:.0}%", (total / free_mb) * 100.0)
        } else {
            "an unknown share".to_string()
        }
    );
    if procs.len() > 12 {
        println!(
            "  Process count is the problem, not one greedy process: closing tabs beats any flag."
        );
    }
    println!("  Next: yc trim --once   |   yc flags --out yandex-clean.cmd   |   yc audit");
}

fn cmd_trim(
    target: &str,
    once: bool,
    interval: u64,
    pressure: u32,
    min_free_mb: u64,
    dry_run: bool,
    quiet: bool,
) {
    let prefix = if dry_run { "[dry] " } else { "" };

    loop {
        let Some(m) = mem::read() else {
            eprintln!("GlobalMemoryStatusEx failed");
            std::process::exit(1);
        };

        let pressured = m.load_pct >= pressure || m.avail_mb < min_free_mb;

        if pressured || once {
            let r = proc::trim(target, dry_run);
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
        } else if !quiet {
            println!(
                "{prefix}idle      RAM {}%  free {}  below threshold ({pressure}% / {min_free_mb} MB)",
                m.load_pct,
                report::bytes(m.avail_mb * 1024 * 1024)
            );
        }

        if once {
            return;
        }
        std::thread::sleep(Duration::from_secs(interval));
    }
}

fn cmd_flags(browser_exe: &str, preset: flags::Preset, out: Option<String>) {
    match out {
        Some(path) => {
            let body = flags::launcher_script(browser_exe, preset);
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
            println!("{}", flags::command_line(browser_exe, preset));
        }
    }
    println!();
    for note in flags::notes(preset) {
        println!("  • {note}");
    }
}

fn cmd_audit() {
    let root = cli::default_user_data();
    if !std::path::Path::new(&root).exists() {
        eprintln!("User Data not found at {root}");
        std::process::exit(1);
    }
    report::header("Profile audit");
    let info = profile::inspect(std::path::Path::new(&root));
    report::audit_report(&info);
}

fn cmd_doctor(browser_exe: &str) {
    report::header(&format!("yc {VERSION} — doctor"));

    let exe = std::path::Path::new(browser_exe);
    if exe.exists() {
        let meta = std::fs::metadata(exe).ok();
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        println!(
            "  browser.exe   OK   {} ({})",
            browser_exe,
            report::bytes(size)
        );
    } else {
        println!("  browser.exe   MISSING   {browser_exe}");
        println!("                pass --exe <path> if it lives elsewhere");
    }

    let root = cli::default_user_data();
    if std::path::Path::new(&root).exists() {
        println!("  User Data     OK   {root}");
    } else {
        println!("  User Data     MISSING   {root}");
    }

    println!(
        "  running       {}",
        if proc::is_running("browser.exe") {
            "yes — flags from a new launch will be ignored until it exits"
        } else {
            "no — a cold start will apply the flags"
        }
    );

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
            "RUNNING (updater)"
        } else {
            "stopped"
        };
        println!("  updater svc   {state}");
        println!("                Set-Service YandexBrowserService -StartupType Manual   to stop it at boot");
    }

    println!();
    println!("  next: yc report   |   yc trim --once --dry-run   |   yc audit");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();

    let cli = match cli::parse(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("yc: {e}\n");
            print!("{}", cli::usage());
            std::process::exit(2);
        }
    };

    match cli.command {
        Command::Help => print!("{}", cli::usage()),
        Command::Report { target, json } => cmd_report(&target, json),
        Command::Trim {
            target,
            once,
            interval,
            pressure,
            min_free_mb,
            dry_run,
            quiet,
        } => cmd_trim(
            &target,
            once,
            interval,
            pressure,
            min_free_mb,
            dry_run,
            quiet,
        ),
        Command::Flags { preset, out } => cmd_flags(&cli.browser_exe, preset, out),
        Command::Audit => cmd_audit(),
        Command::Doctor => cmd_doctor(&cli.browser_exe),
    }
}
