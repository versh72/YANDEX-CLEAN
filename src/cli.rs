//! Command-line parsing. Hand-rolled on purpose: `clap` would add ~40 crates to
//! a tool whose whole job is to make things smaller.

use crate::flags::Preset;
use crate::prune::Level;
use crate::tune::Mode;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeAction {
    Info,
    Modules,
    Strings,
    Patch,
}

#[derive(Debug, Clone)]
pub enum Command {
    Report {
        target: String,
        json: bool,
    },
    Trim {
        target: String,
        once: bool,
        interval: u64,
        pressure: u32,
        min_free_mb: u64,
        dry_run: bool,
        quiet: bool,
        idle_only: bool,
        cpu_threshold: f64,
        window_ms: u64,
    },
    Flags {
        preset: Preset,
        out: Option<String>,
        debug: bool,
    },
    Health {
        json: bool,
    },
    Bench {
        settle_ms: u64,
        json: bool,
    },
    Prune {
        level: Level,
        apply: bool,
        backup: bool,
        json: bool,
        all: bool,
    },
    Tune {
        mode: Mode,
        dry_run: bool,
        revert: bool,
    },
    Watch {
        interval_ms: u64,
    },
    Trial {
        settle_ms: u64,
        preset: Preset,
        json: bool,
        force: bool,
    },
    Shortcut {
        preset: Preset,
        path: Option<String>,
        desktop: bool,
        debug: bool,
    },
    Stale {
        min_age_days: u64,
        apply: bool,
        json: bool,
    },
    Schedule {
        interval: u64,
        apply: bool,
        remove: bool,
    },
    Relief {
        flush: bool,
        restore: bool,
        dry_run: bool,
        json: bool,
    },
    Host {
        preset: Preset,
        interval: u64,
        lean: bool,
        debug: bool,
        dry_run: bool,
        quiet: bool,
    },
    Port {
        out: String,
        export: bool,
        json: bool,
        limit: usize,
    },
    Fork {
        out: String,
        json: bool,
    },
    Code {
        action: CodeAction,
        target: Option<String>,
        pattern: String,
        from: String,
        to: String,
        apply: bool,
        limit: usize,
        json: bool,
    },
    Gui,
    Audit,
    Doctor,
    Help,
}

#[derive(Debug, Clone)]
pub struct Cli {
    pub command: Command,
    pub exe: String,
    pub user_data: String,
    pub profile: String,
}

fn parse_u64(flag: &str, v: Option<String>) -> Result<u64, String> {
    let v = v.ok_or_else(|| format!("{flag} needs a number"))?;
    v.parse::<u64>()
        .map_err(|_| format!("{flag}: '{v}' is not a number"))
}

fn parse_f64(flag: &str, v: Option<String>) -> Result<f64, String> {
    let v = v.ok_or_else(|| format!("{flag} needs a number"))?;
    v.parse::<f64>()
        .map_err(|_| format!("{flag}: '{v}' is not a number"))
}

/// Cursor over the option list. Hand-rolled rather than an `Iterator` because
/// parsing needs to pull a value out of the same source that drives the loop.
struct Args {
    items: Vec<String>,
    pos: usize,
}

impl Args {
    fn new(items: Vec<String>) -> Self {
        Self { items, pos: 0 }
    }

    fn next(&mut self) -> Option<String> {
        let v = self.items.get(self.pos).cloned();
        if v.is_some() {
            self.pos += 1;
        }
        v
    }
}

pub fn parse(args: Vec<String>) -> Result<Cli, String> {
    let mut rest: Vec<String> = args.into_iter().skip(1).collect();

    if rest.is_empty() {
        return Ok(Cli {
            command: Command::Help,
            exe: String::new(),
            user_data: String::new(),
            profile: "Default".into(),
        });
    }

    // Global overrides, allowed anywhere before the subcommand.
    let mut exe = String::new();
    let mut user_data = String::new();
    let mut profile = "Default".to_string();

    let mut index = 0;
    while index < rest.len() {
        match rest[index].as_str() {
            "--exe" | "--user-data" | "--profile" => {
                let flag = rest[index].clone();
                if index + 1 >= rest.len() {
                    return Err(format!("{flag} needs a value"));
                }
                let value = rest.remove(index + 1);
                let flag = rest.remove(index);
                match flag.as_str() {
                    "--exe" => exe = value,
                    "--user-data" => user_data = value,
                    "--profile" => profile = value,
                    _ => unreachable!(),
                }
            }
            _ => index += 1,
        }
    }

    if rest.is_empty() {
        return Ok(Cli {
            command: Command::Help,
            exe,
            user_data,
            profile,
        });
    }

    let sub = rest.remove(0);
    let mut flags = Args::new(rest);

    let command = match sub.as_str() {
        "report" | "r" | "top" => {
            let mut json = false;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--json" => json = true,
                    other => return Err(format!("report: unknown option '{other}'")),
                }
            }
            Command::Report {
                target: "browser.exe".into(),
                json,
            }
        }
        "trim" | "t" => {
            let mut target = "browser.exe".to_string();
            let mut once = false;
            let mut interval = 60;
            let mut pressure = 85;
            let mut min_free_mb = 2048;
            let mut dry_run = false;
            let mut quiet = false;
            let mut idle_only = false;
            let mut cpu_threshold = 2.0;
            let mut window_ms = 800;

            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--once" => once = true,
                    "--dry-run" => dry_run = true,
                    "--quiet" => quiet = true,
                    "--idle" => idle_only = true,
                    "--interval" => interval = parse_u64("--interval", flags.next())?.max(5),
                    "--pressure" => {
                        pressure = parse_u64("--pressure", flags.next())?.clamp(1, 99) as u32
                    }
                    "--min-free-mb" => min_free_mb = parse_u64("--min-free-mb", flags.next())?,
                    "--target" => {
                        target = flags.next().ok_or("--target needs an exe name")?;
                    }
                    "--cpu" => cpu_threshold = parse_f64("--cpu", flags.next())?,
                    "--window-ms" => window_ms = parse_u64("--window-ms", flags.next())?.max(100),
                    other => return Err(format!("trim: unknown option '{other}'")),
                }
            }

            Command::Trim {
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
            }
        }
        "flags" | "f" => {
            let mut preset = Preset::Compact;
            let mut out = None;
            let mut debug = false;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--debug" => debug = true,
                    "--preset" => {
                        let v = flags.next().ok_or("--preset needs a value")?;
                        preset = Preset::parse(&v).ok_or_else(|| {
                            format!(
                                "'{v}' is not a preset (minimal / balanced / compact / lean / diet)"
                            )
                        })?;
                    }
                    "--out" => out = Some(flags.next().ok_or("--out needs a path")?),
                    other => return Err(format!("flags: unknown option '{other}'")),
                }
            }
            Command::Flags { preset, out, debug }
        }
        "health" | "h" => {
            let mut json = false;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--json" => json = true,
                    other => return Err(format!("health: unknown option '{other}'")),
                }
            }
            Command::Health { json }
        }
        "bench" | "b" => {
            let mut settle_ms = 3000;
            let mut json = false;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--settle-ms" => settle_ms = parse_u64("--settle-ms", flags.next())?.max(200),
                    "--json" => json = true,
                    other => return Err(format!("bench: unknown option '{other}'")),
                }
            }
            Command::Bench { settle_ms, json }
        }
        "prune" | "p" => {
            let mut level = Level::Cache;
            let mut apply = false;
            let mut backup = false;
            let mut json = false;
            let mut all = false;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--apply" => apply = true,
                    "--backup" => backup = true,
                    "--json" => json = true,
                    "--all-profiles" | "--all" => all = true,
                    "--level" => {
                        let v = flags.next().ok_or("--level needs a value")?;
                        level = Level::parse(&v)
                            .ok_or_else(|| format!("'{v}' is not a level (cache / full)"))?;
                    }
                    other => return Err(format!("prune: unknown option '{other}'")),
                }
            }
            Command::Prune {
                level,
                apply,
                backup,
                json,
                all,
            }
        }
        "tune" | "u" => {
            let mut mode = Mode::Balanced;
            let mut dry_run = false;
            let mut revert = false;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--dry-run" => dry_run = true,
                    "--revert" => revert = true,
                    "--mode" => {
                        let v = flags.next().ok_or("--mode needs a value")?;
                        mode = match v.to_ascii_lowercase().as_str() {
                            "balanced" | "safe" => Mode::Balanced,
                            "aggressive" | "max" => Mode::Aggressive,
                            other => {
                                return Err(format!(
                                    "'{other}' is not a mode (balanced / aggressive)"
                                ))
                            }
                        };
                    }
                    other => return Err(format!("tune: unknown option '{other}'")),
                }
            }
            Command::Tune {
                mode,
                dry_run,
                revert,
            }
        }
        "watch" | "w" => {
            let mut interval_ms = 1000;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--interval-ms" => {
                        interval_ms = parse_u64("--interval-ms", flags.next())?.max(200)
                    }
                    other => return Err(format!("watch: unknown option '{other}'")),
                }
            }
            Command::Watch { interval_ms }
        }
        "trial" | "x" => {
            let mut settle_ms = 20_000;
            let mut preset = Preset::Diet;
            let mut json = false;
            let mut force = false;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--settle-ms" => settle_ms = parse_u64("--settle-ms", flags.next())?.max(3000),
                    "--json" => json = true,
                    "--force" => force = true,
                    "--preset" => {
                        let v = flags.next().ok_or("--preset needs a value")?;
                        preset =
                            Preset::parse(&v).ok_or_else(|| format!("'{v}' is not a preset"))?;
                    }
                    other => return Err(format!("trial: unknown option '{other}'")),
                }
            }
            Command::Trial {
                settle_ms,
                preset,
                json,
                force,
            }
        }
        "shortcut" | "s" => {
            let mut preset = Preset::Compact;
            let mut path = None;
            let mut desktop = false;
            let mut debug = false;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--desktop" => desktop = true,
                    "--debug" => debug = true,
                    "--out" => path = Some(flags.next().ok_or("--out needs a path")?),
                    "--preset" => {
                        let v = flags.next().ok_or("--preset needs a value")?;
                        preset =
                            Preset::parse(&v).ok_or_else(|| format!("'{v}' is not a preset"))?;
                    }
                    other => return Err(format!("shortcut: unknown option '{other}'")),
                }
            }
            Command::Shortcut {
                preset,
                path,
                desktop,
                debug,
            }
        }
        "stale" | "sl" => {
            let mut min_age_days = 30;
            let mut apply = false;
            let mut json = false;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--apply" => apply = true,
                    "--json" => json = true,
                    "--min-age-days" => min_age_days = parse_u64("--min-age-days", flags.next())?,
                    other => return Err(format!("stale: unknown option '{other}'")),
                }
            }
            Command::Stale {
                min_age_days,
                apply,
                json,
            }
        }
        "schedule" | "task" => {
            let mut interval = 300;
            let mut apply = false;
            let mut remove = false;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--apply" => apply = true,
                    "--remove" => remove = true,
                    "--interval" => interval = parse_u64("--interval", flags.next())?.max(30),
                    other => return Err(format!("schedule: unknown option '{other}'")),
                }
            }
            Command::Schedule {
                interval,
                apply,
                remove,
            }
        }
        "relief" | "rl" => {
            let mut flush = false;
            let mut restore = false;
            let mut dry_run = false;
            let mut json = false;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--flush" => flush = true,
                    "--restore" => restore = true,
                    "--dry-run" => dry_run = true,
                    "--json" => json = true,
                    other => return Err(format!("relief: unknown option '{other}'")),
                }
            }
            Command::Relief {
                flush,
                restore,
                dry_run,
                json,
            }
        }
        "host" => {
            let mut preset = Preset::Compact;
            let mut interval = crate::host::DEFAULT_TICK;
            let mut lean = false;
            let mut debug = false;
            let mut dry_run = false;
            let mut quiet = false;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--lean" => lean = true,
                    "--debug" => debug = true,
                    "--dry-run" => dry_run = true,
                    "--quiet" => quiet = true,
                    "--preset" => {
                        let v = flags.next().ok_or("--preset needs a value")?;
                        preset =
                            Preset::parse(&v).ok_or_else(|| format!("'{v}' is not a preset"))?;
                    }
                    "--interval" => {
                        let v = flags.next().ok_or("--interval needs seconds")?;
                        interval = v
                            .parse()
                            .map_err(|_| format!("'{v}' is not a number of seconds"))?;
                    }
                    other => return Err(format!("host: unknown option '{other}'")),
                }
            }
            Command::Host {
                preset,
                interval,
                lean,
                debug,
                dry_run,
                quiet,
            }
        }
        "port" => {
            let mut out = "port".to_string();
            let mut export = false;
            let mut json = false;
            let mut limit = 0usize;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--export" | "-e" => export = true,
                    "--json" => json = true,
                    "--out" => out = flags.next().ok_or("--out needs a directory")?,
                    "--limit" => {
                        let v = flags.next().ok_or("--limit needs a number")?;
                        limit = v
                            .parse()
                            .map_err(|_| format!("'{v}' is not a number of URLs"))?;
                    }
                    other => return Err(format!("port: unknown option '{other}'")),
                }
            }
            Command::Port {
                out,
                export,
                json,
                limit,
            }
        }
        "code" | "c" => {
            let sub = flags.next().unwrap_or_else(|| "info".to_string());
            let action = match sub.as_str() {
                "info" | "i" => CodeAction::Info,
                "modules" | "m" => CodeAction::Modules,
                "strings" | "s" => CodeAction::Strings,
                "patch" | "p" => CodeAction::Patch,
                other => return Err(format!("code: unknown action '{other}'")),
            };
            let mut target = None;
            let mut pattern = String::new();
            let mut from = String::new();
            let mut to = String::new();
            let mut apply = false;
            let mut limit = 40usize;
            let mut json = false;
            let mut positional = 0usize;
            while let Some(flag) = flags.next() {
                match flag.as_str() {
                    "--target" | "-t" => {
                        target = Some(flags.next().ok_or("--target needs a path")?)
                    }
                    "--apply" => apply = true,
                    "--json" => json = true,
                    "--limit" => {
                        let v = flags.next().ok_or("--limit needs a number")?;
                        limit = v.parse().map_err(|_| format!("'{v}' is not a count"))?;
                    }
                    other if other.starts_with('-') => {
                        return Err(format!("code: unknown option '{other}'"))
                    }
                    other => {
                        positional += 1;
                        match (action, positional) {
                            (CodeAction::Strings, 1) => pattern = other.to_string(),
                            (CodeAction::Patch, 1) => from = other.to_string(),
                            (CodeAction::Patch, 2) => to = other.to_string(),
                            _ => return Err(format!("code: unexpected argument '{other}'")),
                        }
                    }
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
            }
        }
        "fork" => {
            let mut out = "fork".to_string();
            let mut json = false;
            while let Some(flag) = flags.next() {
                match flag.as_str() {
                    "--out" | "-o" => out = flags.next().ok_or("--out needs a path")?,
                    "--json" => json = true,
                    other => return Err(format!("fork: unknown option '{other}'")),
                }
            }
            Command::Fork { out, json }
        }
        "audit" | "a" => Command::Audit,
        "gui" | "g" => Command::Gui,
        "doctor" | "d" => Command::Doctor,
        "help" | "-h" | "--help" => Command::Help,
        "version" | "-V" | "--version" => {
            println!("yc {VERSION}");
            std::process::exit(0);
        }
        other => return Err(format!("unknown command '{other}'")),
    };

    Ok(Cli {
        command,
        exe,
        user_data,
        profile,
    })
}

pub fn usage() -> String {
    format!(
        "\
yc {VERSION} — maintenance and RAM tooling for Yandex Browser

USAGE
    yc <command> [options] [--exe <path>] [--user-data <path>] [--profile <name>]

DIAGNOSE
    health [--json]        Browser Health Score 0-100 with the fix for each signal
    report [--json]        Per-process resident and private bytes
    audit                  Profile directory sizes and installed extensions
    doctor                 Install/version/profile detection, updater service, RAM

FIX
    trim [options]         Drop working sets under memory pressure
      --once               one pass, then exit
      --idle               only processes that used no CPU in the window
      --cpu <pct>          idle threshold, default 2.0
      --window-ms <ms>     sampling window for --idle, default 800
      --interval <sec>     loop period, default 60
      --pressure <pct>     act when RAM load is at or above this, default 85
      --min-free-mb <mb>   act when free RAM is below this, default 2048
      --target <name>      process to trim, default browser.exe
      --dry-run            count only
      --quiet              no per-pass output

    prune [options]        Delete caches. Refuses to run while the browser is open
      --apply              actually delete (dry run otherwise)
      --level <l>          cache (default) | full (also Service Worker caches)
      --all-profiles       every profile in User Data, not just --profile
      --backup             move to %TEMP% instead of deleting

    tune [options]         Patch Preferences: Memory Saver, prediction, autofill
      --mode <m>           balanced (default) | aggressive
      --dry-run            show the diff, write nothing
      --revert             restore the .yc-backup copy

    flags [options]        Print the launch command line
      --preset <p>         minimal | balanced | compact | lean | diet
      --out <file>         write a .cmd launcher
      --debug              add the loopback DevTools endpoint that relief --flush needs

    shortcut [options]     Write a real .lnk so the flags survive a reboot
      --preset <p>         same presets as flags
      --desktop            put it on the Desktop
      --out <file>         explicit .lnk path
      --debug              same as above, baked into the shortcut

    stale [options]        Old extension copies, orphan folders, aged crash dumps
      --min-age-days <n>   age gate, default 30 (0 disables the gate)
      --apply              actually delete (dry run otherwise)
      --json               machine-readable

    relief [options]       Demote idle renderers, flush renderer caches
      --flush              also send a memory-pressure notification via DevTools
      --restore            put every browser process back to normal priority
      --dry-run            measure and report, change nothing
      --json               machine-readable

    host [options]         Start the browser as a supervised child, keep the policy running
      --preset <p>         launch flags, default compact
      --interval <s>       policy tick in seconds, default 120, minimum 15
      --lean               stop background machinery (see notes below)
      --debug              add the loopback DevTools endpoint
      --dry-run            print the exact start line, start nothing
      --quiet              only report ticks that changed something

    port [options]         What a different engine could inherit from this profile
      --export, -e         write bookmarks.html, history.tsv, extensions.tsv
      --out <dir>          where to write them, default ./port
      --limit <n>          cap the history list, 0 means all
      --json               machine-readable

    fork [options]         Build a self-contained Rust-engine copy of the browser
      --out <dir>          where to put it, default ./fork
      --json               machine-readable

    code <action>          Read and rewrite the browser's own binary
      info                 engine version, sections, exports, image base
      modules              which subsystems are compiled in, by source path
      strings <pattern>    grep browser.dll without dumping it
      patch <old> <new>    rewrite an equal-length byte range (dry run by default)
        --apply            write it, after copying browser.dll.bak
        --target <path>    explicit browser.dll, otherwise newest install
        --limit <n>        cap the match list, default 40
        --json             machine-readable

    schedule [options]     Autostart of the idle trimmer via Task Scheduler
      --apply              create the logon task (prints the command otherwise)
      --interval <sec>     trim period inside the task, default 300
      --remove             delete the task

    trial [options]        Cold-start stock / compact / <preset> on throwaway profiles
      --preset <p>         third arm, default diet
      --settle-ms <ms>     load window per arm, default 20000
      --force              run even if the browser is already open
      --json               machine-readable

WATCH
    watch [--interval-ms <ms>]   Live monitor, Ctrl+C to stop
    bench [--settle-ms <ms>]     Before/after table that also shows what came back
    gui                          Window with the health score, live memory and buttons

EXAMPLES
    yc health
    yc trial                       # stock vs compact vs diet, same 12 tabs
    yc shortcut --desktop --preset compact
    yc host --lean                 # start the browser through the host, same profile
    yc host --dry-run              # show the start line without starting anything
    yc port                        # what is portable: bookmarks, history, extensions
    yc port --export --out port    # write bookmarks.html that any browser imports
    yc fork                        # a folder with a Rust browser and your real bookmarks
    yc code info                   # engine version and sections, without launching
    yc code modules                # what is compiled into browser.dll
    yc code strings Chrome/       # find the exact Chromium build in the image
    yc relief                      # demote idle renderers, measure the delta
    yc relief --flush              # plus a memory-pressure push into each renderer
    yc relief --restore            # undo the priority change
    yc stale                       # what extension updates left behind
    yc stale --apply --min-age-days 14
    yc schedule --apply            # trim on every logon, no admin
    yc prune                       # shows what it would delete
    yc prune --apply --level full
    yc tune --dry-run
    yc trim --once --idle
    yc flags --preset lean --out yandex-clean.cmd
"
    )
}
