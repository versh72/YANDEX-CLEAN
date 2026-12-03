//! A single-window Win32 GUI: health score, live memory, sparkline and the four
//! actions that actually do something.
//!
//! No toolkit, no runtime, no installer. One `CreateWindowExW`, one timer, GDI
//! painting. The window is resizable; the layout recomputes from the client
//! rectangle on every paint.
//!
//! State lives in a thread-local `RefCell` because the window procedure and the
//! message loop run on the same thread — the GUI thread. A lock would only add
//! a failure mode that cannot happen.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect,
    SelectObject, SetBkMode, SetTextColor, TextOutW, UpdateWindow, HDC, HFONT, PAINTSTRUCT,
    TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW,
    GetSystemMetrics, LoadCursorW, PostQuitMessage, RegisterClassW, SetTimer, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, MSG, SW_SHOW, WNDCLASSW, WS_CHILD,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

use crate::detect;
use crate::health;
use crate::mem;
use crate::proc;
use crate::profile;
use crate::report;
use crate::tune;

// ------------------------------------------------------------------ palette

const BG: COLORREF = rgb(16, 20, 24);
const PANEL: COLORREF = rgb(24, 30, 36);
const TEXT: COLORREF = rgb(226, 232, 240);
const MUTED: COLORREF = rgb(122, 136, 150);
const GOOD: COLORREF = rgb(74, 222, 128);
const WARN: COLORREF = rgb(250, 204, 21);
const BAD: COLORREF = rgb(248, 113, 113);
const ACCENT: COLORREF = rgb(96, 165, 250);

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

// ------------------------------------------------------------------- layout

const BTN_TRIM: usize = 1001;
const BTN_PRUNE: usize = 1002;
const BTN_TUNE: usize = 1003;
const BTN_REFRESH: usize = 1004;
const BTN_SHORTCUT: usize = 1005;
const BTN_STALE: usize = 1006;
const TIMER_ID: usize = 1;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn colour_for(score: f64) -> COLORREF {
    if score >= 80.0 {
        GOOD
    } else if score >= 60.0 {
        WARN
    } else {
        BAD
    }
}

// -------------------------------------------------------------------- state

struct Ui {
    processes: usize,
    resident_mb: f64,
    commit_mb: f64,
    median_mb: f64,
    score: f64,
    grade: &'static str,
    signals: Vec<(String, String, f64)>,
    cache_bytes: u64,
    extensions: usize,
    history: Vec<f64>,
    status: String,
    /// Profile walk is expensive; only refresh it on demand or on action.
    profile_dirty: bool,
    profile_info: Option<profile::ProfileInfo>,
}

impl Ui {
    fn new() -> Self {
        Self {
            processes: 0,
            resident_mb: 0.0,
            commit_mb: 0.0,
            median_mb: 0.0,
            score: 0.0,
            grade: "-",
            signals: Vec::new(),
            cache_bytes: 0,
            extensions: 0,
            history: Vec::new(),
            status: "Ready. yc is watching browser.exe.".to_string(),
            profile_dirty: true,
            profile_info: None,
        }
    }

    fn sample(&mut self) {
        let procs = proc::find("browser.exe");
        self.processes = procs.len();
        self.resident_mb = procs.iter().map(|p| p.working_set_mb).sum();
        self.commit_mb = procs.iter().map(|p| p.private_mb).sum();

        let mut sizes: Vec<f64> = procs.iter().map(|p| p.working_set_mb).collect();
        sizes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        self.median_mb = sizes.get(sizes.len() / 2).copied().unwrap_or(0.0);

        if self.profile_dirty {
            let user_data = detect::detect().user_data_string();
            if !user_data.is_empty() {
                let info = profile::inspect(std::path::Path::new(&user_data));
                self.cache_bytes = info.total_bytes;
                self.extensions = info.extension_count;
                self.profile_info = Some(info);
            }
            self.profile_dirty = false;
        }

        let mem_info = mem::read();
        let card = health::evaluate(&procs, mem_info.as_ref(), self.profile_info.as_ref());
        self.score = card.score;
        self.grade = card.grade;
        // Re-score with the cached profile numbers so the GUI does not walk 40k
        // files every second just to draw a number.
        self.signals = card
            .signals
            .iter()
            .map(|s| (s.name.to_string(), s.value.clone(), s.score))
            .collect();

        self.history.push(self.resident_mb);
        if self.history.len() > 72 {
            self.history.remove(0);
        }
    }
}

thread_local! {
    static UI: RefCell<Ui> = RefCell::new(Ui::new());
}

// ----------------------------------------------------------------- painting

fn draw_text(hdc: HDC, x: i32, y: i32, s: &str, colour: COLORREF, font: HFONT) {
    let prev = unsafe { SelectObject(hdc, font) };
    unsafe {
        SetTextColor(hdc, colour);
        SetBkMode(hdc, TRANSPARENT as i32);
        let mut buf = wide(s);
        TextOutW(hdc, x, y, buf.as_mut_ptr(), buf.len() as i32 - 1);
        SelectObject(hdc, prev);
    }
}

fn bar(hdc: HDC, x: i32, y: i32, w: i32, h: i32, frac: f64, colour: COLORREF) {
    let frac = frac.clamp(0.0, 1.0);
    unsafe {
        let track = CreateSolidBrush(PANEL);
        FillRect(
            hdc,
            &RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            },
            track,
        );
        DeleteObject(track);

        let filled = CreateSolidBrush(colour);
        let cut = x + ((w as f64) * frac) as i32;
        FillRect(
            hdc,
            &RECT {
                left: x,
                top: y,
                right: cut.max(x),
                bottom: y + h,
            },
            filled,
        );
        DeleteObject(filled);
    }
}

fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = unsafe { std::mem::zeroed() };
    // SAFETY: BeginPaint/EndPaint bracket every paint cycle, hwnd is ours.
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    if hdc.is_null() {
        return;
    }

    let mut client = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe { GetClientRect(hwnd, &mut client) };
    let w = client.right - client.left;

    let bg = unsafe { CreateSolidBrush(BG) };
    unsafe { FillRect(hdc, &client, bg) };
    unsafe { DeleteObject(bg) };

    let face = wide("Segoe UI");
    let small = unsafe { CreateFontW(-15, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr()) };
    let body = unsafe { CreateFontW(-19, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr()) };
    let label = unsafe { CreateFontW(-13, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr()) };
    let huge = unsafe { CreateFontW(-58, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr()) };

    draw_text(hdc, 24, 16, "YANDEX-CLEAN", MUTED, label);
    draw_text(
        hdc,
        24,
        34,
        "Browser maintenance, measured live",
        TEXT,
        body,
    );

    UI.with(|cell| {
        let ui = cell.borrow();
        let colour = colour_for(ui.score);

        // Score block.
        draw_text(hdc, 24, 66, &format!("{:.0}", ui.score), colour, huge);
        draw_text(hdc, 24, 132, ui.grade, colour, body);
        draw_text(hdc, 46, 136, "grade", MUTED, small);
        draw_text(hdc, 150, 96, "HEALTH", MUTED, label);
        bar(
            hdc,
            150,
            116,
            (w - 200).max(120),
            14,
            ui.score / 100.0,
            colour,
        );

        // Numeric block.
        let mut y = 168;
        let rows: [(&str, String); 5] = [
            ("processes", format!("{}", ui.processes)),
            ("resident", report::mb(ui.resident_mb)),
            ("private commit", report::mb(ui.commit_mb)),
            ("median / process", report::mb(ui.median_mb)),
            ("profile cache", report::bytes(ui.cache_bytes)),
        ];
        for (name, value) in rows {
            draw_text(hdc, 26, y, name, MUTED, small);
            draw_text(hdc, 170, y, &value, TEXT, body);
            y += 26;
        }
        draw_text(hdc, 26, y, "extensions", MUTED, small);
        draw_text(hdc, 170, y, &format!("{}", ui.extensions), TEXT, body);

        // Sparkline of resident memory: fixed slot width, drawn right to left so
        // a fresh window fills from the right instead of stretching one bar
        // across the whole panel.
        let top = y + 62;
        draw_text(hdc, 24, top - 22, "RESIDENT HISTORY", MUTED, label);
        // The strip grows into whatever vertical space the panel has left, and
        // stops short of the peak label, the two signals and the button row.
        let height = (client.bottom - top - 176).clamp(56, 260);
        let slot = 9;
        let visible = ((w - 48) / slot).max(4) as usize;
        // A floor on the scale stops an idle browser from looking like a
        // full-height wall of blue.
        let peak = ui.history.iter().copied().fold(256.0_f64, f64::max);
        let slice: Vec<f64> = ui
            .history
            .iter()
            .rev()
            .take(visible)
            .rev()
            .copied()
            .collect();
        unsafe {
            // The chart sits in its own tray: a filled panel plus three gridlines
            // so a mostly-empty history reads as "no data yet", not as a bug.
            let tray = CreateSolidBrush(PANEL);
            FillRect(
                hdc,
                &RECT {
                    left: 24,
                    top,
                    right: 24 + w - 48,
                    bottom: top + height,
                },
                tray,
            );
            DeleteObject(tray);

            let grid = CreateSolidBrush(rgb(33, 41, 51));
            for step in 1..4 {
                let line_y = top + height * step / 4;
                FillRect(
                    hdc,
                    &RECT {
                        left: 24,
                        top: line_y,
                        right: 24 + w - 48,
                        bottom: line_y + 1,
                    },
                    grid,
                );
            }
            DeleteObject(grid);

            let brush = CreateSolidBrush(ACCENT);
            let base = 24 + (w - 48);
            for (i, &value) in slice.iter().rev().enumerate() {
                let right = base - (i as i32) * slot;
                let left = right - (slot - 2);
                let hgt = (((value / peak) * height as f64) as i32).max(2);
                FillRect(
                    hdc,
                    &RECT {
                        left,
                        top: top + height - hgt,
                        right,
                        bottom: top + height,
                    },
                    brush,
                );
            }
            DeleteObject(brush);
        }
        draw_text(
            hdc,
            24,
            top + height + 4,
            &format!("peak {}", report::mb(peak)),
            MUTED,
            small,
        );

        // Signal strip: the two worst signals, pinned above the button row so the
        // bottom of the panel is not one wide band of empty background.
        let mut sy = client.bottom - 112;
        let mut ordered = ui.signals.clone();
        ordered.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));
        for (name, value, score) in ordered.iter().take(2) {
            draw_text(hdc, 26, sy, name, MUTED, small);
            draw_text(hdc, 170, sy, value, colour_for(*score), small);
            sy += 20;
        }

        draw_text(hdc, 24, client.bottom - 26, &ui.status, MUTED, small);
    });

    unsafe {
        EndPaint(hwnd, &ps);
        DeleteObject(small);
        DeleteObject(body);
        DeleteObject(label);
        DeleteObject(huge);
    }
}

// --------------------------------------------------------------------- act

fn act(hwnd: HWND, id: usize) {
    let message = match id {
        BTN_TRIM => {
            let result = proc::trim("browser.exe", false);
            format!(
                "Trim: {}/{} processes, released ~{}",
                result.trimmed,
                result.seen,
                report::mb(result.released_mb)
            )
        }
        BTN_PRUNE => {
            let user_data = detect::detect().user_data_string();
            let path = std::path::Path::new(&user_data);
            if !path.exists() {
                "Prune: User Data not found".to_string()
            } else {
                let plan = crate::prune::plan(path, "Default", crate::prune::Level::Full);
                format!(
                    "Prune plan: {} across {} directories. Apply with: yc prune --apply --level full",
                    report::bytes(plan.total_bytes),
                    plan.targets.len()
                )
            }
        }
        BTN_STALE => {
            let user_data = detect::detect().user_data_string();
            let path = std::path::Path::new(&user_data);
            if !path.exists() {
                "Leftovers: User Data not found".to_string()
            } else {
                let plan = crate::stale::plan(path, "Default", 30);
                if plan.findings.is_empty() {
                    "Leftovers: nothing older than 30 days".to_string()
                } else {
                    format!(
                        "Leftovers: {} in {} findings. Apply with: yc stale --apply",
                        report::bytes(plan.total_bytes),
                        plan.findings.len()
                    )
                }
            }
        }
        BTN_TUNE => {
            let user_data = detect::detect().user_data_string();
            let path = std::path::Path::new(&user_data);
            if proc::is_running("browser.exe") {
                "Tune: close the browser first — Chromium rewrites Preferences on exit".to_string()
            } else if !path.exists() {
                "Tune: User Data not found".to_string()
            } else {
                let changes = tune::apply(path, "Default", tune::Mode::Balanced, false);
                format!(
                    "Tune: {} Preferences keys written, backup at Preferences.yc-backup",
                    changes.iter().filter(|c| c.applied).count()
                )
            }
        }
        BTN_SHORTCUT => {
            let exe = detect::detect().exe_string();
            let desktop = crate::shortcuts::desktop_dir();
            match (desktop, exe.is_empty()) {
                (Some(dir), false) => {
                    let target = dir.join("Yandex Browser (compact)").with_extension("lnk");
                    let workdir = std::path::Path::new(&exe)
                        .parent()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    let args = crate::flags::arguments(crate::flags::Preset::Compact);
                    match crate::shortcuts::create(
                        &target.display().to_string(),
                        &exe,
                        &args,
                        &workdir,
                        "Yandex Browser, compact preset - written by yandex-clean",
                    ) {
                        Ok(()) => format!("Shortcut written: {}", target.display()),
                        Err(e) => format!("Shortcut failed: {e}"),
                    }
                }
                _ => "Shortcut: no Desktop folder or browser not found".to_string(),
            }
        }
        _ => {
            UI.with(|cell| cell.borrow_mut().profile_dirty = true);
            "Refreshed".to_string()
        }
    };

    UI.with(|cell| {
        let mut ui = cell.borrow_mut();
        ui.status = message;
        if id == BTN_TRIM || id == BTN_PRUNE {
            ui.profile_dirty = true;
        }
    });
    unsafe {
        InvalidateRect(hwnd, null(), 0);
    }
}

// ------------------------------------------------------------- window proc

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        0x000F => {
            // WM_PAINT
            paint(hwnd);
            0
        }
        0x0014 => 1, // WM_ERASEBKGND — paint() fills the client area itself
        0x0113 => {
            // WM_TIMER
            UI.with(|cell| cell.borrow_mut().sample());
            InvalidateRect(hwnd, null(), 0);
            0
        }
        0x0111 => {
            // WM_COMMAND
            act(hwnd, wparam & 0xFFFF);
            0
        }
        0x0005 => {
            // WM_SIZE
            layout(hwnd);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        0x0010 => {
            // WM_CLOSE
            0x0002 // DestroyWindow
        }
        0x0002 => {
            // WM_DESTROY
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn button(parent: HWND, id: usize, label: &str, x: i32, y: i32, w: i32, h: i32) {
    let class = wide("BUTTON");
    let text = wide(label);
    unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            text.as_ptr(),
            WS_CHILD | WS_VISIBLE,
            x,
            y,
            w,
            h,
            parent,
            id as *mut c_void,
            GetModuleHandleW(null()),
            null(),
        );
    }
}

fn layout(hwnd: HWND) {
    let mut client = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe { GetClientRect(hwnd, &mut client) };
    let btn_y = client.bottom - 60;
    let btn_h = 34;
    let btn_w = ((client.right - 60) / 6).max(90);
    for (i, id) in [
        BTN_TRIM,
        BTN_PRUNE,
        BTN_TUNE,
        BTN_STALE,
        BTN_SHORTCUT,
        BTN_REFRESH,
    ]
    .iter()
    .enumerate()
    {
        let child =
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, *id as i32) };
        if child.is_null() {
            continue;
        }
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::MoveWindow(
                child,
                24 + (i as i32) * (btn_w + 8),
                btn_y,
                btn_w,
                btn_h,
                1,
            );
        }
    }
}

/// Opens the window and runs the message loop until the user closes it.
pub fn run() -> i32 {
    let instance = unsafe { GetModuleHandleW(null()) };
    let class_name = wide("yc_gui_window");
    let title = wide("yandex-clean");

    unsafe {
        let cursor = LoadCursorW(null_mut(), 32512usize as *const u16); // IDC_ARROW
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: null_mut(),
            hCursor: cursor,
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
        };
        if RegisterClassW(&wc) == 0 {
            eprintln!("yc gui: RegisterClassW failed");
            return 1;
        }

        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            980,
            700,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            eprintln!("yc gui: CreateWindowExW failed");
            return 1;
        }

        let (_, h) = (780, 660);
        button(hwnd, BTN_TRIM, "Trim", 24, h - 60, 170, 34);
        button(hwnd, BTN_PRUNE, "Prune plan", 202, h - 60, 170, 34);
        button(hwnd, BTN_TUNE, "Tune", 380, h - 60, 170, 34);
        button(hwnd, BTN_STALE, "Leftovers", 558, h - 60, 170, 34);
        button(hwnd, BTN_SHORTCUT, "Make shortcut", 736, h - 60, 170, 34);
        button(hwnd, BTN_REFRESH, "Refresh", 914, h - 60, 170, 34);
        layout(hwnd);

        UI.with(|cell| cell.borrow_mut().sample());

        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        SetTimer(hwnd, TIMER_ID, 1000, None);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = GetSystemMetrics(0);
        msg.wParam as i32
    }
}
