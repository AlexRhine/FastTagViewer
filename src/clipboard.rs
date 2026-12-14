//! Pure-Rust native Windows clipboard (CF_HDROP + Preferred DropEffect) and
//! Windows Light/Dark system theme detection via Win32 FFI (zero extra crates).

use std::ffi::OsStr;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct ClipboardFiles {
    pub paths: Vec<PathBuf>,
    pub is_cut: bool,
}

const CF_HDROP: u32 = 15;
const GMEM_MOVEABLE: u32 = 0x0002;
const GMEM_ZEROINIT: u32 = 0x0040;
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;

const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as isize;
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;

#[repr(C)]
struct DropFiles {
    p_files: u32,
    pt_x: i32,
    pt_y: i32,
    f_nc: i32,
    f_wide: i32,
}

#[link(name = "user32")]
extern "system" {
    fn OpenClipboard(hwnd_new_owner: isize) -> i32;
    fn EmptyClipboard() -> i32;
    fn CloseClipboard() -> i32;
    fn SetClipboardData(u_format: u32, h_mem: isize) -> isize;
    fn GetClipboardData(u_format: u32) -> isize;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
    fn RegisterClipboardFormatW(lpsz_format: *const u16) -> u32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> isize;
    fn GlobalLock(h_mem: isize) -> *mut u8;
    fn GlobalUnlock(h_mem: isize) -> i32;
    fn GlobalFree(h_mem: isize) -> isize;
}

#[link(name = "shell32")]
extern "system" {
    fn DragQueryFileW(h_drop: isize, i_file: u32, lpsz_file: *mut u16, cch: u32) -> u32;
}

#[link(name = "advapi32")]
extern "system" {
    fn RegGetValueW(
        hkey: isize,
        lp_sub_key: *const u16,
        lp_value: *const u16,
        dw_flags: u32,
        pdw_type: *mut u32,
        pv_data: *mut u8,
        pcb_data: *mut u32,
    ) -> i32;
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn preferred_drop_effect_format() -> u32 {
    let name = to_wide_null("Preferred DropEffect");
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
}

/// Put file paths onto the real Windows Explorer clipboard (`CF_HDROP` + `Preferred DropEffect`).
/// Works seamlessly with Windows Explorer, WeChat, QQ, and pasting inside FastTagViewer.
pub fn set_clipboard_files(paths: &[PathBuf], is_cut: bool) -> Result<(), String> {
    if paths.is_empty() {
        return Err("没有可复制的文件".into());
    }

    // Build UTF-16LE double-null-terminated file list after DropFiles header
    let mut wide_chars: Vec<u16> = Vec::new();
    for p in paths {
        let s = p.to_string_lossy().replace('/', "\\");
        wide_chars.extend(OsStr::new(&s).encode_wide());
        wide_chars.push(0);
    }
    wide_chars.push(0); // final terminating null

    let hdr_size = std::mem::size_of::<DropFiles>();
    let total_bytes = hdr_size + wide_chars.len() * 2;

    unsafe {
        if OpenClipboard(0) == 0 {
            return Err("无法打开系统剪贴板（可能正被其他程序占用）".into());
        }
        EmptyClipboard();

        let h_drop = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total_bytes);
        if h_drop == 0 {
            CloseClipboard();
            return Err("分配剪贴板内存失败".into());
        }
        let ptr = GlobalLock(h_drop);
        if ptr.is_null() {
            GlobalFree(h_drop);
            CloseClipboard();
            return Err("锁定剪贴板内存失败".into());
        }

        let df = DropFiles {
            p_files: hdr_size as u32,
            pt_x: 0,
            pt_y: 0,
            f_nc: 0,
            f_wide: 1,
        };
        std::ptr::copy_nonoverlapping(&df as *const DropFiles as *const u8, ptr, hdr_size);
        std::ptr::copy_nonoverlapping(
            wide_chars.as_ptr() as *const u8,
            ptr.add(hdr_size),
            wide_chars.len() * 2,
        );
        GlobalUnlock(h_drop);

        if SetClipboardData(CF_HDROP, h_drop) == 0 {
            GlobalFree(h_drop);
            CloseClipboard();
            return Err("写入系统剪贴板失败".into());
        }

        // Also set Preferred DropEffect so Explorer & FastTagViewer know Copy vs Cut
        let fmt_effect = preferred_drop_effect_format();
        if fmt_effect != 0 {
            let h_eff = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 4);
            if h_eff != 0 {
                let p_eff = GlobalLock(h_eff);
                if !p_eff.is_null() {
                    let eff: u32 = if is_cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY };
                    std::ptr::copy_nonoverlapping(&eff as *const u32 as *const u8, p_eff, 4);
                    GlobalUnlock(h_eff);
                    if SetClipboardData(fmt_effect, h_eff) == 0 {
                        GlobalFree(h_eff);
                    }
                } else {
                    GlobalFree(h_eff);
                }
            }
        }

        CloseClipboard();
    }

    Ok(())
}

/// Read file paths and Copy/Cut flag from the real Windows system clipboard.
pub fn get_clipboard_files() -> Option<ClipboardFiles> {
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP) == 0 {
            return None;
        }
        if OpenClipboard(0) == 0 {
            return None;
        }

        let mut paths = Vec::new();
        let h_drop = GetClipboardData(CF_HDROP);
        if h_drop != 0 {
            let count = DragQueryFileW(h_drop, 0xFFFF_FFFF, std::ptr::null_mut(), 0);
            for i in 0..count {
                let len = DragQueryFileW(h_drop, i, std::ptr::null_mut(), 0);
                if len > 0 {
                    let mut buf = vec![0u16; (len as usize) + 1];
                    let got = DragQueryFileW(h_drop, i, buf.as_mut_ptr(), len + 1);
                    if got > 0 {
                        let os = std::ffi::OsString::from_wide(&buf[..got as usize]);
                        paths.push(PathBuf::from(os));
                    }
                }
            }
        }

        let mut is_cut = false;
        let fmt_effect = preferred_drop_effect_format();
        if fmt_effect != 0 && IsClipboardFormatAvailable(fmt_effect) != 0 {
            let h_eff = GetClipboardData(fmt_effect);
            if h_eff != 0 {
                let p_eff = GlobalLock(h_eff);
                if !p_eff.is_null() {
                    let mut eff: u32 = 0;
                    std::ptr::copy_nonoverlapping(p_eff, &mut eff as *mut u32 as *mut u8, 4);
                    GlobalUnlock(h_eff);
                    is_cut = (eff & DROPEFFECT_MOVE) != 0;
                }
            }
        }

        CloseClipboard();

        if paths.is_empty() {
            None
        } else {
            Some(ClipboardFiles { paths, is_cut })
        }
    }
}

/// Detect whether Windows currently uses Dark mode for apps (`AppsUseLightTheme == 0`).
pub fn is_windows_dark_theme() -> bool {
    let subkey = to_wide_null(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value = to_wide_null("AppsUseLightTheme");
    let mut data: u32 = 0;
    let mut size: u32 = 4;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut data as *mut u32 as *mut u8,
            &mut size,
        )
    };
    if status == 0 {
        data == 0
    } else {
        true // default dark if registry value missing
    }
}
