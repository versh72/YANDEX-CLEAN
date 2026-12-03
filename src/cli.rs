//! Command-line parsing. Hand-rolled on purpose: `clap` would add ~40 crates to
//! a tool whose whole job is to make things smaller.

use crate::flags::Preset;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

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
    },
    Flags {
        preset: Preset,
        out: Option<String>,
    },
    Audit,
    Doctor,
    Help,
}

#[derive(Debug, Clone)]
pub struct Cli {
    pub command: Command,
    pub browser_exe: String,
}

pub fn default_browser_exe() -> String {
    let candidates = [
        r"C:\Program Files\Yandex\YandexBrowser\Application\browser.exe",
        r"C:\Program Files (x86)\Yandex\YandexBrowser\Application\browser.exe",
    ];
    for c in candidates {
        if std::path::Path::new(c).exists() {
            return c.to_string();
        }
    }
    candidates[0].to_string()
}

pub fn default_user_data() -> String {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_default();
    format!(r"{base}\Yandex\YandexBrowser\User Data")
}

fn parse_u64(flag: &str, v: Option<String>) -> Result<u64, String> {
    let v = v.ok_or_else(|| format!("{flag} needs a number"))?;
    v.parse::<u64>()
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
    let mut it = args.into_iter();
    let _argv0 = it.next();
    let mut rest: Vec<String> = it.collect();

    if rest.is_empty() {
        return Ok(Cli {
            command: Command::Help,
            browser_exe: default_browser_exe(),
        });
    }

    // Global override, allowed anywhere: --exe <path>
    let mut browser_exe = default_browser_exe();
    if let Some(pos) = rest.iter().position(|a| a == "--exe") {
        if pos + 1 >= rest.len() {
            return Err("--exe needs a path".into());
        }
        browser_exe = rest.remove(pos + 1);
        rest.remove(pos);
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
            let mut cmd = Command::Trim {
                target: "browser.exe".into(),
                once: false,
                interval: 60,
                pressure: 85,
                min_free_mb: 2048,
                dry_run: false,
                quiet: false,
            };
            while let Some(a) = flags.next() {
                if let Command::Trim {
                    once,
                    interval,
                    pressure,
                    min_free_mb,
                    dry_run,
                    quiet,
                    target,
                } = &mut cmd
                {
                    match a.as_str() {
                        "--once" => *once = true,
                        "--dry-run" => *dry_run = true,
                        "--quiet" => *quiet = true,
                        "--interval" => {
                            *interval = parse_u64("--interval", flags.next())?.max(5);
                        }
                        "--pressure" => {
                            *pressure = parse_u64("--pressure", flags.next())?.clamp(1, 99) as u32;
                        }
                        "--min-free-mb" => {
                            *min_free_mb = parse_u64("--min-free-mb", flags.next())?;
                        }
                        "--target" => {
                            *target = flags.next().ok_or("--target needs an exe name")?;
                        }
                        other => return Err(format!("trim: unknown option '{other}'")),
                    }
                }
            }
            cmd
        }
        "flags" | "f" => {
            let mut preset = Preset::Aggressive;
            let mut out = None;
            while let Some(a) = flags.next() {
                match a.as_str() {
                    "--preset" => {
                        let v = flags.next().ok_or("--preset needs a value")?;
                        preset = Preset::parse(&v).ok_or_else(|| {
                            format!("'{v}' is not a preset (minimal / balanced / aggressive)")
                        })?;
                    }
                    "--out" => out = Some(flags.next().ok_or("--out needs a path")?),
                    other => return Err(format!("flags: unknown option '{other}'")),
                }
            }
            Command::Flags { preset, out }
        }
        "audit" | "a" => Command::Audit,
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
        browser_exe,
    })
}

pub fn usage() -> String {
    format!(
        "\
yc {VERSION} - make Yandex Browser stop eating RAM

USAGE
    yc <command> [options] [--exe <path to browser.exe>]

COMMANDS
    report              What the browser is using right now, process by process
    trim [options]      Drop working sets under memory pressure
      --once            one pass, then exit
      --interval <sec>  loop period, default 60, minimum 5
      --pressure <pct>  trim when RAM load is at or above this, default 85
      --min-free-mb <m> trim when free physical RAM is below this, default 2048
      --target <name>   process to trim, default browser.exe
      --dry-run         count only, change nothing
      --quiet           no per-pass output
    flags [options]     Print the launch command line
      --preset <p>      minimal | balanced | aggressive (default)
      --out <file>      write a .cmd launcher instead of printing
    audit               Where the profile bytes and extensions went
    doctor              Install path, version, profile, service state
    help                This text

EXAMPLES
    yc report
    yc trim --once --dry-run
    yc trim --interval 30 --pressure 80 --min-free-mb 3072
    yc flags --preset balanced --out yandex-clean.cmd
    yc audit
"
    )
}
