//! `yc-browser` — the engine in a window, with tabs and an address bar.
//!
//! ```text
//! yc-browser                      built-in start page
//! yc-browser page.html            local file
//! yc-browser https://ya.ru        real TLS fetch
//! yc-browser --screenshot out.png https://example.com
//! yc-browser --dump page.html     layout tree as text
//! ```
//!
//! Keys: Ctrl+L focuses the address bar, Enter navigates, Esc leaves it,
//! Ctrl+T opens a tab, Ctrl+W closes the active one, Ctrl+Tab cycles.

use std::ffi::c_void;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    CreateSolidBrush, DeleteDC, DeleteObject, EndPaint, FillRect, GetDC, GetTextExtentPoint32W,
    InvalidateRect, ReleaseDC, SelectObject, SetBkMode, SetTextColor, SetViewportOrgEx, TextOutW,
    UpdateWindow, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HBRUSH, HDC,
    HFONT, HGDIOBJ, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, LoadCursorW, PostQuitMessage, RegisterClassW, SetWindowLongPtrW,
    SetWindowTextW, ShowWindow, TranslateMessage, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW,
    CW_USEDEFAULT, GWLP_USERDATA, IDC_ARROW, MSG, SW_SHOW, WM_CHAR, WM_DESTROY, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEWHEEL, WM_NCCREATE, WM_PAINT, WM_SIZE, WNDCLASSW,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

use yc_engine::layout::{self, BoxNode, Rect};
use yc_engine::paint::{Renderer, View};
use yc_engine::style::{Color, Computed};
use yc_engine::{base_dir, error_page, net, parse_page, title_of, Document};

const DEMO: &str = include_str!("../examples/start.html");
const BG: Color = Color {
    r: 255,
    g: 255,
    b: 255,
};

/// Height of the tab strip above the address bar.
const TAB_STRIP: i32 = 30;
/// Height of the address bar strip.
const ADDRESS_STRIP: i32 = 42;
/// Everything above the page.
const CHROME: i32 = TAB_STRIP + ADDRESS_STRIP;

const VK_BACK: u32 = 0x08;
const VK_RETURN: u32 = 0x0d;
const VK_ESCAPE: u32 = 0x1b;
const VK_CONTROL: i32 = 0x11;

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn fill(hdc: HDC, x: i32, y: i32, w: i32, h: i32, color: u32) {
    unsafe {
        let brush: HBRUSH = CreateSolidBrush(color);
        let rect = RECT {
            left: x,
            top: y,
            right: x + w.max(0),
            bottom: y + h.max(0),
        };
        FillRect(hdc, &rect, brush);
        DeleteObject(brush as HGDIOBJ);
    }
}

/// One line of chrome text, truncated with an ellipsis when it does not fit.
/// The baseline is placed from the measured text extent instead of trusting
/// DT_VCENTER, which GDI drops on some faces.
fn label(hdc: HDC, font: HFONT, field: RECT, color: u32, text: &str) {
    let (x, y) = (field.left, field.top);
    let w = field.right - field.left;
    let h = field.bottom - field.top;
    if text.is_empty() || w <= 0 {
        return;
    }
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        SelectObject(hdc, font as HGDIOBJ);
        SetBkMode(hdc, 1); // TRANSPARENT
        SetTextColor(hdc, color);

        let mut extent = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(hdc, wide.as_ptr(), wide.len() as i32, &mut extent);
        if extent.cx > w {
            // Cut until the ellipsis fits, then append it.
            while !wide.is_empty() {
                wide.pop();
                let mut probe = wide.clone();
                probe.push(0x2026);
                let mut size = SIZE { cx: 0, cy: 0 };
                GetTextExtentPoint32W(hdc, probe.as_ptr(), probe.len() as i32, &mut size);
                if size.cx <= w {
                    wide = probe;
                    break;
                }
            }
            if wide.is_empty() {
                return;
            }
        }

        let mut size = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(hdc, wide.as_ptr(), wide.len() as i32, &mut size);
        let top = y + ((h - size.cy) / 2).max(0);
        TextOutW(hdc, x, top, wide.as_ptr(), wide.len() as i32);
    }
}

struct ChromeFonts {
    tab: HFONT,
    address: HFONT,
}

impl ChromeFonts {
    fn new() -> ChromeFonts {
        let face = to_wide("Segoe UI");
        let make = |height: i32, weight: i32| unsafe {
            CreateFontW(
                -height,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1, // DEFAULT_CHARSET
                4, // OUT_TT_PRECIS
                0, // CLIP_DEFAULT_PRECIS
                5, // CLEARTYPE_QUALITY
                0, // VARIABLE_PITCH
                face.as_ptr(),
            )
        };
        ChromeFonts {
            tab: make(12, 400),
            address: make(14, 400),
        }
    }
}

impl Drop for ChromeFonts {
    fn drop(&mut self) {
        unsafe {
            if !self.tab.is_null() {
                DeleteObject(self.tab as HGDIOBJ);
            }
            if !self.address.is_null() {
                DeleteObject(self.address as HGDIOBJ);
            }
        }
    }
}

struct Page {
    doc: Document,
    styles: Vec<Computed>,
    root: BoxNode,
    content_height: f32,
}

impl Page {
    fn build(
        source: &str,
        base: Option<&Path>,
        page_url: Option<&str>,
        width: f32,
        renderer: &Renderer,
    ) -> Page {
        let parsed = parse_page(source, base, page_url);
        let styles = yc_engine::style::compute(&parsed.doc, &parsed.sheet);
        let mut root = layout::build(&parsed.doc, &styles);
        let content_height = layout::layout(&mut root, width.max(1.0), &styles, renderer);
        Page {
            doc: parsed.doc,
            styles,
            root,
            content_height,
        }
    }
}

struct Tab {
    url: String,
    title: String,
    page: Page,
    scroll: f32,
}

impl Tab {
    /// Loads `target` (`None` is the start page). A failed fetch becomes an
    /// error page, so the tab always has something to show.
    fn open(target: Option<&str>, width: f32, renderer: &Renderer) -> Tab {
        let base_width = width.max(1.0);
        match target {
            None => Tab {
                url: "yc://start".to_string(),
                title: "Start".to_string(),
                page: Page::build(DEMO, None, None, base_width, renderer),
                scroll: 0.0,
            },
            Some(target) => {
                let resolved = resolve_address(target);
                let (source, base, url) = match net::load(&resolved) {
                    Ok(page) => (page.html, base_dir(&page.url), page.url.clone()),
                    Err(error) => {
                        eprintln!("load failed: {error}");
                        (error_page(&error), None, resolved.clone())
                    }
                };
                let page = Page::build(
                    &source,
                    base.as_deref(),
                    Some(url.as_str()),
                    base_width,
                    renderer,
                );
                let title = title_of(&page.doc);
                Tab {
                    url,
                    title: if title.is_empty() { resolved } else { title },
                    page,
                    scroll: 0.0,
                }
            }
        }
    }

    fn relayout(&mut self, width: f32, renderer: &Renderer) {
        let mut root = layout::build(&self.page.doc, &self.page.styles);
        let height = layout::layout(&mut root, width.max(1.0), &self.page.styles, renderer);
        self.page.root = root;
        self.page.content_height = height;
        self.scroll = self.scroll.clamp(0.0, self.max_scroll(height));
    }

    fn max_scroll(&self, viewport_height: f32) -> f32 {
        (self.page.content_height - viewport_height).max(0.0)
    }
}

/// `ya.ru` becomes `https://ya.ru`, a path that exists stays a path, and a
/// search-looking string goes to the start page's search host.
fn resolve_address(target: &str) -> String {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return "yc://start".to_string();
    }
    if trimmed.contains("://") || trimmed.starts_with("yc:") {
        return trimmed.to_string();
    }
    if Path::new(trimmed).exists() {
        return trimmed.to_string();
    }
    if trimmed.contains(' ') || !trimmed.contains('.') {
        let mut encoded = String::new();
        for byte in trimmed.as_bytes() {
            if byte.is_ascii_alphanumeric() {
                encoded.push(*byte as char);
            } else {
                encoded.push_str(&format!("%{byte:02X}"));
            }
        }
        return format!("https://duckduckgo.com/html/?q={encoded}");
    }
    format!("https://{trimmed}")
}

struct App {
    renderer: Renderer,
    fonts: ChromeFonts,
    tabs: Vec<Tab>,
    active: usize,
    address: String,
    editing: bool,
    viewport: Rect,
    back_dc: HDC,
    back_bmp: HBITMAP,
    back_w: i32,
    back_h: i32,
}

impl App {
    fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    fn page_viewport(&self) -> Rect {
        Rect {
            x: 0.0,
            y: 0.0,
            w: self.viewport.w.max(1.0),
            h: (self.viewport.h - CHROME as f32).max(1.0),
        }
    }

    fn max_scroll(&self) -> f32 {
        self.tab().max_scroll(self.page_viewport().h)
    }

    fn scroll_by(&mut self, delta: f32) {
        let limit = self.max_scroll();
        let tab = self.tab_mut();
        let next = (tab.scroll + delta).clamp(0.0, limit);
        if (next - tab.scroll).abs() > 0.01 {
            tab.scroll = next;
        }
    }

    fn ensure_back_buffer(&mut self, hdc: HDC, width: i32, height: i32) {
        if !self.back_dc.is_null() && self.back_w == width && self.back_h == height {
            return;
        }
        unsafe {
            if !self.back_bmp.is_null() {
                DeleteObject(self.back_bmp as HGDIOBJ);
            }
            if self.back_dc.is_null() {
                self.back_dc = CreateCompatibleDC(hdc);
            }
            self.back_bmp = CreateCompatibleBitmap(hdc, width.max(1), height.max(1));
            SelectObject(self.back_dc, self.back_bmp as HGDIOBJ);
            self.back_w = width;
            self.back_h = height;
        }
    }

    /// Paints into a back buffer and blits once: a scrolled page redraws with no
    /// flicker, which is the difference between a demo and a toy.
    fn present(&mut self, hwnd: HWND) {
        let mut client = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            GetClientRect(hwnd, &mut client);
        }
        let width = (client.right - client.left).max(1);
        let height = (client.bottom - client.top).max(1);
        self.viewport = Rect {
            x: 0.0,
            y: 0.0,
            w: width as f32,
            h: height as f32,
        };

        let view = self.page_viewport();
        unsafe {
            let window_dc = GetDC(hwnd);
            self.ensure_back_buffer(window_dc, width, height);

            // Page first, translated below the chrome, then the chrome on top.
            SetViewportOrgEx(self.back_dc, 0, CHROME, ptr::null_mut());
            let tab = &self.tabs[self.active];
            self.renderer.paint(
                self.back_dc,
                &tab.page.root,
                &tab.page.styles,
                &tab.page.doc,
                &View {
                    scroll: tab.scroll,
                    viewport: view,
                    background: BG,
                },
            );
            SetViewportOrgEx(self.back_dc, 0, 0, ptr::null_mut());

            let titles: Vec<String> = self.tabs.iter().map(|tab| tab.title.clone()).collect();
            paint_chrome(
                self.back_dc,
                width,
                &titles,
                self.active,
                &self.address,
                self.editing,
                &self.fonts,
            );

            BitBlt(window_dc, 0, 0, width, height, self.back_dc, 0, 0, SRCCOPY);
            ReleaseDC(hwnd, window_dc);
        }

        let limit = self.max_scroll();
        let tab = self.tab_mut();
        tab.scroll = tab.scroll.clamp(0.0, limit);
    }

    fn relayout(&mut self, width: f32) {
        let active = self.active;
        let renderer = &self.renderer;
        self.tabs[active].relayout(width, renderer);
    }

    /// Loads a URL into the active tab and keeps the address bar in step.
    fn navigate(&mut self, target: &str) {
        let width = self.page_viewport().w.max(1.0);
        let tab = Tab::open(Some(target), width, &self.renderer);
        self.address = tab.url.clone();
        self.tabs[self.active] = tab;
        self.editing = false;
    }

    fn new_tab(&mut self) {
        let width = self.page_viewport().w.max(1.0);
        let tab = Tab::open(None, width, &self.renderer);
        self.address = tab.url.clone();
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
    }

    fn close_tab(&mut self) {
        if self.tabs.len() == 1 {
            return;
        }
        self.tabs.remove(self.active);
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
        let width = self.page_viewport().w.max(1.0);
        self.tabs[self.active].relayout(width, &self.renderer);
        self.address = self.tabs[self.active].url.clone();
    }

    fn cycle_tab(&mut self, forward: bool) {
        if self.tabs.len() < 2 {
            return;
        }
        let count = self.tabs.len();
        self.active = if forward {
            (self.active + 1) % count
        } else {
            (self.active + count - 1) % count
        };
        let width = self.page_viewport().w.max(1.0);
        self.tabs[self.active].relayout(width, &self.renderer);
        self.address = self.tabs[self.active].url.clone();
    }
}

fn paint_chrome(
    hdc: HDC,
    width: i32,
    titles: &[String],
    active: usize,
    address: &str,
    editing: bool,
    fonts: &ChromeFonts,
) {
    // Tab strip.
    fill(hdc, 0, 0, width, TAB_STRIP, rgb(214, 219, 226));
    let count = titles.len().max(1) as i32;
    let tab_w = (width / count).clamp(110, 210);
    for (index, title) in titles.iter().enumerate() {
        let x = index as i32 * tab_w;
        if index == active {
            fill(hdc, x, 0, tab_w - 2, TAB_STRIP, rgb(255, 255, 255));
        }
        let shown = if title.is_empty() {
            "New tab"
        } else {
            title.as_str()
        };
        label(
            hdc,
            fonts.tab,
            RECT {
                left: x + 10,
                top: 0,
                right: x + tab_w - 14,
                bottom: TAB_STRIP,
            },
            if index == active {
                rgb(32, 33, 36)
            } else {
                rgb(90, 96, 104)
            },
            shown,
        );
    }
    fill(hdc, 0, TAB_STRIP - 1, width, 1, rgb(196, 202, 210));

    // Address strip.
    let top = TAB_STRIP;
    fill(hdc, 0, top, width, ADDRESS_STRIP, rgb(241, 243, 244));
    let field = RECT {
        left: 8,
        top: top + 7,
        right: width - 8,
        bottom: top + ADDRESS_STRIP - 7,
    };
    fill(
        hdc,
        field.left,
        field.top,
        field.right - field.left,
        field.bottom - field.top,
        rgb(201, 206, 214),
    );
    fill(
        hdc,
        field.left + 1,
        field.top + 1,
        field.right - field.left - 2,
        field.bottom - field.top - 2,
        rgb(255, 255, 255),
    );
    let shown = if editing {
        format!("{address}|")
    } else {
        address.to_string()
    };
    label(
        hdc,
        fonts.address,
        RECT {
            left: field.left + 10,
            top: field.top,
            right: field.right - 10,
            bottom: field.bottom,
        },
        rgb(32, 33, 36),
        &shown,
    );
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;

    match message {
        WM_NCCREATE => {
            let create = lparam as *const CREATESTRUCTW;
            let passed = (*create).lpCreateParams as *mut App;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, passed as isize);
            1
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut paint: PAINTSTRUCT = std::mem::zeroed();
            BeginPaint(hwnd, &mut paint);
            if !app.is_null() {
                (*app).present(hwnd);
            }
            EndPaint(hwnd, &paint);
            0
        }
        WM_SIZE => {
            if !app.is_null() {
                let width = (lparam as u32 & 0xFFFF) as f32;
                (*app).viewport.w = width;
                (*app).relayout(width);
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_MOUSEWHEEL => {
            if !app.is_null() {
                let delta = ((wparam >> 16) as i16) as i32;
                let steps = delta as f32 / 120.0;
                (*app).scroll_by(-steps * 90.0);
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            if !app.is_null() {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                if y < TAB_STRIP {
                    let app = &mut *app;
                    let width = app.viewport.w as i32;
                    let count = app.tabs.len().max(1) as i32;
                    let tab_w = (width / count).clamp(110, 210);
                    let index = (x / tab_w.max(1)) as usize;
                    if index < app.tabs.len() && index != app.active {
                        app.active = index;
                        let page_width = app.page_viewport().w.max(1.0);
                        let renderer = &app.renderer;
                        app.tabs[index].relayout(page_width, renderer);
                        app.address = app.tabs[index].url.clone();
                    }
                } else {
                    (*app).editing = (TAB_STRIP..CHROME).contains(&y);
                }
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_CHAR => {
            if !app.is_null() && (*app).editing {
                let code = wparam as u32;
                if code >= 0x20 {
                    if let Some(character) = char::from_u32(code) {
                        (*app).address.push(character);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
            }
            0
        }
        WM_KEYDOWN => {
            if app.is_null() {
                return 0;
            }
            let key = wparam as u32;
            let ctrl = unsafe { GetKeyState(VK_CONTROL) } as u16 & 0x8000 != 0;

            if ctrl {
                match key {
                    0x4c => {
                        // Ctrl+L
                        (*app).editing = true;
                        (*app).address = (*app).tab().url.clone();
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                    0x54 => {
                        // Ctrl+T
                        (*app).new_tab();
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                    0x57 => {
                        // Ctrl+W
                        (*app).close_tab();
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                    0x09 => {
                        // Ctrl+Tab
                        (*app).cycle_tab(true);
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                    _ => {}
                }
            }

            if (*app).editing {
                match key {
                    VK_BACK => {
                        (*app).address.pop();
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                    VK_RETURN => {
                        let target = (*app).address.clone();
                        (*app).navigate(&target);
                        if !(*app).tab().title.is_empty() {
                            let caption =
                                to_wide(&format!("{} — yc-browser (Rust)", (*app).tab().title));
                            SetWindowTextW(hwnd, caption.as_ptr());
                        }
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                    VK_ESCAPE => {
                        (*app).editing = false;
                        (*app).address = (*app).tab().url.clone();
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                    _ => {}
                }
                return 0;
            }

            let page = (*app).page_viewport().h - 40.0;
            match key {
                0x21 => (*app).scroll_by(-page),  // Page Up
                0x22 => (*app).scroll_by(page),   // Page Down
                0x24 => (*app).scroll_by(-1.0e9), // Home
                0x23 => (*app).scroll_by(1.0e9),  // End
                0x28 => (*app).scroll_by(60.0),   // Down
                0x26 => (*app).scroll_by(-60.0),  // Up
                _ => return DefWindowProcW(hwnd, message, wparam, lparam),
            }
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn parse_args() -> (Option<String>, i32, i32, Option<String>, bool) {
    let mut url = None;
    let mut width = 420;
    let mut height = 860;
    let mut screenshot = None;
    let mut dump = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--width" => {
                width = args.next().and_then(|v| v.parse().ok()).unwrap_or(width);
            }
            "--height" => {
                height = args.next().and_then(|v| v.parse().ok()).unwrap_or(height);
            }
            "--screenshot" | "-s" => screenshot = args.next(),
            "--dump" => dump = true,
            "--help" | "-h" => {
                println!(
                    "yc-browser [--width N] [--height N] [--screenshot out.png] [--dump] [url]"
                );
                std::process::exit(0);
            }
            other => url = Some(other.to_string()),
        }
    }
    (url, width, height, screenshot, dump)
}

fn main() {
    let (url, width, height, screenshot, dump) = parse_args();

    let renderer = match Renderer::new() {
        Some(renderer) => renderer,
        None => {
            eprintln!("cannot create a device context");
            std::process::exit(1);
        }
    };

    let tab = Tab::open(url.as_deref(), width as f32, &renderer);

    if dump {
        print_tree(&tab.page.root, &tab.page.styles, &tab.page.doc, 0);
        println!(
            "content height: {} px, viewport {}x{}",
            tab.page.content_height, width, height
        );
        return;
    }

    if let Some(path) = screenshot {
        let page_height = tab.page.content_height.ceil().max(1.0) as i32;
        let shot_h = (page_height + CHROME).clamp(CHROME + 1, 12000);
        let pixels = render_to_rgba(&renderer, &tab, width, shot_h);
        let png = yc_engine::png::encode(width as u32, shot_h as u32, &pixels);
        match std::fs::write(&path, png) {
            Ok(()) => println!("{path}: {width}x{shot_h}"),
            Err(error) => {
                eprintln!("{path}: {error}");
                std::process::exit(1);
            }
        }
        return;
    }

    let class = to_wide("YcEngineWindow");
    let caption = to_wide(&format!(
        "{} — yc-browser (Rust)",
        if tab.title.is_empty() {
            tab.url.as_str()
        } else {
            tab.title.as_str()
        }
    ));

    unsafe {
        let instance = GetModuleHandleW(ptr::null());
        let mut window_class: WNDCLASSW = std::mem::zeroed();
        window_class.lpfnWndProc = Some(wnd_proc);
        window_class.hInstance = instance;
        window_class.lpszClassName = class.as_ptr();
        window_class.hCursor = LoadCursorW(ptr::null_mut(), IDC_ARROW);
        window_class.style = CS_HREDRAW | CS_VREDRAW;
        if RegisterClassW(&window_class) == 0 {
            eprintln!("cannot register the window class");
            std::process::exit(1);
        }

        let mut app = Box::new(App {
            renderer,
            fonts: ChromeFonts::new(),
            address: tab.url.clone(),
            tabs: vec![tab],
            active: 0,
            editing: false,
            viewport: Rect {
                x: 0.0,
                y: 0.0,
                w: width as f32,
                h: height as f32,
            },
            back_dc: ptr::null_mut(),
            back_bmp: ptr::null_mut(),
            back_w: 0,
            back_h: 0,
        });

        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            caption.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            width + 16,
            height + 39 + CHROME,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            &mut *app as *mut App as *const c_void,
        );
        if hwnd.is_null() {
            eprintln!("cannot create the window");
            std::process::exit(1);
        }
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);

        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }

        if !app.back_bmp.is_null() {
            DeleteObject(app.back_bmp as HGDIOBJ);
        }
        if !app.back_dc.is_null() {
            DeleteDC(app.back_dc);
        }
    }
}

/// Renders chrome plus the whole page into an offscreen 32-bit DIB and returns
/// RGBA bytes.
fn render_to_rgba(renderer: &Renderer, tab: &Tab, width: i32, height: i32) -> Vec<u8> {
    unsafe {
        let screen = GetDC(ptr::null_mut());
        let mem = CreateCompatibleDC(screen);

        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bits: *mut c_void = ptr::null_mut();
        let dib = CreateDIBSection(mem, &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        let previous = SelectObject(mem, dib as HGDIOBJ);

        SetViewportOrgEx(mem, 0, CHROME, ptr::null_mut());
        renderer.paint(
            mem,
            &tab.page.root,
            &tab.page.styles,
            &tab.page.doc,
            &View {
                scroll: 0.0,
                viewport: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: width as f32,
                    h: (height - CHROME) as f32,
                },
                background: BG,
            },
        );
        SetViewportOrgEx(mem, 0, 0, ptr::null_mut());

        let fonts = ChromeFonts::new();
        paint_chrome(
            mem,
            width,
            std::slice::from_ref(&tab.title),
            0,
            &tab.url,
            false,
            &fonts,
        );
        drop(fonts);

        let count = (width as usize) * (height as usize) * 4;
        let mut rgba = vec![0u8; count];
        if !bits.is_null() {
            let slice = std::slice::from_raw_parts(bits as *const u8, count);
            // GDI DIB is BGRA in memory; PNG wants RGBA.
            for i in (0..count).step_by(4) {
                rgba[i] = slice[i + 2];
                rgba[i + 1] = slice[i + 1];
                rgba[i + 2] = slice[i];
                rgba[i + 3] = 255;
            }
        }

        SelectObject(mem, previous);
        DeleteObject(dib as HGDIOBJ);
        DeleteDC(mem);
        ReleaseDC(ptr::null_mut(), screen);
        rgba
    }
}

fn print_tree(b: &BoxNode, styles: &[Computed], doc: &Document, depth: usize) {
    let name = doc
        .element(b.node)
        .map(|e| e.name.clone())
        .unwrap_or_else(|| "#text".to_string());
    let style = &styles[b.node];
    println!(
        "{:indent$}{:<10} box {:.0}x{:.0} at {:.0},{:.0}  display {:?} font {:.0}{}{}",
        "",
        if b.anonymous { "anon" } else { name.as_str() },
        b.rect.w,
        b.rect.h,
        b.rect.x,
        b.rect.y,
        style.display,
        style.font_size,
        if style.bold { " bold" } else { "" },
        if b.lines.is_empty() {
            String::new()
        } else {
            format!(" lines {}", b.lines.len())
        },
        indent = depth * 2
    );
    for child in &b.children {
        print_tree(child, styles, doc, depth + 1);
    }
}

#[allow(dead_code)]
fn unused(_: SIZE) {}
