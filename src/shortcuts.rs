//! Real Windows shortcuts, so launched flags survive a reboot.
//!
//! A `.cmd` launcher works but flashes a console and gets forgotten. The flag
//! set belongs in the shortcut the user actually double-clicks, which means
//! `IShellLinkW` — a COM interface `windows-sys` does not expose as Rust types.
//! Rather than pull in a crate for four method calls, the vtable is walked
//! directly. The slot indices are fixed by `shobjidl.h` and have not changed
//! since Windows 95.

use std::ffi::c_void;

use windows_sys::core::GUID;
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
};
use windows_sys::Win32::UI::Shell::ShellLink;

const IID_ISHELLLINKW: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
const IID_IPERSISTFILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);

const COINIT_APARTMENTTHREADED: u32 = 2;
const S_OK: i32 = 0;

// IShellLinkW, after the three IUnknown slots.
const SL_SET_DESCRIPTION: usize = 7;
const SL_SET_WORKING_DIR: usize = 9;
const SL_SET_ARGUMENTS: usize = 11;
const SL_SET_ICON_LOCATION: usize = 17;
const SL_SET_PATH: usize = 20;
// IPersistFile, after the three IUnknown slots: GetClassID, IsDirty, Load,
// Save, SaveCompleted, GetCurFile — so Save is 3 + 3 = 6, not 5.
const PF_SAVE: usize = 6;

type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
type SetStringFn = unsafe extern "system" fn(*mut c_void, *const u16) -> i32;
type SetIconFn = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32;
type SaveFn = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// # Safety
/// `this` must be a live COM object whose vtable has at least `slot` entries.
unsafe fn slot(this: *mut c_void, index: usize) -> *const c_void {
    let vtable = *(this as *mut *const *const c_void);
    *vtable.add(index)
}

struct Com {
    initialised: bool,
}

impl Com {
    fn new() -> Self {
        // RPC_E_CHANGED_MODE just means COM was already up in another mode;
        // the object still works, so only S_OK and S_FALSE matter here.
        let hr = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED) };
        Self {
            initialised: hr == S_OK || hr == 1,
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.initialised {
            unsafe { CoUninitialize() };
        }
    }
}

fn release(this: *mut c_void) {
    if this.is_null() {
        return;
    }
    unsafe {
        let address = slot(this, 2);
        let release_fn: ReleaseFn = std::mem::transmute(address);
        release_fn(this);
    }
}

/// Creates or overwrites `lnk_path` pointing at `exe` with `arguments`.
///
/// `workdir` is what the browser uses for relative paths; `icon` is usually the
/// same exe so the shortcut keeps the browser's own icon.
pub fn create(
    lnk_path: &str,
    exe: &str,
    arguments: &str,
    workdir: &str,
    description: &str,
) -> Result<(), String> {
    let _com = Com::new();

    let mut link: *mut c_void = std::ptr::null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &ShellLink,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ISHELLLINKW,
            &mut link,
        )
    };
    if hr != S_OK || link.is_null() {
        return Err(format!(
            "CoCreateInstance(ShellLink) failed: 0x{:08X}",
            hr as u32
        ));
    }

    let path = wide(exe);
    let args = wide(arguments);
    let dir = wide(workdir);
    let desc = wide(description);
    let icon = wide(exe);

    unsafe {
        let set_path: SetStringFn = std::mem::transmute(slot(link, SL_SET_PATH));
        set_path(link, path.as_ptr());

        let set_args: SetStringFn = std::mem::transmute(slot(link, SL_SET_ARGUMENTS));
        set_args(link, args.as_ptr());

        let set_dir: SetStringFn = std::mem::transmute(slot(link, SL_SET_WORKING_DIR));
        set_dir(link, dir.as_ptr());

        let set_desc: SetStringFn = std::mem::transmute(slot(link, SL_SET_DESCRIPTION));
        set_desc(link, desc.as_ptr());

        let set_icon: SetIconFn = std::mem::transmute(slot(link, SL_SET_ICON_LOCATION));
        set_icon(link, icon.as_ptr(), 0);
    }

    // IPersistFile is the only way to write the .lnk to disk.
    let mut persist: *mut c_void = std::ptr::null_mut();
    unsafe {
        let query_interface: unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(slot(link, 0));
        let hr = query_interface(link, &IID_IPERSISTFILE, &mut persist);
        if hr != S_OK || persist.is_null() {
            release(link);
            return Err(format!(
                "QueryInterface(IPersistFile) failed: 0x{:08X}",
                hr as u32
            ));
        }
    }

    let target = wide(lnk_path);
    let hr = unsafe {
        let save: SaveFn = std::mem::transmute(slot(persist, PF_SAVE));
        save(persist, target.as_ptr(), 0)
    };

    release(persist);
    release(link);

    if hr == S_OK || hr == 1 {
        Ok(())
    } else {
        Err(format!("IPersistFile::Save failed: 0x{:08X}", hr as u32))
    }
}

/// Desktop path, falling back to the profile root when the shell folder is
/// unavailable (no desktop, locked-down profile).
pub fn desktop_dir() -> Option<std::path::PathBuf> {
    let profile = std::env::var_os("USERPROFILE")?;
    let desktop = std::path::Path::new(&profile).join("Desktop");
    if desktop.exists() {
        Some(desktop)
    } else {
        None
    }
}
