//! `yc-browser` — the engine in a window.
//!
//! ```text
//! yc-browser                      built-in demo page
//! yc-browser page.html            local file
//! yc-browser http://example.com   plain http
//! yc-browser --screenshot out.png page.html
//! yc-browser --dump page.html     layout tree as text
//! ```

use std::ffi::c_void;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC,
    DeleteObject, EndPaint, GetDC, InvalidateRect, ReleaseDC, SelectObject, UpdateWindow,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, PAINTSTRUCT,
    SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, LoadCursorW, PostQuitMessage, RegisterClassW, SetWindowLongPtrW, ShowWindow,
    TranslateMessage, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, GWLP_USERDATA,
    IDC_ARROW, MSG, SW_SHOW, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_MOUSEWHEEL, WM_NCCREATE,
    WM_PAINT, WM_SIZE, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

use yc_engine::layout::{self, BoxNode, Rect};
use yc_engine::paint::{Renderer, View};
use yc_engine::style::{Color, Computed};
use yc_engine::{base_dir, error_page, html, net, parse_page, title_of, Document};

const DEMO: &str = include_str!("../examples/start.html");
const BG: Color = Color {
    r: 255,
    g: 255,
    b: 255,
};

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct Page {
    doc: Document,
    styles: Vec<Computed>,
    root: BoxNode,
    content_height: f32,
}

impl Page {
    fn build(source: &str, base: Option<&Path>, width: f32, renderer: &Renderer) -> Page {
        let parsed = parse_page(source, base);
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

struct App {
    renderer: Renderer,
    page: Page,
    scroll: f32,
    viewport: Rect,
    back_dc: HDC,
    back_bmp: HBITMAP,
    back_w: i32,
    back_h: i32,
}

impl App {
    fn max_scroll(&self) -> f32 {
        (self.page.content_height - self.viewport.h).max(0.0)
    }

    fn scroll_by(&mut self, delta: f32) {
        let next = (self.scroll + delta).clamp(0.0, self.max_scroll());
        if (next - self.scroll).abs() > 0.01 {
            self.scroll = next;
        }
    }

    fn ensure_back_buffer(&mut self, hdc: HDC, width: i32, height: i32) {
        if !self.back_dc.is_null() && self.back_w == width && self.back_h == height {
            return;
        }
        unsafe {
            if !self.back_bmp.is_null() {
                DeleteObject(self.back_bmp);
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

        unsafe {
            let window_dc = GetDC(hwnd);
            self.ensure_back_buffer(window_dc, width, height);
            self.renderer.paint(
                self.back_dc,
                &self.page.root,
                &self.page.styles,
                &self.page.doc,
                &View {
                    scroll: self.scroll,
                    viewport: self.viewport,
                    background: BG,
                },
            );
            BitBlt(window_dc, 0, 0, width, height, self.back_dc, 0, 0, SRCCOPY);
            ReleaseDC(hwnd, window_dc);
        }
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
    }

    fn relayout(&mut self, width: f32) {
        let base_doc = &self.page.doc;
        let _ = base_doc;
        // Re-run layout only: parsing and the cascade do not depend on width.
        let mut root = layout::build(&self.page.doc, &self.page.styles);
        let height = layout::layout(&mut root, width.max(1.0), &self.page.styles, &self.renderer);
        self.page.root = root;
        self.page.content_height = height;
    }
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
        WM_KEYDOWN => {
            if !app.is_null() {
                let page = (*app).viewport.h - 40.0;
                match wparam as u32 {
                    0x21 => (*app).scroll_by(-page),  // Page Up
                    0x22 => (*app).scroll_by(page),   // Page Down
                    0x24 => (*app).scroll_by(-1.0e9), // Home
                    0x23 => (*app).scroll_by(1.0e9),  // End
                    0x28 => (*app).scroll_by(60.0),   // Down
                    0x26 => (*app).scroll_by(-60.0),  // Up
                    _ => return DefWindowProcW(hwnd, message, wparam, lparam),
                }
                InvalidateRect(hwnd, ptr::null(), 0);
            }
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

    let (source, base, label) = match &url {
        None => (DEMO.to_string(), None, "built-in demo".to_string()),
        Some(url) => match net::load(url) {
            Ok(page) => (page.html, base_dir(&page.url), page.url.clone()),
            Err(error) => (error_page(&error), None, url.clone()),
        },
    };

    let base_ref = base.as_deref();
    let mut page = Page::build(&source, base_ref, width as f32, &renderer);
    let title = title_of(&page.doc);

    if dump {
        print_tree(&page.root, &page.styles, &page.doc, 0);
        println!(
            "content height: {} px, viewport {}x{}",
            page.content_height, width, height
        );
        return;
    }

    if let Some(path) = screenshot {
        let page_height = page.content_height.ceil().max(1.0) as i32;
        let shot_h = page_height.clamp(1, 12000);
        let pixels = render_to_rgba(&renderer, &page, width, shot_h);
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
        if title.is_empty() {
            label.as_str()
        } else {
            title.as_str()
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
            page: Page {
                doc: std::mem::replace(&mut page.doc, html::parse("")),
                styles: std::mem::take(&mut page.styles),
                root: std::mem::take(&mut page.root),
                content_height: page.content_height,
            },
            scroll: 0.0,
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
            height + 39,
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
            DeleteObject(app.back_bmp);
        }
        if !app.back_dc.is_null() {
            DeleteDC(app.back_dc);
        }
    }
}

/// Renders a full page into an offscreen 32-bit DIB and returns RGBA bytes.
fn render_to_rgba(renderer: &Renderer, page: &Page, width: i32, height: i32) -> Vec<u8> {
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

        renderer.paint(
            mem,
            &page.root,
            &page.styles,
            &page.doc,
            &View {
                scroll: 0.0,
                viewport: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: width as f32,
                    h: height as f32,
                },
                background: BG,
            },
        );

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
        DeleteObject(dib);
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
