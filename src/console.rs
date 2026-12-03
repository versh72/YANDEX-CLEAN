//! Console plumbing: virtual-terminal mode, ANSI helpers, a tiny palette.
//!
//! Colour is opt-out, not opt-in: if the stream is redirected or `NO_COLOR` is
//! set, every escape becomes an empty string and the output stays parseable.

use std::io::{IsTerminal, Write};

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::Console::{
    GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
    STD_OUTPUT_HANDLE,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Paint {
    Dim,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    Bold,
}

impl Paint {
    fn code(&self) -> &'static str {
        match self {
            Paint::Dim => "\x1b[2m",
            Paint::Red => "\x1b[31m",
            Paint::Green => "\x1b[32m",
            Paint::Yellow => "\x1b[33m",
            Paint::Blue => "\x1b[34m",
            Paint::Magenta => "\x1b[35m",
            Paint::Cyan => "\x1b[36m",
            Paint::Bold => "\x1b[1m",
        }
    }
}

/// Turns on `ENABLE_VIRTUAL_TERMINAL_PROCESSING` so ANSI works in conhost too.
/// Returns false when the handle is not a console (pipe, file, CI).
pub fn enable_vt() -> bool {
    // SAFETY: the handle comes from GetStdHandle and is only used for the two
    // console-mode calls; INVALID_HANDLE_VALUE is checked explicitly.
    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return false;
        }
        let mut mode = 0u32;
        if GetConsoleMode(handle, &mut mode) == 0 {
            return false;
        }
        SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

pub struct Out {
    pub color: bool,
}

impl Out {
    pub fn new() -> Self {
        let color = std::io::stdout().is_terminal()
            && std::env::var_os("NO_COLOR").is_none()
            && enable_vt();
        Self { color }
    }

    pub fn paint(&self, p: Paint, text: &str) -> String {
        if self.color {
            format!("{}{text}\x1b[0m", p.code())
        } else {
            text.to_string()
        }
    }

    pub fn clear(&self) {
        if self.color {
            print!("\x1b[2J\x1b[H");
        }
    }

    pub fn flush(&self) {
        let _ = std::io::stdout().flush();
    }
}

impl Default for Out {
    fn default() -> Self {
        Self::new()
    }
}

/// Sparkline characters, lowest first.
const SPARK: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Renders a series as a sparkline normalised to its own maximum.
pub fn sparkline(values: &[f64]) -> String {
    let max = values.iter().copied().fold(0.0_f64, f64::max);
    if max <= 0.0 {
        return SPARK[0].to_string().repeat(values.len());
    }
    values
        .iter()
        .map(|v| {
            let idx = ((v / max) * (SPARK.len() as f64 - 1.0)).round() as usize;
            SPARK[idx.min(SPARK.len() - 1)]
        })
        .collect()
}
