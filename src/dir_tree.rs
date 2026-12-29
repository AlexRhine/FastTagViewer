use crate::model::natural_cmp;
use crate::storage::{canonicalize_display_path, normalize_folder_key};
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeNodeIcon {
    QuickAccessStar,
    ThisPcMonitor,
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Drive { is_network: bool },
    Folder,
}

#[derive(Debug, Clone)]
pub struct QuickAccessEntry {
    pub path: PathBuf,
    pub label: String,
    pub icon: TreeNodeIcon,
}

#[derive(Debug, Clone)]
pub struct DriveEntry {
    pub path: PathBuf,
    pub label: String,
    pub is_network: bool,
}

#[derive(Debug)]
enum TreeMsg {
    DrivesLoaded {
        quick_access: Vec<QuickAccessEntry>,
        drives: Vec<DriveEntry>,
    },
    ChildrenLoaded {
        parent_key: String,
        children: Vec<PathBuf>,
    },
}

pub const BRANCH_QUICK_ACCESS: &str = "qa";
pub const BRANCH_THIS_PC: &str = "pc";

pub fn branch_node_key(branch: &str, path: &Path) -> String {
    format!("{}|{}", branch, normalize_folder_key(path))
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct ShFileInfoW {
    h_icon: usize,
    i_icon: i32,
    dw_attributes: u32,
    sz_display_name: [u16; 260],
    sz_type_name: [u16; 80],
}

#[cfg(target_os = "windows")]
#[link(name = "shell32")]
extern "system" {
    fn SHGetFileInfoW(
        psz_path: *const u16,
        dw_file_attributes: u32,
        psfi: *mut ShFileInfoW,
        cb_file_info: u32,
        u_flags: u32,
    ) -> usize;
}

#[cfg(target_os = "windows")]
#[link(name = "kernel32")]
extern "system" {
    fn GetLogicalDrives() -> u32;
    fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
}

#[cfg(target_os = "windows")]
#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(pv_reserved: *const core::ffi::c_void, dw_co_init: u32) -> i32;
    fn CoUninitialize();
}

#[cfg(target_os = "windows")]
fn query_windows_drive_info(letter: char) -> (String, bool) {
    const SHGFI_DISPLAYNAME: u32 = 0x0000_0200;
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_REMOTE: u32 = 4;
    const DRIVE_CDROM: u32 = 5;

    let wide_root: [u16; 4] = [letter as u16, b':' as u16, b'\\' as u16, 0];
    let drive_type = unsafe { GetDriveTypeW(wide_root.as_ptr()) };
    let is_network = drive_type == DRIVE_REMOTE;

    let mut sfi = ShFileInfoW {
        h_icon: 0,
        i_icon: 0,
        dw_attributes: 0,
        sz_display_name: [0u16; 260],
        sz_type_name: [0u16; 80],
    };

    let ok = unsafe {
        SHGetFileInfoW(
            wide_root.as_ptr(),
            0,
            &mut sfi,
            core::mem::size_of::<ShFileInfoW>() as u32,
            SHGFI_DISPLAYNAME,
        )
    };
    if ok != 0 {
        let len = sfi
            .sz_display_name
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(sfi.sz_display_name.len());
        let name = String::from_utf16_lossy(&sfi.sz_display_name[..len])
            .trim()
            .to_string();
        if !name.is_empty() {
            return (name, is_network);
        }
    }

    let fallback = match drive_type {
        DRIVE_REMOTE => format!("网络驱动器 ({}:)", letter),
        DRIVE_REMOVABLE => format!("可移动磁盘 ({}:)", letter),
        DRIVE_CDROM => format!("CD 驱动器 ({}:)", letter),
        _ => format!("本地磁盘 ({}:)", letter),
    };
    (fallback, is_network)
}

fn collect_quick_access_entries() -> Vec<QuickAccessEntry> {
    let candidates: [(&str, Option<PathBuf>, TreeNodeIcon); 4] = [
        ("桌面", dirs::desktop_dir(), TreeNodeIcon::Desktop),
        ("下载", dirs::download_dir(), TreeNodeIcon::Downloads),
        ("文档", dirs::document_dir(), TreeNodeIcon::Documents),
        ("图片", dirs::picture_dir(), TreeNodeIcon::Pictures),
    ];
    let mut out = Vec::with_capacity(4);
    let mut seen = HashSet::new();
    for (label, opt_path, icon) in candidates {
        if let Some(p) = opt_path {
            let clean = canonicalize_display_path(&p);
            if clean.is_dir() {
                let key = normalize_folder_key(&clean);
                if seen.insert(key) {
                    out.push(QuickAccessEntry {
                        path: clean,
                        label: label.to_string(),
                        icon,
                    });
                }
            }
        }
    }
    out
}

/// Explorer-style lazy asynchronous Windows directory tree with:
/// - `快速访问` (桌面、下载、文档、图片)
/// - `此电脑` (real Windows Shell volume names & drive types)
pub struct LazyDirTree {
    pub quick_access: Vec<QuickAccessEntry>,
    pub drives: Vec<DriveEntry>,
    pub quick_access_expanded: bool,
    pub this_pc_expanded: bool,
    pub children_cache: HashMap<String, Vec<PathBuf>>,
    pub loading: HashSet<String>,
    /// Branch-qualified expansion keys (`"qa|<norm_path>"` or `"pc|<norm_path>"`)
    pub expanded: HashSet<String>,
    pub drives_loaded: bool,
    pub pending_scroll_node_key: Option<String>,
    tx: Sender<TreeMsg>,
    rx: Receiver<TreeMsg>,
}

impl LazyDirTree {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = unbounded();
        let mut tree = Self {
            quick_access: collect_quick_access_entries(),
            drives: Vec::new(),
            quick_access_expanded: true,
            this_pc_expanded: true,
            children_cache: HashMap::new(),
            loading: HashSet::new(),
            expanded: HashSet::new(),
            drives_loaded: false,
            pending_scroll_node_key: None,
            tx,
            rx,
        };
        tree.refresh_drives(ctx);
        tree
    }

    pub fn refresh_drives(&mut self, ctx: egui::Context) {
        self.drives_loaded = false;
        let tx = self.tx.clone();
        thread::spawn(move || {
            #[cfg(target_os = "windows")]
            let com_hr = unsafe { CoInitializeEx(core::ptr::null(), 0x2) };

            let quick_access = collect_quick_access_entries();
            let mut drives = Vec::new();

            #[cfg(target_os = "windows")]
            {
                let mask = unsafe { GetLogicalDrives() };
                for idx in 0u32..26 {
                    if (mask & (1u32 << idx)) == 0 {
                        continue;
                    }
                    let letter = (b'A' + idx as u8) as char;
                    let root = PathBuf::from(format!("{}:\\", letter));
                    if root.exists() {
                        let (label, is_network) = query_windows_drive_info(letter);
                        drives.push(DriveEntry {
                            path: root,
                            label,
                            is_network,
                        });
                    }
                }
            }

            #[cfg(not(target_os = "windows"))]
            {
                for letter in b'A'..=b'Z' {
                    let root = PathBuf::from(format!("{}:\\", letter as char));
                    if root.exists() {
                        let label = format!("本地磁盘 ({}:)", letter as char);
                        drives.push(DriveEntry {
                            path: root,
                            label,
                            is_network: false,
                        });
                    }
                }
            }

            #[cfg(target_os = "windows")]
            if com_hr >= 0 {
                unsafe { CoUninitialize() };
            }

            let _ = tx.send(TreeMsg::DrivesLoaded {
                quick_access,
                drives,
            });
            ctx.request_repaint();
        });
    }

    pub fn poll(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                TreeMsg::DrivesLoaded {
                    quick_access,
                    drives,
                } => {
                    self.quick_access = quick_access;
                    self.drives = drives;
                    self.drives_loaded = true;
                }
                TreeMsg::ChildrenLoaded {
                    parent_key,
                    children,
                } => {
                    self.loading.remove(&parent_key);
                    self.children_cache.insert(parent_key, children);
                }
            }
        }
    }

    pub fn is_branch_expanded(&self, branch: &str, path: &Path) -> bool {
        self.expanded.contains(&branch_node_key(branch, path))
    }

    pub fn is_any_branch_expanded(&self, path: &Path) -> bool {
        self.is_branch_expanded(BRANCH_QUICK_ACCESS, path)
            || self.is_branch_expanded(BRANCH_THIS_PC, path)
    }

    pub fn is_loading(&self, path: &Path) -> bool {
        self.loading.contains(&normalize_folder_key(path))
    }

    pub fn children_of(&self, path: &Path) -> Option<&Vec<PathBuf>> {
        self.children_cache.get(&normalize_folder_key(path))
    }

    pub fn toggle_branch_expand(&mut self, branch: &str, path: &Path, ctx: egui::Context) {
        let bkey = branch_node_key(branch, path);
        if self.expanded.contains(&bkey) {
            self.expanded.remove(&bkey);
        } else {
            self.expanded.insert(bkey);
            self.request_children(path, false, ctx);
        }
    }

    pub fn request_children(&mut self, parent: &Path, force: bool, ctx: egui::Context) {
        let key = normalize_folder_key(parent);
        if !force && (self.children_cache.contains_key(&key) || self.loading.contains(&key)) {
            return;
        }
        let parent_buf = canonicalize_display_path(parent);
        self.loading.insert(key.clone());
        let tx = self.tx.clone();
        thread::spawn(move || {
            let mut dirs = Vec::new();
            if let Ok(rd) = fs::read_dir(&parent_buf) {
                for entry in rd.flatten() {
                    let ft = match entry.file_type() {
                        Ok(t) => t,
                        Err(_) => continue,
                    };
                    if !ft.is_dir() {
                        continue;
                    }
                    let name = entry.file_name();
                    let name_str = name.to_string_lossy();
                    let low = name_str.to_ascii_lowercase();
                    if low == "$recycle.bin"
                        || low == "system volume information"
                        || low == "recovery"
                        || low == "config.msi"
                    {
                        continue;
                    }
                    dirs.push(canonicalize_display_path(&entry.path()));
                }
            }
            dirs.sort_by(|a, b| {
                let na = a.file_name().map(|s| s.to_string_lossy()).unwrap_or_default();
                let nb = b.file_name().map(|s| s.to_string_lossy()).unwrap_or_default();
                natural_cmp(&na, &nb)
            });
            let _ = tx.send(TreeMsg::ChildrenLoaded {
                parent_key: key,
                children: dirs,
            });
            ctx.request_repaint();
        });
    }

    /// Expand every ancestor of `target` (preferring `快速访问` if `target` is inside Desktop,
    /// Downloads, Documents, or Pictures; otherwise `此电脑`) and schedule auto-scrolling to it.
    pub fn expand_and_scroll_to(&mut self, target: &Path, ctx: egui::Context) {
        let clean = canonicalize_display_path(target);
        let target_norm = normalize_folder_key(&clean);

        // Check if target belongs to one of the 4 Quick Access folders (deepest match wins)
        let matched_qa = self
            .quick_access
            .iter()
            .filter_map(|qa| {
                let qa_norm = normalize_folder_key(&qa.path);
                let qa_prefix = format!("{}\\", qa_norm);
                if target_norm == qa_norm || target_norm.starts_with(&qa_prefix) {
                    Some((qa_norm.len(), qa.path.clone(), qa_norm))
                } else {
                    None
                }
            })
            .max_by_key(|(len, _, _)| *len);

        if let Some((_, _qa_path, qa_norm)) = matched_qa {
            self.quick_access_expanded = true;
            self.pending_scroll_node_key = Some(branch_node_key(BRANCH_QUICK_ACCESS, &clean));

            let mut ancestors: Vec<PathBuf> = clean.ancestors().map(|p| p.to_path_buf()).collect();
            ancestors.reverse();
            for anc in ancestors {
                if anc.as_os_str().is_empty() {
                    continue;
                }
                let norm = canonicalize_display_path(&anc);
                let k = normalize_folder_key(&norm);
                let qa_prefix = format!("{}\\", qa_norm);
                if k == qa_norm || k.starts_with(&qa_prefix) {
                    self.expanded
                        .insert(branch_node_key(BRANCH_QUICK_ACCESS, &norm));
                    self.request_children(&norm, false, ctx.clone());
                }
            }
        } else {
            self.this_pc_expanded = true;
            self.pending_scroll_node_key = Some(branch_node_key(BRANCH_THIS_PC, &clean));

            let mut ancestors: Vec<PathBuf> = clean.ancestors().map(|p| p.to_path_buf()).collect();
            ancestors.reverse();
            for anc in ancestors {
                if anc.as_os_str().is_empty() {
                    continue;
                }
                let norm = canonicalize_display_path(&anc);
                self.expanded.insert(branch_node_key(BRANCH_THIS_PC, &norm));
                self.request_children(&norm, false, ctx.clone());
            }
        }
    }

    pub fn invalidate_path(&mut self, path: &Path, ctx: egui::Context) {
        let key = normalize_folder_key(path);
        self.children_cache.remove(&key);
        self.request_children(path, true, ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "windows")]
    fn test_query_c_drive_shell_label() {
        let hr = unsafe { CoInitializeEx(core::ptr::null(), 0x2) };
        let (label, is_net) = query_windows_drive_info('C');
        if hr >= 0 {
            unsafe { CoUninitialize() };
        }
        assert!(label.contains("(C:)"), "unexpected C: label: {label}");
        assert!(!is_net);
    }
}
