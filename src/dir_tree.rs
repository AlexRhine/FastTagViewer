use crate::model::natural_cmp;
use crate::storage::{canonicalize_display_path, normalize_folder_key};
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;

#[derive(Debug, Clone)]
pub struct DriveEntry {
    pub path: PathBuf,
    pub label: String,
}

#[derive(Debug)]
enum TreeMsg {
    DrivesLoaded(Vec<DriveEntry>),
    ChildrenLoaded { parent_key: String, children: Vec<PathBuf> },
}

/// Lazy asynchronous Windows directory tree with case-insensitive normalized keys.
/// Ensures pasting ANY path (e.g. `x:\...` or `X:\...\`) into the address bar reliably
/// expands all parent nodes and auto-scrolls the tree straight to the target folder.
pub struct LazyDirTree {
    pub drives: Vec<DriveEntry>,
    pub children_cache: HashMap<String, Vec<PathBuf>>,
    pub loading: HashSet<String>,
    pub expanded: HashSet<String>,
    pub drives_loaded: bool,
    pub pending_scroll_key: Option<String>,
    tx: Sender<TreeMsg>,
    rx: Receiver<TreeMsg>,
}

impl LazyDirTree {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = unbounded();
        let mut tree = Self {
            drives: Vec::new(),
            children_cache: HashMap::new(),
            loading: HashSet::new(),
            expanded: HashSet::new(),
            drives_loaded: false,
            pending_scroll_key: None,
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
            let mut drives = Vec::new();
            for letter in b'A'..=b'Z' {
                let root = PathBuf::from(format!("{}:\\", letter as char));
                if root.exists() {
                    let label = format!("本地/网络盘 ({}:)", letter as char);
                    drives.push(DriveEntry { path: root, label });
                }
            }
            let _ = tx.send(TreeMsg::DrivesLoaded(drives));
            ctx.request_repaint();
        });
    }

    pub fn poll(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                TreeMsg::DrivesLoaded(d) => {
                    self.drives = d;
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

    pub fn is_expanded(&self, path: &Path) -> bool {
        self.expanded.contains(&normalize_folder_key(path))
    }

    pub fn is_loading(&self, path: &Path) -> bool {
        self.loading.contains(&normalize_folder_key(path))
    }

    pub fn children_of(&self, path: &Path) -> Option<&Vec<PathBuf>> {
        self.children_cache.get(&normalize_folder_key(path))
    }

    pub fn toggle_expand(&mut self, path: &Path, ctx: egui::Context) {
        let key = normalize_folder_key(path);
        if self.expanded.contains(&key) {
            self.expanded.remove(&key);
        } else {
            self.expanded.insert(key);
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

    /// Expand every ancestor of `target` and schedule auto-scrolling straight to it.
    pub fn expand_and_scroll_to(&mut self, target: &Path, ctx: egui::Context) {
        let clean = canonicalize_display_path(target);
        let target_key = normalize_folder_key(&clean);
        self.pending_scroll_key = Some(target_key);

        let mut ancestors: Vec<PathBuf> = clean.ancestors().map(|p| p.to_path_buf()).collect();
        ancestors.reverse();
        for anc in ancestors {
            if anc.as_os_str().is_empty() {
                continue;
            }
            let norm = canonicalize_display_path(&anc);
            let k = normalize_folder_key(&norm);
            self.expanded.insert(k);
            self.request_children(&norm, false, ctx.clone());
        }
    }

    pub fn invalidate_path(&mut self, path: &Path, ctx: egui::Context) {
        let key = normalize_folder_key(path);
        self.children_cache.remove(&key);
        self.request_children(path, true, ctx);
    }
}
