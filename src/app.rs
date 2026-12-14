use crate::clipboard::{get_clipboard_files, is_windows_dark_theme, set_clipboard_files};
use crate::decoder::{DecodeEngine, DecodeKind, Priority};
use crate::dir_tree::LazyDirTree;
use crate::file_ops::{spawn_file_op, ActiveFileOp, FileOpKind, FileOpTarget, FileOpUpdate};
use crate::model::{
    apply_tag_exclusive, apply_tag_smart, apply_undo, clear_tags, is_supported_image_ext,
    mask_to_vec, sort_view, tag_bit, FilterMode, FilterState, ImageEntry, SelectionState, SortBy,
    TagMask, TagUndoStep, ALL_TAGS_MASK, TAG_COLORS,
};
use crate::storage::{
    canonicalize_display_path, default_clear_tag_key, default_tag_keys, export_tags_to_file,
    import_tags_from_file, load_config, load_folder_tags, normalize_folder_key,
    prune_thumb_cache_async, save_config, save_folder_tags, thumb_cache_dir, AppConfig, ThemeMode,
};
use crate::{
    APP_AUTHOR, APP_EMAIL, APP_GITHUB_URL, APP_NAME, APP_RELEASE_DATE, APP_VERSION, LOGO_PNG_BYTES,
};
use crossbeam_channel::{unbounded, Receiver};
use egui::{
    Align, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Key, Layout,
    PopupCloseBehavior, Pos2, Rect, RichText, Rounding, Sense, Stroke, TextureHandle,
    TextureOptions, Vec2,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

const MAX_THUMB_GPU_TEXTURES: usize = 450;
const MAX_FULL_GPU_TEXTURES: usize = 14;
const MAX_UNDO_STEPS: usize = 200;
const TAG_SAVE_DEBOUNCE_MS: u64 = 350;

/// Eye-friendly color palette (avoids harsh pure #000000 black or pure #FFFFFF white).
#[derive(Debug, Clone, Copy)]
struct ThemePalette {
    is_dark: bool,
    bg_canvas: Color32,
    bg_panel: Color32,
    bg_bar: Color32,
    bg_input: Color32,
    border: Color32,
    card_bg: Color32,
    card_hover: Color32,
    card_selected: Color32,
    card_img_bg: Color32,
    card_active_ring: Color32,
    card_selected_ring: Color32,
    text_primary: Color32,
    text_muted: Color32,
    text_on_selected_card: Color32,
    tree_selected_bg: Color32,
    tree_hover_bg: Color32,
    tree_selected_text: Color32,
    tree_indicator: Color32,
    folder_icon: Color32,
    folder_icon_selected: Color32,
    accent: Color32,
    toast_text: Color32,
    danger_text: Color32,
}

impl ThemePalette {
    fn dark() -> Self {
        Self {
            is_dark: true,
            bg_canvas: Color32::from_rgb(26, 28, 33),
            bg_panel: Color32::from_rgb(34, 37, 43),
            bg_bar: Color32::from_rgb(40, 44, 52),
            bg_input: Color32::from_rgb(28, 31, 37),
            border: Color32::from_rgb(58, 64, 75),
            card_bg: Color32::from_rgb(43, 47, 55),
            card_hover: Color32::from_rgb(55, 61, 72),
            card_selected: Color32::from_rgb(58, 89, 125),
            card_img_bg: Color32::from_rgb(23, 25, 29),
            card_active_ring: Color32::from_rgb(92, 194, 255),
            card_selected_ring: Color32::from_rgb(130, 178, 230),
            text_primary: Color32::from_rgb(230, 234, 242),
            text_muted: Color32::from_rgb(164, 174, 190),
            text_on_selected_card: Color32::from_rgb(245, 248, 252),
            tree_selected_bg: Color32::from_rgb(58, 64, 76),
            tree_hover_bg: Color32::from_rgb(45, 50, 60),
            tree_selected_text: Color32::from_rgb(244, 247, 252),
            tree_indicator: Color32::from_rgb(220, 226, 238),
            folder_icon: Color32::from_rgb(168, 178, 196),
            folder_icon_selected: Color32::from_rgb(238, 242, 248),
            accent: Color32::from_rgb(72, 144, 224),
            toast_text: Color32::from_rgb(110, 219, 155),
            danger_text: Color32::from_rgb(255, 130, 130),
        }
    }

    fn light() -> Self {
        Self {
            is_dark: false,
            bg_canvas: Color32::from_rgb(227, 230, 235),
            bg_panel: Color32::from_rgb(236, 238, 242),
            bg_bar: Color32::from_rgb(242, 244, 247),
            bg_input: Color32::from_rgb(248, 249, 251),
            border: Color32::from_rgb(205, 212, 222),
            card_bg: Color32::from_rgb(228, 231, 238),
            card_hover: Color32::from_rgb(215, 221, 232),
            card_selected: Color32::from_rgb(184, 212, 244),
            card_img_bg: Color32::from_rgb(214, 218, 226),
            card_active_ring: Color32::from_rgb(30, 120, 216),
            card_selected_ring: Color32::from_rgb(92, 152, 218),
            text_primary: Color32::from_rgb(28, 33, 42),
            text_muted: Color32::from_rgb(92, 102, 118),
            text_on_selected_card: Color32::from_rgb(20, 28, 42),
            tree_selected_bg: Color32::from_rgb(212, 217, 226),
            tree_hover_bg: Color32::from_rgb(224, 228, 235),
            tree_selected_text: Color32::from_rgb(18, 22, 30),
            tree_indicator: Color32::from_rgb(44, 50, 62),
            folder_icon: Color32::from_rgb(104, 114, 130),
            folder_icon_selected: Color32::from_rgb(28, 34, 44),
            accent: Color32::from_rgb(48, 122, 208),
            toast_text: Color32::from_rgb(26, 130, 74),
            danger_text: Color32::from_rgb(201, 50, 50),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpScope {
    Selected,
    AllFiltered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Tags,
    Appearance,
    Shortcuts,
    About,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShortcutSlot {
    Tag(usize),
    Clear,
}

#[derive(Debug, Clone)]
enum ConfirmDialog {
    Trash {
        targets: Vec<FileOpTarget>,
    },
    PermanentDelete {
        targets: Vec<FileOpTarget>,
    },
    ExportByTags {
        targets: Vec<FileOpTarget>,
    },
    Rename {
        entry_id: u64,
        old_name: String,
        stem_input: String,
        ext_suffix: String,
        focus_once: bool,
    },
}

struct ScanResult {
    gen: u64,
    folder: PathBuf,
    items: Vec<ImageEntry>,
    select_file: Option<String>,
    error: Option<String>,
}

pub struct FastTagApp {
    config: AppConfig,
    current_folder: Option<PathBuf>,
    path_input: String,
    focus_path_bar: bool,
    focus_search_bar: bool,

    // Effective theme & periodic Windows theme check
    applied_dark: bool,
    last_sys_theme_check: Instant,

    items: Vec<ImageEntry>,
    /// In-memory O(1) lookup table (entry id -> index in `items`), zero disk footprint.
    id_to_index: HashMap<u64, usize>,
    view_indices: Vec<usize>,
    filter: FilterState,
    selection: SelectionState,
    undo_stack: Vec<TagUndoStep>,

    // Embedded app logo texture
    logo_texture: Option<TextureHandle>,

    // Cut marker (dimmed visual indicator on album cards after Ctrl+X)
    cut_paths: HashSet<String>,

    // Cached tag counts across all items in current folder
    tag_counts: [usize; 9],
    untagged_count: usize,

    // Async folder scanning
    folder_gen: u64,
    scanning: bool,
    scan_rx: Option<Receiver<ScanResult>>,

    // Left directory tree
    dir_tree: LazyDirTree,

    // Decode engine & GPU LRU caches
    decoder: DecodeEngine,
    thumb_textures: HashMap<u64, (TextureHandle, u64)>,
    full_textures: HashMap<u64, (TextureHandle, [usize; 2], u64)>,
    failed_full_ids: HashSet<u64>,
    lru_tick: u64,

    // Preview zoom & pan
    zoom: f32,
    pan: Vec2,
    last_preview_id: Option<u64>,
    last_nav_time: Instant,
    scroll_to_active: bool,
    filmstrip_scroll_x: f32,

    // Album layout mode
    force_grid_mode: bool,
    last_grid_cols: usize,

    // Mode B debounced tag persistence
    tags_dirty: bool,
    tags_dirty_since: Option<Instant>,

    // Batch file operations & modals
    op_scope: OpScope,
    active_op: Option<ActiveFileOp>,
    confirm_dialog: Option<ConfirmDialog>,
    show_settings: bool,
    settings_tab: SettingsTab,
    capturing_shortcut: Option<ShortcutSlot>,
    shortcut_warning: Option<(String, Instant)>,
    status_toast: Option<(String, Instant)>,
}

impl FastTagApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_arg: Option<PathBuf>) -> Self {
        install_chinese_fonts(&cc.egui_ctx);

        let config = load_config();
        let initial_dark = resolve_is_dark(config.theme_mode);
        apply_theme_visuals(&cc.egui_ctx, initial_dark);

        let logo_texture = load_logo_texture(&cc.egui_ctx);

        prune_thumb_cache_async(500 * 1024 * 1024);

        let dir_tree = LazyDirTree::new(cc.egui_ctx.clone());
        let decoder = DecodeEngine::new(cc.egui_ctx.clone());

        let mut filter = FilterState::default();
        filter.sort_by = config.sort_by;

        let mut app = Self {
            config,
            current_folder: None,
            path_input: String::new(),
            focus_path_bar: false,
            focus_search_bar: false,
            applied_dark: initial_dark,
            last_sys_theme_check: Instant::now(),
            items: Vec::new(),
            id_to_index: HashMap::new(),
            view_indices: Vec::new(),
            filter,
            selection: SelectionState::default(),
            undo_stack: Vec::new(),
            logo_texture,
            cut_paths: HashSet::new(),
            tag_counts: [0; 9],
            untagged_count: 0,
            folder_gen: 0,
            scanning: false,
            scan_rx: None,
            dir_tree,
            decoder,
            thumb_textures: HashMap::new(),
            full_textures: HashMap::new(),
            failed_full_ids: HashSet::new(),
            lru_tick: 0,
            zoom: 1.0,
            pan: Vec2::ZERO,
            last_preview_id: None,
            last_nav_time: Instant::now() - Duration::from_secs(10),
            scroll_to_active: false,
            filmstrip_scroll_x: 0.0,
            force_grid_mode: false,
            last_grid_cols: 1,
            tags_dirty: false,
            tags_dirty_since: None,
            op_scope: OpScope::Selected,
            active_op: None,
            confirm_dialog: None,
            show_settings: false,
            settings_tab: SettingsTab::Tags,
            capturing_shortcut: None,
            shortcut_warning: None,
            status_toast: None,
        };

        if let Some(arg) = initial_arg {
            app.open_path_any(arg, &cc.egui_ctx);
        } else if let Some(last) = app.config.last_folder.clone() {
            let p = PathBuf::from(&last);
            if p.is_dir() {
                app.open_folder(p, None, &cc.egui_ctx);
            }
        }

        app
    }

    fn palette(&self) -> ThemePalette {
        if self.applied_dark {
            ThemePalette::dark()
        } else {
            ThemePalette::light()
        }
    }

    fn sync_theme(&mut self, ctx: &egui::Context) {
        let want_dark = if self.config.theme_mode == ThemeMode::FollowSystem {
            if self.last_sys_theme_check.elapsed() >= Duration::from_secs(2) {
                self.last_sys_theme_check = Instant::now();
                resolve_is_dark(self.config.theme_mode)
            } else {
                self.applied_dark
            }
        } else {
            resolve_is_dark(self.config.theme_mode)
        };
        let expected_theme = if want_dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        };
        if want_dark != self.applied_dark || ctx.theme() != expected_theme {
            self.applied_dark = want_dark;
            apply_theme_visuals(ctx, want_dark);
        }
    }

    fn rebuild_id_index(&mut self) {
        self.id_to_index.clear();
        self.id_to_index.reserve(self.items.len());
        for (idx, item) in self.items.iter().enumerate() {
            self.id_to_index.insert(item.id, idx);
        }
    }

    fn paint_logo(
        &self,
        ui: &mut egui::Ui,
        size: f32,
        pal: ThemePalette,
        clickable: bool,
    ) -> egui::Response {
        let sense = if clickable {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), sense);
        let painter = ui.painter();
        if let Some(tex) = &self.logo_texture {
            painter.image(
                tex.id(),
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
            if pal.is_dark {
                // Subtle delicate edge highlight so the pure-black squircle pops on dark charcoal UI
                painter.rect_stroke(
                    rect.shrink(0.5),
                    Rounding::same(size * 0.23),
                    Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 38)),
                );
            }
        } else {
            painter.rect_filled(rect, Rounding::same(size * 0.22), Color32::from_rgb(16, 18, 22));
        }
        resp
    }

    fn tag_key_label(&self, tag_num: u8) -> &str {
        let idx = (tag_num.saturating_sub(1) as usize).min(8);
        let k = self.config.tag_keys[idx].as_str();
        if k.is_empty() {
            ""
        } else {
            k
        }
    }

    fn tag_badge_short(&self, tag_num: u8) -> String {
        let k = self.tag_key_label(tag_num);
        if k.is_empty() {
            tag_num.to_string()
        } else {
            k.to_string()
        }
    }

    fn tag_display_title(&self, tag_num: u8) -> String {
        let idx = (tag_num.saturating_sub(1) as usize).min(8);
        let name = &self.config.tag_names[idx];
        let key_str = self.tag_key_label(tag_num);
        let is_default_key = key_str.eq_ignore_ascii_case(&tag_num.to_string());
        let is_default_name = name == &tag_num.to_string();
        match (is_default_key, is_default_name) {
            (true, true) => format!("标签 {}", tag_num),
            (true, false) => format!("{}: {}", tag_num, name),
            (false, true) => format!("标签 {} [键 {}]", tag_num, key_str),
            (false, false) => format!("{} [键 {}]: {}", tag_num, key_str, name),
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), Instant::now()));
    }

    fn open_path_any(&mut self, path: PathBuf, ctx: &egui::Context) {
        let clean = canonicalize_display_path(&path);
        if clean.is_dir() {
            self.open_folder(clean, None, ctx);
        } else if clean.is_file() {
            let fname = clean
                .file_name()
                .map(|s| s.to_string_lossy().to_string());
            if let Some(parent) = clean.parent() {
                self.open_folder(parent.to_path_buf(), fname, ctx);
            }
        }
    }

    fn flush_tags_now(&mut self) {
        if !self.tags_dirty {
            return;
        }
        if let Some(folder) = &self.current_folder {
            let map: HashMap<String, TagMask> = self
                .items
                .iter()
                .filter(|e| e.tags != 0)
                .map(|e| (e.file_name.clone(), e.tags))
                .collect();
            if let Err(e) = save_folder_tags(folder, &map) {
                self.set_toast(format!("保存标签失败: {e}"));
            }
        }
        self.tags_dirty = false;
        self.tags_dirty_since = None;
    }

    fn mark_tags_dirty(&mut self) {
        self.tags_dirty = true;
        self.tags_dirty_since = Some(Instant::now());
        self.recompute_tag_counts();
    }

    fn recompute_tag_counts(&mut self) {
        self.tag_counts = [0; 9];
        self.untagged_count = 0;
        for e in &self.items {
            if (e.tags & ALL_TAGS_MASK) == 0 {
                self.untagged_count += 1;
            } else {
                for t in 0..9 {
                    if (e.tags & (1u16 << t)) != 0 {
                        self.tag_counts[t] += 1;
                    }
                }
            }
        }
    }

    fn open_folder(&mut self, folder: PathBuf, select_file: Option<String>, ctx: &egui::Context) {
        let folder = canonicalize_display_path(&folder);
        self.flush_tags_now();

        self.folder_gen = self.folder_gen.wrapping_add(1);
        let gen = self.folder_gen;

        self.current_folder = Some(folder.clone());
        self.path_input = folder.to_string_lossy().to_string();
        self.config.last_folder = Some(self.path_input.clone());
        save_config(&self.config);

        self.items.clear();
        self.id_to_index.clear();
        self.view_indices.clear();
        self.selection.clear();
        self.undo_stack.clear();
        self.thumb_textures.clear();
        self.full_textures.clear();
        self.failed_full_ids.clear();
        self.tag_counts = [0; 9];
        self.untagged_count = 0;
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
        self.last_preview_id = None;
        self.filmstrip_scroll_x = 0.0;
        self.scanning = true;

        self.decoder.update_viewport(
            gen,
            None,
            HashSet::new(),
            HashSet::new(),
            HashSet::new(),
            self.config.use_disk_thumb_cache,
        );
        // Reliably expand ancestors (case-insensitive) & schedule auto-scroll in left tree!
        self.dir_tree.expand_and_scroll_to(&folder, ctx.clone());

        let (tx, rx) = unbounded();
        self.scan_rx = Some(rx);
        let ctx_bg = ctx.clone();

        thread::spawn(move || {
            let saved_tags = load_folder_tags(&folder);
            let mut entries = Vec::new();
            let mut next_id: u64 = 1;

            let err = match fs::read_dir(&folder) {
                Ok(rd) => {
                    for dir_entry in rd.flatten() {
                        let ft = match dir_entry.file_type() {
                            Ok(t) => t,
                            Err(_) => continue,
                        };
                        if !ft.is_file() {
                            continue;
                        }
                        let path = dir_entry.path();
                        let ext = path
                            .extension()
                            .and_then(|s| s.to_str())
                            .unwrap_or("");
                        if !is_supported_image_ext(ext) {
                            continue;
                        }
                        let file_name = dir_entry.file_name().to_string_lossy().to_string();
                        let file_name_lower = file_name.to_lowercase();
                        let (file_size, modified_secs) = match dir_entry.metadata() {
                            Ok(m) => {
                                let mtime = m
                                    .modified()
                                    .ok()
                                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                    .map(|d| d.as_secs())
                                    .unwrap_or(0);
                                (m.len(), mtime)
                            }
                            Err(_) => (0, 0),
                        };
                        let tags = saved_tags.get(&file_name).copied().unwrap_or(0);
                        entries.push(ImageEntry {
                            id: next_id,
                            path,
                            file_name,
                            file_name_lower,
                            file_size,
                            modified_secs,
                            tags,
                            dims: None,
                        });
                        next_id += 1;
                    }
                    None
                }
                Err(e) => Some(format!("无法读取目录: {e}")),
            };

            let _ = tx.send(ScanResult {
                gen,
                folder,
                items: entries,
                select_file,
                error: err,
            });
            ctx_bg.request_repaint();
        });
    }

    fn rebuild_view(&mut self, keep_active: bool) {
        let preferred_id = if keep_active {
            self.selection
                .active_entry_index(&self.view_indices)
                .map(|idx| self.items[idx].id)
        } else {
            None
        };

        self.view_indices.clear();
        for (idx, item) in self.items.iter().enumerate() {
            if self.filter.matches(item) {
                self.view_indices.push(idx);
            }
        }
        sort_view(&self.items, &mut self.view_indices, self.filter.sort_by);
        self.selection
            .reconcile(&self.items, &self.view_indices, preferred_id);
        self.scroll_to_active = true;
    }

    fn copy_selected_to_clipboard(&mut self, is_cut: bool) {
        // Flush tags first so if user pastes into another folder right away, Mode B store has latest tags!
        self.flush_tags_now();

        let indices = self
            .selection
            .selected_item_indices(&self.items, &self.view_indices);
        if indices.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = indices.iter().map(|&i| self.items[i].path.clone()).collect();
        match set_clipboard_files(&paths, is_cut) {
            Ok(()) => {
                self.cut_paths.clear();
                if is_cut {
                    for p in &paths {
                        self.cut_paths.insert(normalize_folder_key(p));
                    }
                    self.set_toast(format!(
                        "已剪切 {} 张图片（Ctrl+V 粘贴到目标目录，标签自动跟随）",
                        paths.len()
                    ));
                } else {
                    self.set_toast(format!(
                        "已复制 {} 张图片（支持 Ctrl+V 粘贴到本软件其他目录或资源管理器）",
                        paths.len()
                    ));
                }
            }
            Err(e) => self.set_toast(e),
        }
    }

    fn paste_from_clipboard(&mut self, ctx: &egui::Context) {
        if self.active_op.is_some() {
            return;
        }
        let Some(dest_dir) = self.current_folder.clone() else {
            self.set_toast("请先打开一个目标文件夹后再粘贴");
            return;
        };
        self.flush_tags_now();

        let Some(cb) = get_clipboard_files() else {
            self.set_toast("系统剪贴板中没有可粘贴的文件");
            return;
        };

        let targets: Vec<FileOpTarget> = cb
            .paths
            .into_iter()
            .filter_map(|p| {
                let fname = p.file_name()?.to_string_lossy().to_string();
                Some(FileOpTarget {
                    id: 0,
                    path: p,
                    file_name: fname,
                    tags: 0, // resolved automatically from source folder's Mode B tag store!
                })
            })
            .collect();

        if targets.is_empty() {
            self.set_toast("剪贴板中没有有效文件");
            return;
        }

        if cb.is_cut {
            self.cut_paths.clear();
        }
        self.active_op = Some(spawn_file_op(
            FileOpKind::PasteInto {
                dest_dir,
                is_cut: cb.is_cut,
            },
            targets,
            ctx.clone(),
        ));
    }

    fn open_rename_dialog(&mut self) {
        if let Some(idx) = self.selection.active_entry_index(&self.view_indices) {
            let e = &self.items[idx];
            let (stem_input, ext_suffix) = split_filename_ext(&e.file_name);
            self.confirm_dialog = Some(ConfirmDialog::Rename {
                entry_id: e.id,
                old_name: e.file_name.clone(),
                stem_input,
                ext_suffix,
                focus_once: true,
            });
        }
    }

    fn execute_rename(&mut self, entry_id: u64, stem_input: String, ext_suffix: String) {
        let stem = stem_input.trim();
        if stem.is_empty()
            || stem
                .chars()
                .any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        {
            self.set_toast("文件名不合法（不能为空或包含非法路径字符）");
            return;
        }
        let full_new_name = format!("{}{}", stem, ext_suffix);
        let Some(&idx) = self.id_to_index.get(&entry_id) else {
            return;
        };
        let old_path = self.items[idx].path.clone();
        let old_name = self.items[idx].file_name.clone();
        if old_name == full_new_name {
            return;
        }
        let Some(parent) = old_path.parent() else {
            return;
        };
        let new_path = parent.join(&full_new_name);
        if new_path.exists() && !old_name.eq_ignore_ascii_case(&full_new_name) {
            self.set_toast(format!("目标文件已存在: {}", full_new_name));
            return;
        }
        match fs::rename(&old_path, &new_path) {
            Ok(()) => {
                self.items[idx].path = new_path;
                self.items[idx].file_name = full_new_name.clone();
                self.items[idx].file_name_lower = full_new_name.to_lowercase();
                // Tags stay attached to `self.items[idx].tags` and auto-save under new filename!
                self.mark_tags_dirty();
                self.flush_tags_now();
                self.rebuild_view(true);
                self.set_toast(format!("已重命名为 {}（标签已保留）", full_new_name));
            }
            Err(e) => self.set_toast(format!("重命名失败: {e}")),
        }
    }

    fn poll_background(&mut self, ctx: &egui::Context) {
        self.dir_tree.poll();

        // 1. Folder scan result
        if let Some(rx) = &self.scan_rx {
            if let Ok(res) = rx.try_recv() {
                self.scan_rx = None;
                if res.gen == self.folder_gen {
                    self.scanning = false;
                    if let Some(err) = res.error {
                        self.set_toast(err);
                    } else {
                        self.items = res.items;
                        self.rebuild_id_index();
                        self.recompute_tag_counts();
                        self.rebuild_view(false);
                        if let Some(fname) = res.select_file {
                            if let Some(pos) = self
                                .view_indices
                                .iter()
                                .position(|&i| self.items[i].file_name.eq_ignore_ascii_case(&fname))
                            {
                                self.selection
                                    .select_single(pos, &self.items, &self.view_indices);
                                self.scroll_to_active = true;
                            }
                        }
                        self.set_toast(format!(
                            "已加载 {}（{} 张图片）",
                            res.folder
                                .file_name()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_else(|| res.folder.to_string_lossy().to_string()),
                            self.items.len()
                        ));
                    }
                }
            }
        }

        // 2. Decoded textures from worker pool (up to 16 per frame to maintain 60fps)
        let mut decoded_this_frame = 0usize;
        while decoded_this_frame < 16 {
            let Some(msg) = self.decoder.try_recv() else {
                break;
            };
            if msg.gen != self.folder_gen {
                continue;
            }
            decoded_this_frame += 1;
            self.lru_tick = self.lru_tick.wrapping_add(1);
            let tick = self.lru_tick;

            match msg.image {
                Ok((color_img, (orig_w, orig_h))) => {
                    if orig_w > 0 && orig_h > 0 {
                        if let Some(&idx) = self.id_to_index.get(&msg.id) {
                            if let Some(entry) = self.items.get_mut(idx) {
                                entry.dims = Some((orig_w, orig_h));
                            }
                        }
                    }
                    let size = color_img.size;
                    let name = match msg.kind {
                        DecodeKind::Thumb => format!("thumb_{}_{}", msg.gen, msg.id),
                        DecodeKind::Full => format!("full_{}_{}", msg.gen, msg.id),
                    };
                    let tex = ctx.load_texture(name, color_img, TextureOptions::LINEAR);
                    match msg.kind {
                        DecodeKind::Thumb => {
                            self.thumb_textures.insert(msg.id, (tex, tick));
                        }
                        DecodeKind::Full => {
                            self.failed_full_ids.remove(&msg.id);
                            self.full_textures.insert(msg.id, (tex, size, tick));
                        }
                    }
                }
                Err(_) => {
                    if msg.kind == DecodeKind::Full {
                        self.failed_full_ids.insert(msg.id);
                    }
                }
            }
        }
        if decoded_this_frame == 16 {
            ctx.request_repaint();
        }
        self.evict_gpu_caches();

        // 3. Active batch file operation updates
        let mut finished_op: Option<(String, usize, usize, Vec<u64>, bool, Vec<String>, bool)> =
            None;
        if let Some(op) = &mut self.active_op {
            while let Ok(upd) = op.rx.try_recv() {
                match upd {
                    FileOpUpdate::Progress {
                        done,
                        total,
                        current,
                    } => {
                        op.done = done;
                        op.total = total;
                        op.current = current;
                    }
                    FileOpUpdate::Finished {
                        title,
                        succeeded,
                        failed,
                        removed_ids,
                        pasted_into_current,
                        errors,
                        cancelled,
                    } => {
                        finished_op = Some((
                            title,
                            succeeded,
                            failed,
                            removed_ids,
                            pasted_into_current,
                            errors,
                            cancelled,
                        ));
                    }
                }
            }
        }
        if let Some((title, succeeded, failed, removed_ids, pasted_into_current, errors, cancelled)) =
            finished_op
        {
            self.active_op = None;
            if !removed_ids.is_empty() {
                let removed_set: HashSet<u64> = removed_ids.into_iter().collect();
                for &rid in &removed_set {
                    self.thumb_textures.remove(&rid);
                    self.full_textures.remove(&rid);
                }
                self.items.retain(|e| !removed_set.contains(&e.id));
                self.rebuild_id_index();
                self.mark_tags_dirty();
                self.flush_tags_now();
                self.rebuild_view(true);
            }
            if pasted_into_current && succeeded > 0 {
                if let Some(cur) = self.current_folder.clone() {
                    self.open_folder(cur, None, ctx);
                }
            }
            let cancel_note = if cancelled { "（已取消）" } else { "" };
            let err_note = if failed > 0 {
                format!(
                    "，失败 {} 个{}",
                    failed,
                    errors
                        .first()
                        .map(|s| format!("（如：{}）", s))
                        .unwrap_or_default()
                )
            } else {
                String::new()
            };
            self.set_toast(format!(
                "{}{}：成功 {} 个{}",
                title, cancel_note, succeeded, err_note
            ));
        }

        // 4. Debounced tag save (Mode B)
        if self.tags_dirty {
            if let Some(since) = self.tags_dirty_since {
                if since.elapsed() >= Duration::from_millis(TAG_SAVE_DEBOUNCE_MS) {
                    self.flush_tags_now();
                } else {
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
            }
        }
    }

    fn evict_gpu_caches(&mut self) {
        let active_id = self
            .selection
            .active_entry_index(&self.view_indices)
            .map(|i| self.items[i].id);

        if self.thumb_textures.len() > MAX_THUMB_GPU_TEXTURES {
            let mut entries: Vec<(u64, u64)> = self
                .thumb_textures
                .iter()
                .map(|(&id, (_, tick))| (id, *tick))
                .collect();
            entries.sort_by_key(|x| x.1);
            let to_drop = self.thumb_textures.len() - (MAX_THUMB_GPU_TEXTURES * 4 / 5);
            for (id, _) in entries.into_iter().take(to_drop) {
                if Some(id) != active_id {
                    self.thumb_textures.remove(&id);
                }
            }
        }

        if self.full_textures.len() > MAX_FULL_GPU_TEXTURES {
            let mut entries: Vec<(u64, u64)> = self
                .full_textures
                .iter()
                .map(|(&id, (_, _, tick))| (id, *tick))
                .collect();
            entries.sort_by_key(|x| x.1);
            let to_drop = self.full_textures.len() - (MAX_FULL_GPU_TEXTURES - 2);
            for (id, _) in entries.into_iter().take(to_drop) {
                if Some(id) != active_id {
                    self.full_textures.remove(&id);
                }
            }
        }
    }

    fn apply_tag_action(&mut self, tag_num: u8) {
        let targets = self
            .selection
            .selected_item_indices(&self.items, &self.view_indices);
        if targets.is_empty() {
            return;
        }
        let multi_count = targets.len();
        let bit = tag_bit(tag_num);
        let is_removing = if self.config.unique_tag_mode {
            targets.iter().all(|&i| self.items[i].tags == bit)
        } else {
            targets.iter().all(|&i| (self.items[i].tags & bit) != 0)
        };

        let undo_step = if self.config.unique_tag_mode {
            apply_tag_exclusive(&mut self.items, &targets, tag_num)
        } else {
            apply_tag_smart(&mut self.items, &targets, tag_num)
        };

        if let Some(undo_step) = undo_step {
            self.undo_stack.push(undo_step);
            if self.undo_stack.len() > MAX_UNDO_STEPS {
                self.undo_stack.remove(0);
            }
            self.mark_tags_dirty();

            let label = &self.config.tag_names[(tag_num - 1) as usize];
            let verb = if is_removing {
                "移除"
            } else if self.config.unique_tag_mode {
                "设为唯一"
            } else {
                "打上"
            };
            self.set_toast(format!(
                "已为 {} 张图片{}标签 [{}]",
                multi_count, verb, label
            ));

            if !matches!(self.filter.mode, FilterMode::All) {
                self.rebuild_view(true);
            } else if self.config.auto_next_on_tag && multi_count == 1 && !is_removing {
                self.selection
                    .move_by(1, false, &self.items, &self.view_indices);
                self.scroll_to_active = true;
                self.last_nav_time = Instant::now();
            }
        }
    }

    fn clear_tags_action(&mut self) {
        let targets = self
            .selection
            .selected_item_indices(&self.items, &self.view_indices);
        if targets.is_empty() {
            return;
        }
        if let Some(undo_step) = clear_tags(&mut self.items, &targets) {
            let n = undo_step.changes.len();
            self.undo_stack.push(undo_step);
            if self.undo_stack.len() > MAX_UNDO_STEPS {
                self.undo_stack.remove(0);
            }
            self.mark_tags_dirty();
            self.set_toast(format!("已清空 {} 张图片的标签", n));
            if !matches!(self.filter.mode, FilterMode::All) {
                self.rebuild_view(true);
            }
        }
    }

    fn undo_tag_action(&mut self) {
        if let Some(step) = self.undo_stack.pop() {
            let n = apply_undo(&mut self.items, step);
            self.mark_tags_dirty();
            if !matches!(self.filter.mode, FilterMode::All) {
                self.rebuild_view(true);
            }
            self.set_toast(format!("已撤销 {} 张图片的标签改动", n));
        }
    }

    fn collect_op_targets(&self, scope: OpScope) -> Vec<FileOpTarget> {
        let indices: Vec<usize> = match scope {
            OpScope::Selected => self
                .selection
                .selected_item_indices(&self.items, &self.view_indices),
            OpScope::AllFiltered => self.view_indices.clone(),
        };
        indices
            .into_iter()
            .map(|i| {
                let e = &self.items[i];
                FileOpTarget {
                    id: e.id,
                    path: e.path.clone(),
                    file_name: e.file_name.clone(),
                    tags: e.tags,
                }
            })
            .collect()
    }

    fn trigger_move_dialog(&mut self, targets: Vec<FileOpTarget>, ctx: &egui::Context) {
        if targets.is_empty() || self.active_op.is_some() {
            return;
        }
        self.flush_tags_now();
        let mut dlg = rfd::FileDialog::new().set_title("选择移动目标文件夹");
        if let Some(cur) = &self.current_folder {
            dlg = dlg.set_directory(cur);
        }
        if let Some(dest) = dlg.pick_folder() {
            self.active_op = Some(spawn_file_op(
                FileOpKind::MoveTo { dest_dir: dest },
                targets,
                ctx.clone(),
            ));
        }
    }

    fn trigger_copy_dialog(&mut self, targets: Vec<FileOpTarget>, ctx: &egui::Context) {
        if targets.is_empty() || self.active_op.is_some() {
            return;
        }
        self.flush_tags_now();
        let mut dlg = rfd::FileDialog::new().set_title("选择复制目标文件夹");
        if let Some(cur) = &self.current_folder {
            dlg = dlg.set_directory(cur);
        }
        if let Some(dest) = dlg.pick_folder() {
            self.active_op = Some(spawn_file_op(
                FileOpKind::CopyTo { dest_dir: dest },
                targets,
                ctx.clone(),
            ));
        }
    }

    fn handle_keyboard(&mut self, ctx: &egui::Context) {
        if self.active_op.is_some() || self.confirm_dialog.is_some() || self.show_settings {
            return;
        }
        if ctx.wants_keyboard_input() {
            return;
        }

        let events = ctx.input(|i| i.events.clone());

        for ev in &events {
            // Note: egui converts Ctrl+C / Ctrl+X / Ctrl+V into dedicated Event::Copy / Cut / Paste
            // in addition to (or instead of) Event::Key on some platforms! Handle both cleanly!
            match ev {
                egui::Event::Copy => {
                    self.copy_selected_to_clipboard(false);
                    continue;
                }
                egui::Event::Cut => {
                    self.copy_selected_to_clipboard(true);
                    continue;
                }
                egui::Event::Paste(_) => {
                    self.paste_from_clipboard(ctx);
                    continue;
                }
                _ => {}
            }

            if let egui::Event::Key {
                key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } = ev
            {
                let shift = modifiers.shift;
                let ctrl = modifiers.ctrl || modifiers.command;
                let alt = modifiers.alt;

                // Alt+D -> Focus address bar (standard Windows Explorer shortcut!)
                if alt && !ctrl && *key == Key::D && !repeat {
                    self.focus_path_bar = true;
                    continue;
                }

                // Ctrl shortcuts
                if ctrl && !alt && !repeat {
                    match key {
                        Key::A => {
                            self.selection.select_all(&self.items, &self.view_indices);
                            continue;
                        }
                        Key::Z => {
                            self.undo_tag_action();
                            continue;
                        }
                        Key::C => {
                            // Only trigger if egui didn't already emit Event::Copy in same frame
                            if !events.iter().any(|e| matches!(e, egui::Event::Copy)) {
                                self.copy_selected_to_clipboard(false);
                            }
                            continue;
                        }
                        Key::X => {
                            if !events.iter().any(|e| matches!(e, egui::Event::Cut)) {
                                self.copy_selected_to_clipboard(true);
                            }
                            continue;
                        }
                        Key::V => {
                            if !events.iter().any(|e| matches!(e, egui::Event::Paste(_))) {
                                self.paste_from_clipboard(ctx);
                            }
                            continue;
                        }
                        Key::L => {
                            self.focus_path_bar = true;
                            continue;
                        }
                        Key::F => {
                            self.focus_search_bar = true;
                            continue;
                        }
                        _ => {}
                    }
                }

                // Navigation & standard file-manager keys
                if !ctrl && !alt {
                    match key {
                        Key::ArrowRight => {
                            if self
                                .selection
                                .move_by(1, shift, &self.items, &self.view_indices)
                            {
                                self.last_nav_time = Instant::now();
                                self.scroll_to_active = true;
                            }
                            continue;
                        }
                        Key::ArrowLeft => {
                            if self
                                .selection
                                .move_by(-1, shift, &self.items, &self.view_indices)
                            {
                                self.last_nav_time = Instant::now();
                                self.scroll_to_active = true;
                            }
                            continue;
                        }
                        Key::ArrowDown if self.last_grid_cols > 1 => {
                            if self.selection.move_by(
                                self.last_grid_cols as isize,
                                shift,
                                &self.items,
                                &self.view_indices,
                            ) {
                                self.last_nav_time = Instant::now();
                                self.scroll_to_active = true;
                            }
                            continue;
                        }
                        Key::ArrowUp if self.last_grid_cols > 1 => {
                            if self.selection.move_by(
                                -(self.last_grid_cols as isize),
                                shift,
                                &self.items,
                                &self.view_indices,
                            ) {
                                self.last_nav_time = Instant::now();
                                self.scroll_to_active = true;
                            }
                            continue;
                        }
                        Key::Home => {
                            if self
                                .selection
                                .move_to(0, shift, &self.items, &self.view_indices)
                            {
                                self.last_nav_time = Instant::now();
                                self.scroll_to_active = true;
                            }
                            continue;
                        }
                        Key::End => {
                            if !self.view_indices.is_empty()
                                && self.selection.move_to(
                                    self.view_indices.len() - 1,
                                    shift,
                                    &self.items,
                                    &self.view_indices,
                                )
                            {
                                self.last_nav_time = Instant::now();
                                self.scroll_to_active = true;
                            }
                            continue;
                        }
                        Key::Escape if !repeat => {
                            self.cut_paths.clear();
                            if let Some(apos) = self.selection.active_pos {
                                self.selection
                                    .select_single(apos, &self.items, &self.view_indices);
                            }
                            continue;
                        }
                        Key::F2 if !repeat => {
                            self.open_rename_dialog();
                            continue;
                        }
                        Key::F5 if !repeat => {
                            if let Some(cur) = self.current_folder.clone() {
                                self.open_folder(cur, None, ctx);
                            }
                            continue;
                        }
                        Key::Space if !repeat => {
                            self.zoom = 1.0;
                            self.pan = Vec2::ZERO;
                            continue;
                        }
                        Key::Plus | Key::Equals if !repeat => {
                            self.zoom = (self.zoom * 1.25).clamp(0.15, 16.0);
                            continue;
                        }
                        Key::Minus if !repeat => {
                            self.zoom = (self.zoom / 1.25).clamp(0.15, 16.0);
                            continue;
                        }
                        Key::Delete if !repeat => {
                            let targets = self.collect_op_targets(OpScope::Selected);
                            if !targets.is_empty() {
                                if shift {
                                    self.confirm_dialog =
                                        Some(ConfirmDialog::PermanentDelete { targets });
                                } else {
                                    self.confirm_dialog = Some(ConfirmDialog::Trash { targets });
                                }
                            }
                            continue;
                        }
                        _ => {}
                    }
                }

                // Customizable tagging keys (default 1..=9 & 0; numbers match both top-row and Numpad!)
                if !ctrl && !alt && !repeat {
                    let mut handled_tag = false;
                    if bind_name_to_key(&self.config.clear_tag_key) == Some(*key) {
                        self.clear_tags_action();
                        handled_tag = true;
                    } else {
                        for idx in 0..9 {
                            if bind_name_to_key(&self.config.tag_keys[idx]) == Some(*key) {
                                self.apply_tag_action((idx + 1) as u8);
                                handled_tag = true;
                                break;
                            }
                        }
                    }
                    // Fallback: `F` resets preview zoom when not bound to a custom tag key
                    if !handled_tag && *key == Key::F {
                        self.zoom = 1.0;
                        self.pan = Vec2::ZERO;
                    }
                }
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if let Some(first) = dropped.into_iter().next() {
            self.open_path_any(first, ctx);
        }
    }

    fn filter_button_summary(&self) -> (String, bool) {
        match self.filter.mode {
            FilterMode::All => (format!("筛选: 全部 ({}) ▾", self.items.len()), false),
            FilterMode::Untagged => (format!("筛选: 未打标 ({}) ▾", self.untagged_count), true),
            FilterMode::Tags { mask, match_all } => {
                let nums = mask_to_vec(mask);
                let labels: Vec<String> = nums
                    .iter()
                    .map(|&t| {
                        let nm = &self.config.tag_names[(t - 1) as usize];
                        let k = self.tag_key_label(t);
                        let key_part = if k.eq_ignore_ascii_case(&t.to_string()) || k.is_empty() {
                            t.to_string()
                        } else {
                            format!("{}/{}", t, k)
                        };
                        if nm == &t.to_string() {
                            format!("[{}]", key_part)
                        } else {
                            format!("[{}:{}]", key_part, truncate_chars(nm, 6))
                        }
                    })
                    .collect();
                let joiner = if match_all { " & " } else { " / " };
                let joined = if labels.len() <= 2 {
                    labels.join(joiner)
                } else {
                    format!("{}{} 等{}项", labels[0], joiner, labels.len())
                };
                (
                    format!("筛选: {} ({}) ▾", joined, self.view_indices.len()),
                    true,
                )
            }
        }
    }

    fn draw_top_bar(&mut self, ctx: &egui::Context) {
        let pal = self.palette();
        egui::TopBottomPanel::top("top_controls")
            .frame(
                egui::Frame::none()
                    .fill(pal.bg_bar)
                    .inner_margin(egui::Margin::symmetric(8.0, 5.0))
                    .stroke(Stroke::new(1.0_f32, pal.border)),
            )
            .show(ctx, |ui| {
                // ---- Row 1: App Logo, Sidebar toggle, Pick folder, Refresh, Path bar, Search bar, Settings ----
                ui.horizontal(|ui| {
                    let logo_resp = self
                        .paint_logo(ui, 24.0, pal, true)
                        .on_hover_text(format!(
                            "{} v{} — 点击查看关于信息",
                            APP_NAME, APP_VERSION
                        ));
                    if logo_resp.clicked() {
                        self.show_settings = true;
                        self.settings_tab = SettingsTab::About;
                    }

                    let tree_btn = if self.config.show_left_panel {
                        "隐藏目录"
                    } else {
                        "显示目录"
                    };
                    if ui.button(tree_btn).clicked() {
                        self.config.show_left_panel = !self.config.show_left_panel;
                        save_config(&self.config);
                    }

                    if ui.button("打开目录").clicked() {
                        let mut dlg = rfd::FileDialog::new().set_title("选择图片目录");
                        if let Some(cur) = &self.current_folder {
                            dlg = dlg.set_directory(cur);
                        }
                        if let Some(dir) = dlg.pick_folder() {
                            self.open_folder(dir, None, ctx);
                        }
                    }

                    if ui.button("刷新").on_hover_text("刷新当前目录 (F5)").clicked() {
                        if let Some(cur) = self.current_folder.clone() {
                            self.open_folder(cur, None, ctx);
                        }
                    }

                    ui.separator();

                    // Path input box (Enter to jump directly AND sync left directory tree!)
                    let search_w = 180.0;
                    let clear_btn_w = if self.filter.search_query.is_empty() {
                        0.0
                    } else {
                        28.0
                    };
                    let path_w = (ui.available_width() - search_w - clear_btn_w - 78.0).max(160.0);
                    let resp = ui.add_sized(
                        [path_w, 24.0],
                        egui::TextEdit::singleline(&mut self.path_input)
                            .hint_text("粘贴文件夹路径（支持 X:\\ 公盘，Ctrl+L / Alt+D 聚焦），按回车直达..."),
                    );
                    if self.focus_path_bar {
                        resp.request_focus();
                        let mut state = egui::TextEdit::load_state(ctx, resp.id).unwrap_or_default();
                        let char_len = self.path_input.chars().count();
                        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(char_len),
                        )));
                        state.store(ctx, resp.id);
                        self.focus_path_bar = false;
                    }
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        let raw = self.path_input.trim().trim_matches('"');
                        let p = canonicalize_display_path(Path::new(raw));
                        if p.exists() {
                            self.open_path_any(p, ctx);
                        } else {
                            self.set_toast(format!("路径不存在: {}", raw));
                        }
                    }

                    ui.separator();

                    // Quick filename search
                    let prev_q = self.filter.search_query.clone();
                    let sresp = ui.add_sized(
                        [search_w, 24.0],
                        egui::TextEdit::singleline(&mut self.filter.search_query)
                            .hint_text("搜索文件名 (Ctrl+F)..."),
                    );
                    if self.focus_search_bar {
                        sresp.request_focus();
                        self.focus_search_bar = false;
                    }
                    if self.filter.search_query != prev_q {
                        self.rebuild_view(true);
                    }
                    if !self.filter.search_query.is_empty() && ui.small_button("×").clicked() {
                        self.filter.search_query.clear();
                        self.rebuild_view(true);
                    }

                    if ui
                        .button("设置")
                        .on_hover_text("标签设置 / 外观主题 / 快捷键 / 关于")
                        .clicked()
                    {
                        self.show_settings = !self.show_settings;
                    }
                });

                ui.add_space(4.0);

                // ---- Row 2: Scope + Sort | Filter Dropdown + Batch Actions | Auto-Next + Unique Tag ----
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;

                    // 1. Operation target scope (moved to far left)
                    let sel_n = self
                        .selection
                        .selected_item_indices(&self.items, &self.view_indices)
                        .len();
                    let filt_n = self.view_indices.len();

                    egui::ComboBox::from_id_salt("op_scope_combo")
                        .width(126.0)
                        .selected_text(match self.op_scope {
                            OpScope::Selected => format!("作用于: 选中({})", sel_n),
                            OpScope::AllFiltered => format!("作用于: 筛选({})", filt_n),
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.op_scope,
                                OpScope::Selected,
                                format!("选中图片 ({} 张)", sel_n),
                            );
                            ui.selectable_value(
                                &mut self.op_scope,
                                OpScope::AllFiltered,
                                format!("当前筛选全部 ({} 张)", filt_n),
                            );
                        });

                    // 2. Sort dropdown
                    let prev_sort = self.filter.sort_by;
                    egui::ComboBox::from_id_salt("sort_combo")
                        .width(88.0)
                        .selected_text(self.filter.sort_by.label())
                        .show_ui(ui, |ui| {
                            for opt in [
                                SortBy::NameAsc,
                                SortBy::NameDesc,
                                SortBy::ModifiedDesc,
                                SortBy::ModifiedAsc,
                                SortBy::SizeDesc,
                            ] {
                                ui.selectable_value(&mut self.filter.sort_by, opt, opt.label());
                            }
                        });
                    if self.filter.sort_by != prev_sort {
                        self.config.sort_by = self.filter.sort_by;
                        save_config(&self.config);
                        self.rebuild_view(true);
                    }

                    ui.separator();

                    // 3. Compact Dropdown Filter Popup (directly to the left of Move / Copy)
                    let (summary_text, is_filtered) = self.filter_button_summary();
                    let popup_id = ui.make_persistent_id("tag_filter_dropdown_popup");
                    let btn_fill = if is_filtered {
                        pal.accent
                    } else {
                        pal.card_bg
                    };
                    let btn_fg = if is_filtered {
                        badge_fg_color(pal.accent)
                    } else {
                        pal.text_primary
                    };
                    let filter_btn = ui.add(
                        egui::Button::new(RichText::new(summary_text).color(btn_fg))
                            .fill(btn_fill)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .rounding(Rounding::same(5.0)),
                    );
                    if filter_btn.clicked() {
                        ui.memory_mut(|m| m.toggle_popup(popup_id));
                    }

                    if is_filtered {
                        if ui
                            .small_button("×")
                            .on_hover_text("清除筛选，显示全部图片")
                            .clicked()
                        {
                            self.filter.mode = FilterMode::All;
                            self.rebuild_view(true);
                        }
                    }

                    let mut filter_changed = false;
                    let mut tag_mask_changed = false;
                    egui::popup_below_widget(
                        ui,
                        popup_id,
                        &filter_btn,
                        PopupCloseBehavior::CloseOnClickOutside,
                        |ui| {
                            ui.set_min_width(250.0);
                            ui.spacing_mut().item_spacing.y = 4.0;

                            let is_all = matches!(self.filter.mode, FilterMode::All);
                            if ui
                                .selectable_label(
                                    is_all,
                                    RichText::new(format!("全部图片 ({} 张)", self.items.len()))
                                        .color(pal.text_primary),
                                )
                                .clicked()
                            {
                                self.filter.mode = FilterMode::All;
                                filter_changed = true;
                            }

                            let is_untagged = matches!(self.filter.mode, FilterMode::Untagged);
                            if ui
                                .selectable_label(
                                    is_untagged,
                                    RichText::new(format!(
                                        "仅未打标 ({} 张)",
                                        self.untagged_count
                                    ))
                                    .color(pal.text_primary),
                                )
                                .clicked()
                            {
                                self.filter.mode = if is_untagged {
                                    FilterMode::All
                                } else {
                                    FilterMode::Untagged
                                };
                                filter_changed = true;
                            }

                            ui.separator();
                            ui.label(
                                RichText::new("按数字标签筛选（可多选）：")
                                    .size(11.5)
                                    .color(pal.text_muted),
                            );

                            let (mut active_mask, mut match_all) = match self.filter.mode {
                                FilterMode::Tags { mask, match_all } => (mask, match_all),
                                _ => (0, false),
                            };

                            for t in 1u8..=9 {
                                let bit = tag_bit(t);
                                let mut checked = (active_mask & bit) != 0;
                                let count = self.tag_counts[(t - 1) as usize];
                                let col = TAG_COLORS[(t - 1) as usize];
                                let display = self.tag_display_title(t);

                                ui.horizontal(|ui| {
                                    if ui.checkbox(&mut checked, "").changed() {
                                        if checked {
                                            active_mask |= bit;
                                        } else {
                                            active_mask &= !bit;
                                        }
                                        tag_mask_changed = true;
                                        filter_changed = true;
                                    }
                                    let (dot_rect, _) =
                                        ui.allocate_exact_size(Vec2::new(10.0, 10.0), Sense::hover());
                                    ui.painter().circle_filled(dot_rect.center(), 4.5, col);

                                    if ui
                                        .selectable_label(
                                            checked,
                                            RichText::new(display).color(pal.text_primary),
                                        )
                                        .clicked()
                                    {
                                        active_mask ^= bit;
                                        tag_mask_changed = true;
                                        filter_changed = true;
                                    }
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(
                                            RichText::new(format!("{} 张", count))
                                                .size(11.5)
                                                .color(pal.text_muted),
                                        );
                                    });
                                });
                            }

                            if active_mask.count_ones() >= 2 {
                                ui.separator();
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("多标签规则:").size(11.5).color(pal.text_muted),
                                    );
                                    if ui
                                        .selectable_label(
                                            !match_all,
                                            RichText::new("并集(含任一)").color(pal.text_primary),
                                        )
                                        .clicked()
                                    {
                                        match_all = false;
                                        tag_mask_changed = true;
                                        filter_changed = true;
                                    }
                                    if ui
                                        .selectable_label(
                                            match_all,
                                            RichText::new("交集(全含)").color(pal.text_primary),
                                        )
                                        .clicked()
                                    {
                                        match_all = true;
                                        tag_mask_changed = true;
                                        filter_changed = true;
                                    }
                                });
                            }

                            if tag_mask_changed {
                                self.filter.mode = if active_mask == 0 {
                                    FilterMode::All
                                } else {
                                    FilterMode::Tags {
                                        mask: active_mask,
                                        match_all,
                                    }
                                };
                            }

                            ui.separator();
                            ui.horizontal(|ui| {
                                if ui.button("重置为全部").clicked() {
                                    self.filter.mode = FilterMode::All;
                                    filter_changed = true;
                                    ui.memory_mut(|m| m.close_popup());
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.button("完成").clicked() {
                                        ui.memory_mut(|m| m.close_popup());
                                    }
                                });
                            });
                        },
                    );

                    if filter_changed {
                        self.rebuild_view(true);
                    }

                    // 4. Batch action buttons (directly right of Filter)
                    let disabled = self.active_op.is_some()
                        || match self.op_scope {
                            OpScope::Selected => sel_n == 0,
                            OpScope::AllFiltered => filt_n == 0,
                        };

                    ui.add_enabled_ui(!disabled, |ui| {
                        if ui
                            .button("移动")
                            .on_hover_text("移动到指定文件夹（标签自动跟随）")
                            .clicked()
                        {
                            let targets = self.collect_op_targets(self.op_scope);
                            self.trigger_move_dialog(targets, ctx);
                        }
                        if ui
                            .button("复制")
                            .on_hover_text("复制到指定文件夹（标签自动跟随）")
                            .clicked()
                        {
                            let targets = self.collect_op_targets(self.op_scope);
                            self.trigger_copy_dialog(targets, ctx);
                        }
                        if ui
                            .button("按标签归类")
                            .on_hover_text("自动按 1~9 标签建立子目录批量移动/复制（标签自动跟随）")
                            .clicked()
                        {
                            let targets = self.collect_op_targets(self.op_scope);
                            self.confirm_dialog = Some(ConfirmDialog::ExportByTags { targets });
                        }
                        if ui
                            .button("回收站")
                            .on_hover_text("删除到 Windows 系统回收站（快捷键 Delete）")
                            .clicked()
                        {
                            let targets = self.collect_op_targets(self.op_scope);
                            self.confirm_dialog = Some(ConfirmDialog::Trash { targets });
                        }
                        if ui
                            .button(RichText::new("彻底删除").color(pal.danger_text))
                            .on_hover_text("永久删除，不经过回收站（快捷键 Shift+Delete）")
                            .clicked()
                        {
                            let targets = self.collect_op_targets(self.op_scope);
                            self.confirm_dialog = Some(ConfirmDialog::PermanentDelete { targets });
                        }
                    });

                    ui.separator();

                    // 5. High-contrast checkboxes: Auto-Next + Unique Tag
                    let mut auto_next = self.config.auto_next_on_tag;
                    if ui
                        .checkbox(
                            &mut auto_next,
                            RichText::new("打标自动下一张").color(pal.text_primary),
                        )
                        .on_hover_text("单选图片打标签后自动切下一张（会自动保存设置）")
                        .changed()
                    {
                        self.config.auto_next_on_tag = auto_next;
                        save_config(&self.config);
                    }

                    let mut unique_mode = self.config.unique_tag_mode;
                    if ui
                        .checkbox(
                            &mut unique_mode,
                            RichText::new("标签唯一").color(pal.text_primary),
                        )
                        .on_hover_text("勾选后每张图仅保留一个标签，按新数字直接替换旧标签（再按同一数字取消）")
                        .changed()
                    {
                        self.config.unique_tag_mode = unique_mode;
                        save_config(&self.config);
                    }
                });
            });
    }

    fn draw_left_dir_tree(&mut self, ctx: &egui::Context) {
        if !self.config.show_left_panel {
            return;
        }
        let pal = self.palette();
        let resp = egui::SidePanel::left("dir_tree_panel")
            .resizable(true)
            .default_width(self.config.left_panel_width)
            .width_range(160.0..=460.0)
            .frame(
                egui::Frame::none()
                    .fill(pal.bg_panel)
                    .inner_margin(egui::Margin::symmetric(6.0, 6.0))
                    .stroke(Stroke::new(1.0_f32, pal.border)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("文件夹").strong().color(pal.text_primary));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button("刷新")
                            .on_hover_text("刷新盘符和当前目录树")
                            .clicked()
                        {
                            self.dir_tree.refresh_drives(ctx.clone());
                            if let Some(cur) = &self.current_folder {
                                self.dir_tree.invalidate_path(cur, ctx.clone());
                            }
                        }
                        if ui
                            .small_button("定位")
                            .on_hover_text("定位到当前打开的文件夹")
                            .clicked()
                        {
                            if let Some(cur) = self.current_folder.clone() {
                                self.dir_tree.expand_and_scroll_to(&cur, ctx.clone());
                            }
                        }
                    });
                });
                ui.separator();

                let mut clicked_folder: Option<PathBuf> = None;
                let mut toggle_expand: Option<PathBuf> = None;
                let mut scrolled_target = false;

                egui::ScrollArea::both()
                    .id_salt("dir_tree_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if !self.dir_tree.drives_loaded {
                            ui.label(RichText::new("正在检测盘符...").color(pal.text_muted));
                            return;
                        }
                        let drives = self.dir_tree.drives.clone();
                        for drv in drives {
                            self.draw_tree_node(
                                ui,
                                &drv.path,
                                &drv.label,
                                0,
                                pal,
                                &mut clicked_folder,
                                &mut toggle_expand,
                                &mut scrolled_target,
                            );
                        }
                    });

                if scrolled_target {
                    self.dir_tree.pending_scroll_key = None;
                }
                if let Some(p) = toggle_expand {
                    self.dir_tree.toggle_expand(&p, ctx.clone());
                }
                if let Some(folder) = clicked_folder {
                    self.open_folder(folder, None, ctx);
                }
            });

        let new_w = resp.response.rect.width();
        if (new_w - self.config.left_panel_width).abs() > 2.0 {
            self.config.left_panel_width = new_w;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_tree_node(
        &self,
        ui: &mut egui::Ui,
        path: &Path,
        label: &str,
        depth: usize,
        pal: ThemePalette,
        clicked_folder: &mut Option<PathBuf>,
        toggle_expand: &mut Option<PathBuf>,
        scrolled_target: &mut bool,
    ) {
        let node_key = normalize_folder_key(path);
        let is_expanded = self.dir_tree.is_expanded(path);
        let is_current = self
            .current_folder
            .as_deref()
            .map(|c| normalize_folder_key(c) == node_key)
            .unwrap_or(false);

        let indent = (depth as f32) * 14.0;
        let row_h = 22.0;
        let chevron_w = 16.0;
        let icon_w = 16.0;
        let text_color = if is_current {
            pal.tree_selected_text
        } else {
            pal.text_primary
        };
        let font_id = FontId::proportional(13.0);
        let galley = ui
            .painter()
            .layout_no_wrap(label.to_string(), font_id, text_color);

        let content_w = 6.0 + indent + chevron_w + 2.0 + icon_w + 5.0 + galley.size().x + 10.0;
        let row_w = ui.available_width().max(content_w);
        let (row_rect, row_resp) =
            ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());

        // Separate hit area for the expand/collapse chevron triangle
        let chevron_rect = Rect::from_min_size(
            Pos2::new(row_rect.min.x + 4.0 + indent, row_rect.min.y),
            Vec2::new(chevron_w, row_h),
        );

        // Background highlight + 2px crisp left vertical indicator bar for current folder
        let painter = ui.painter();
        if is_current {
            painter.rect_filled(row_rect, Rounding::same(4.0), pal.tree_selected_bg);
            let bar_rect = Rect::from_min_max(
                Pos2::new(row_rect.min.x, row_rect.min.y + 3.0),
                Pos2::new(row_rect.min.x + 2.0, row_rect.max.y - 3.0),
            );
            painter.rect_filled(bar_rect, Rounding::same(1.0), pal.tree_indicator);
        } else if row_resp.hovered() {
            painter.rect_filled(row_rect, Rounding::same(4.0), pal.tree_hover_bg);
        }

        // Vector expand/collapse chevron (crisp at any DPI, zero tofu squares)
        let chev_color = if is_current {
            pal.tree_selected_text
        } else {
            pal.text_muted
        };
        paint_chevron(painter, chevron_rect.center(), is_expanded, chev_color);

        // Vector folder icon (crisp outline + tab, zero emoji dependency)
        let icon_rect = Rect::from_min_size(
            Pos2::new(chevron_rect.max.x + 2.0, row_rect.center().y - 6.0),
            Vec2::new(14.0, 12.0),
        );
        let icon_color = if is_current {
            pal.folder_icon_selected
        } else {
            pal.folder_icon
        };
        paint_folder_icon(painter, icon_rect, is_expanded, icon_color);

        // Folder label text
        let text_pos = Pos2::new(
            icon_rect.max.x + 6.0,
            row_rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(text_pos, galley, text_color);

        // Auto-scroll left directory tree directly to the newly opened/pasted folder!
        if self.dir_tree.pending_scroll_key.as_deref() == Some(node_key.as_str()) {
            row_resp.scroll_to_me(Some(Align::Center));
            *scrolled_target = true;
        }

        if row_resp.clicked() {
            let clicked_chevron = row_resp
                .interact_pointer_pos()
                .map(|p| chevron_rect.expand2(Vec2::new(2.0, 0.0)).contains(p))
                .unwrap_or(false);
            if clicked_chevron {
                *toggle_expand = Some(path.to_path_buf());
            } else {
                *clicked_folder = Some(path.to_path_buf());
                if !is_expanded {
                    *toggle_expand = Some(path.to_path_buf());
                }
            }
        }

        if is_expanded {
            if self.dir_tree.is_loading(path) {
                ui.horizontal(|ui| {
                    ui.add_space(((depth + 1) as f32) * 14.0 + 22.0);
                    ui.label(
                        RichText::new("加载中...")
                            .italics()
                            .size(11.0)
                            .color(pal.text_muted),
                    );
                });
            } else if let Some(children) = self.dir_tree.children_of(path) {
                for child in children {
                    let cname = child
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| child.to_string_lossy().to_string());
                    self.draw_tree_node(
                        ui,
                        child,
                        &cname,
                        depth + 1,
                        pal,
                        clicked_folder,
                        toggle_expand,
                        scrolled_target,
                    );
                }
            }
        }
    }

    fn draw_status_bar(&mut self, ctx: &egui::Context) {
        let pal = self.palette();
        egui::TopBottomPanel::bottom("status_bar")
            .exact_height(26.0)
            .frame(
                egui::Frame::none()
                    .fill(pal.bg_bar)
                    .inner_margin(egui::Margin::symmetric(10.0, 3.0))
                    .stroke(Stroke::new(1.0_f32, pal.border)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let sel_n = self
                        .selection
                        .selected_item_indices(&self.items, &self.view_indices)
                        .len();
                    let active_info = self
                        .selection
                        .active_entry_index(&self.view_indices)
                        .map(|idx| {
                            let e = &self.items[idx];
                            let pos_str = self
                                .selection
                                .active_pos
                                .map(|p| format!("{}/{}", p + 1, self.view_indices.len()))
                                .unwrap_or_default();
                            let dim_str = e
                                .dims
                                .map(|(w, h)| format!("{}×{}", w, h))
                                .unwrap_or_else(|| "...".into());
                            let sz_str = format_bytes(e.file_size);
                            format!(
                                "[{}]  {}  |  {}  |  {}  |  已选中: {} 张",
                                pos_str, e.file_name, dim_str, sz_str, sel_n
                            )
                        })
                        .unwrap_or_else(|| {
                            if self.scanning {
                                "正在扫描目录...".into()
                            } else {
                                format!(
                                    "共 {} 张 | 筛选 {} 张 | 1~9打标  0清标  Shift+→连选  Ctrl+C/X/V  F2重命名  Del回收站",
                                    self.items.len(),
                                    self.view_indices.len()
                                )
                            }
                        });

                    ui.label(RichText::new(active_info).size(12.0).color(pal.text_primary));

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let prev_sz = self.config.thumb_size;
                        ui.add(
                            egui::Slider::new(&mut self.config.thumb_size, 64.0..=260.0)
                                .show_value(false)
                                .text(""),
                        );
                        ui.label(
                            RichText::new(format!("缩略图 {:.0}px", self.config.thumb_size))
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                        if (self.config.thumb_size - prev_sz).abs() > 0.5 {
                            save_config(&self.config);
                        }

                        ui.separator();
                        let mode_lbl = if self.force_grid_mode {
                            "切胶片条"
                        } else {
                            "切多行网格"
                        };
                        if ui.small_button(mode_lbl).clicked() {
                            self.force_grid_mode = !self.force_grid_mode;
                            if self.force_grid_mode && self.config.bottom_panel_height < 300.0 {
                                self.config.bottom_panel_height = 360.0;
                            }
                            self.scroll_to_active = true;
                        }

                        if let Some((msg, at)) = &self.status_toast {
                            if at.elapsed() < Duration::from_secs(5) {
                                ui.separator();
                                ui.label(RichText::new(msg).size(12.0).color(pal.toast_text));
                            }
                        }
                    });
                });
            });
    }

    fn draw_bottom_album_panel(
        &mut self,
        ctx: &egui::Context,
    ) -> (HashSet<u64>, HashSet<u64>) {
        let pal = self.palette();
        let mut visible_ids = HashSet::new();
        let mut buffer_ids = HashSet::new();

        let screen_h = ctx.screen_rect().height();
        let max_bottom_h = (screen_h - 140.0).max(200.0);

        let mut pending_click: Option<(usize, bool, bool)> = None;
        let mut pending_context_action: Option<(usize, ContextAction)> = None;

        let panel_resp = egui::TopBottomPanel::bottom("album_panel")
            .resizable(true)
            .default_height(self.config.bottom_panel_height)
            .height_range(108.0..=max_bottom_h)
            .frame(
                egui::Frame::none()
                    .fill(pal.bg_panel)
                    .inner_margin(egui::Margin::symmetric(6.0, 6.0))
                    .stroke(Stroke::new(1.0_f32, pal.border)),
            )
            .show(ctx, |ui| {
                if ui.rect_contains_pointer(ui.max_rect()) {
                    let (ctrl, scroll_y) = ctx.input(|i| {
                        (i.modifiers.ctrl || i.modifiers.command, i.smooth_scroll_delta.y)
                    });
                    if ctrl && scroll_y.abs() > 0.1 {
                        self.config.thumb_size =
                            (self.config.thumb_size + scroll_y * 0.25).clamp(64.0, 260.0);
                    }
                }

                let thumb_px = self.config.thumb_size;
                let card_w = thumb_px + 12.0;
                let card_h = thumb_px * 0.78 + 30.0;
                let gap = 6.0;
                let avail = ui.available_size();

                let use_grid = self.force_grid_mode || avail.y >= card_h * 1.9;
                let view_len = self.view_indices.len();

                if view_len == 0 {
                    self.last_grid_cols = 1;
                    ui.centered_and_justified(|ui| {
                        let msg = if self.scanning {
                            "正在高速加载图片列表..."
                        } else if self.current_folder.is_none() {
                            "请点击左上角「打开目录」、点击左侧文件夹，或直接拖入图片文件夹"
                        } else {
                            "当前筛选条件下没有图片"
                        };
                        ui.label(RichText::new(msg).color(pal.text_muted));
                    });
                    return;
                }

                let active_pos = self.selection.active_pos;

                if !use_grid {
                    self.last_grid_cols = 1;
                    let stride = card_w + gap;
                    let total_w = (view_len as f32) * stride + gap;
                    let row_h = (avail.y - 14.0).max(card_h);

                    let mut wheel_dx = 0.0f32;
                    if ui.rect_contains_pointer(ui.max_rect()) {
                        let (ctrl, dy) = ctx.input(|i| {
                            (i.modifiers.ctrl || i.modifiers.command, i.smooth_scroll_delta.y)
                        });
                        if !ctrl && dy.abs() > 0.1 {
                            wheel_dx = -dy * 1.8;
                        }
                    }

                    let mut scroll_area = egui::ScrollArea::horizontal()
                        .id_salt("filmstrip_scroll")
                        .auto_shrink([false, false]);

                    if self.scroll_to_active {
                        if let Some(apos) = active_pos {
                            let max_scroll = (total_w - avail.x).max(0.0);
                            let item_left = gap + (apos as f32) * stride;
                            let item_right = item_left + card_w;
                            let cur_left = self.filmstrip_scroll_x;
                            let cur_right = cur_left + avail.x;
                            let edge_margin = (avail.x * 0.16).clamp(card_w * 0.5, card_w * 1.6);

                            let new_offset = if item_left >= cur_left + edge_margin
                                && item_right <= cur_right - edge_margin
                            {
                                // Already comfortably inside visible strip -> avoid jarring recenter
                                None
                            } else if item_right > cur_right - edge_margin
                                && item_left < cur_right + stride * 2.5
                            {
                                Some((item_right - avail.x + edge_margin).clamp(0.0, max_scroll))
                            } else if item_left < cur_left + edge_margin
                                && item_right > cur_left - stride * 2.5
                            {
                                Some((item_left - edge_margin).clamp(0.0, max_scroll))
                            } else {
                                Some(
                                    (item_left - avail.x * 0.5 + card_w * 0.5)
                                        .clamp(0.0, max_scroll),
                                )
                            };

                            if let Some(target_x) = new_offset {
                                scroll_area = scroll_area.horizontal_scroll_offset(target_x);
                            }
                            self.scroll_to_active = false;
                        }
                    }

                    scroll_area.show_viewport(ui, |ui, mut viewport| {
                        if wheel_dx.abs() > 0.1 {
                            ui.scroll_with_delta(Vec2::new(-wheel_dx, 0.0));
                            viewport.min.x = (viewport.min.x + wheel_dx).max(0.0);
                        }
                        self.filmstrip_scroll_x = viewport.min.x;
                        let (full_rect, _) =
                            ui.allocate_exact_size(Vec2::new(total_w, row_h), Sense::hover());

                        let first_vis = ((viewport.min.x / stride).floor().max(0.0) as usize)
                            .min(view_len.saturating_sub(1));
                        let last_vis =
                            (((viewport.max.x / stride).ceil() as usize) + 1).min(view_len);

                        let buf_start = first_vis.saturating_sub(14);
                        let buf_end = (last_vis + 18).min(view_len);
                        for p in buf_start..buf_end {
                            let id = self.items[self.view_indices[p]].id;
                            if p >= first_vis && p < last_vis {
                                visible_ids.insert(id);
                            } else {
                                buffer_ids.insert(id);
                            }
                        }

                        let top_y = full_rect.min.y + ((row_h - card_h) * 0.5).max(0.0);
                        for view_pos in first_vis..last_vis {
                            let x = full_rect.min.x + gap + (view_pos as f32) * stride;
                            let card_rect = Rect::from_min_size(
                                Pos2::new(x, top_y),
                                Vec2::new(card_w, card_h),
                            );
                            self.paint_album_card(
                                ui,
                                view_pos,
                                card_rect,
                                pal,
                                &mut pending_click,
                                &mut pending_context_action,
                            );
                        }
                    });
                } else {
                    let stride_x = card_w + gap;
                    let stride_y = card_h + gap;
                    let cols = ((avail.x - gap) / stride_x).floor().max(1.0) as usize;
                    self.last_grid_cols = cols;
                    let total_rows = (view_len + cols - 1) / cols;
                    let total_h = (total_rows as f32) * stride_y + gap;

                    let mut scroll_area = egui::ScrollArea::vertical()
                        .id_salt("grid_scroll")
                        .auto_shrink([false, false]);

                    if self.scroll_to_active {
                        if let Some(apos) = active_pos {
                            let row = apos / cols;
                            let target_y = ((row as f32) * stride_y - avail.y * 0.35)
                                .clamp(0.0, (total_h - avail.y).max(0.0));
                            scroll_area = scroll_area.vertical_scroll_offset(target_y);
                            self.scroll_to_active = false;
                        }
                    }

                    scroll_area.show_viewport(ui, |ui, viewport| {
                        let (full_rect, _) = ui.allocate_exact_size(
                            Vec2::new(avail.x.max(stride_x), total_h),
                            Sense::hover(),
                        );

                        let first_row = ((viewport.min.y / stride_y).floor().max(0.0) as usize)
                            .min(total_rows.saturating_sub(1));
                        let last_row =
                            (((viewport.max.y / stride_y).ceil() as usize) + 1).min(total_rows);

                        let first_vis = first_row * cols;
                        let last_vis = (last_row * cols).min(view_len);
                        let buf_start = first_vis.saturating_sub(cols * 2);
                        let buf_end = (last_vis + cols * 2).min(view_len);

                        for p in buf_start..buf_end {
                            let id = self.items[self.view_indices[p]].id;
                            if p >= first_vis && p < last_vis {
                                visible_ids.insert(id);
                            } else {
                                buffer_ids.insert(id);
                            }
                        }

                        for view_pos in first_vis..last_vis {
                            let row = view_pos / cols;
                            let col = view_pos % cols;
                            let x = full_rect.min.x + gap + (col as f32) * stride_x;
                            let y = full_rect.min.y + gap + (row as f32) * stride_y;
                            let card_rect =
                                Rect::from_min_size(Pos2::new(x, y), Vec2::new(card_w, card_h));
                            self.paint_album_card(
                                ui,
                                view_pos,
                                card_rect,
                                pal,
                                &mut pending_click,
                                &mut pending_context_action,
                            );
                        }
                    });
                }
            });

        let new_h = panel_resp.response.rect.height();
        if (new_h - self.config.bottom_panel_height).abs() > 2.0 {
            self.config.bottom_panel_height = new_h;
        }

        if let Some((pos, ctrl, shift)) = pending_click {
            self.selection
                .click_item(pos, ctrl, shift, &self.items, &self.view_indices);
            self.last_nav_time = Instant::now();
        }

        if let Some((pos, act)) = pending_context_action {
            let item_idx = self.view_indices[pos];
            let clicked_id = self.items[item_idx].id;
            if !self.selection.selected_ids.contains(&clicked_id) {
                self.selection
                    .select_single(pos, &self.items, &self.view_indices);
            }
            match act {
                ContextAction::ClipboardCopy => self.copy_selected_to_clipboard(false),
                ContextAction::ClipboardCut => self.copy_selected_to_clipboard(true),
                ContextAction::ClipboardPaste => self.paste_from_clipboard(ctx),
                ContextAction::Rename => self.open_rename_dialog(),
                ContextAction::Move => {
                    let t = self.collect_op_targets(OpScope::Selected);
                    self.trigger_move_dialog(t, ctx);
                }
                ContextAction::Copy => {
                    let t = self.collect_op_targets(OpScope::Selected);
                    self.trigger_copy_dialog(t, ctx);
                }
                ContextAction::ExportByTags => {
                    let t = self.collect_op_targets(OpScope::Selected);
                    self.confirm_dialog = Some(ConfirmDialog::ExportByTags { targets: t });
                }
                ContextAction::Trash => {
                    let t = self.collect_op_targets(OpScope::Selected);
                    self.confirm_dialog = Some(ConfirmDialog::Trash { targets: t });
                }
                ContextAction::PermanentDelete => {
                    let t = self.collect_op_targets(OpScope::Selected);
                    self.confirm_dialog = Some(ConfirmDialog::PermanentDelete { targets: t });
                }
                ContextAction::ClearTags => self.clear_tags_action(),
                ContextAction::OpenInExplorer => {
                    let path = self.items[item_idx].path.clone();
                    let _ = Command::new("explorer.exe")
                        .arg(format!("/select,{}", path.to_string_lossy()))
                        .spawn();
                }
            }
        }

        (visible_ids, buffer_ids)
    }

    fn paint_album_card(
        &mut self,
        ui: &mut egui::Ui,
        view_pos: usize,
        rect: Rect,
        pal: ThemePalette,
        pending_click: &mut Option<(usize, bool, bool)>,
        pending_ctx: &mut Option<(usize, ContextAction)>,
    ) {
        let item_idx = self.view_indices[view_pos];
        let entry = &self.items[item_idx];
        let id = entry.id;
        let tags = entry.tags;
        let is_selected = self.selection.selected_ids.contains(&id);
        let is_active = self.selection.active_pos == Some(view_pos);
        let is_cut = self.cut_paths.contains(&normalize_folder_key(&entry.path));

        let resp = ui.interact(
            rect,
            ui.id().with(("card", self.folder_gen, id)),
            Sense::click(),
        );

        if resp.clicked() {
            let (ctrl, shift) =
                ui.input(|i| (i.modifiers.ctrl || i.modifiers.command, i.modifiers.shift));
            *pending_click = Some((view_pos, ctrl, shift));
        }

        resp.context_menu(|ui| {
            let sel_cnt = if is_selected {
                self.selection
                    .selected_item_indices(&self.items, &self.view_indices)
                    .len()
            } else {
                1
            };
            let clear_key = &self.config.clear_tag_key;
            ui.label(RichText::new(format!("已选 {} 张图片", sel_cnt)).strong());
            ui.separator();
            if ui.button("复制到剪贴板 (Ctrl+C)").clicked() {
                *pending_ctx = Some((view_pos, ContextAction::ClipboardCopy));
                ui.close_menu();
            }
            if ui.button("剪切 (Ctrl+X)").clicked() {
                *pending_ctx = Some((view_pos, ContextAction::ClipboardCut));
                ui.close_menu();
            }
            if ui.button("粘贴到此目录 (Ctrl+V)").clicked() {
                *pending_ctx = Some((view_pos, ContextAction::ClipboardPaste));
                ui.close_menu();
            }
            ui.separator();
            if ui.button("移动到指定目录...").clicked() {
                *pending_ctx = Some((view_pos, ContextAction::Move));
                ui.close_menu();
            }
            if ui.button("复制到指定目录...").clicked() {
                *pending_ctx = Some((view_pos, ContextAction::Copy));
                ui.close_menu();
            }
            if ui.button("按标签分文件夹归类...").clicked() {
                *pending_ctx = Some((view_pos, ContextAction::ExportByTags));
                ui.close_menu();
            }
            ui.separator();
            if ui.button("重命名 (F2)").clicked() {
                *pending_ctx = Some((view_pos, ContextAction::Rename));
                ui.close_menu();
            }
            if ui.button(format!("清除标签 ({})", clear_key)).clicked() {
                *pending_ctx = Some((view_pos, ContextAction::ClearTags));
                ui.close_menu();
            }
            if ui.button("在资源管理器中定位").clicked() {
                *pending_ctx = Some((view_pos, ContextAction::OpenInExplorer));
                ui.close_menu();
            }
            ui.separator();
            if ui.button("删除到回收站 (Delete)").clicked() {
                *pending_ctx = Some((view_pos, ContextAction::Trash));
                ui.close_menu();
            }
            if ui
                .button(RichText::new("彻底删除 (Shift+Delete)").color(pal.danger_text))
                .clicked()
            {
                *pending_ctx = Some((view_pos, ContextAction::PermanentDelete));
                ui.close_menu();
            }
        });

        let painter = ui.painter();

        let bg = if is_selected {
            pal.card_selected
        } else if resp.hovered() {
            pal.card_hover
        } else {
            pal.card_bg
        };
        let border = if is_active {
            Stroke::new(2.0_f32, pal.card_active_ring)
        } else if is_selected {
            Stroke::new(1.2_f32, pal.card_selected_ring)
        } else {
            Stroke::new(1.0_f32, pal.border)
        };

        painter.rect(rect, Rounding::same(4.0), bg, border);

        let pad = 4.0;
        let label_h = 18.0;
        let img_box = Rect::from_min_max(
            Pos2::new(rect.min.x + pad, rect.min.y + pad),
            Pos2::new(rect.max.x - pad, rect.max.y - label_h - 2.0),
        );
        painter.rect_filled(img_box, Rounding::same(2.0), pal.card_img_bg);

        let img_tint = if is_cut {
            Color32::from_rgba_unmultiplied(150, 152, 158, 72)
        } else {
            Color32::WHITE
        };

        if let Some((tex, tick)) = self.thumb_textures.get_mut(&id) {
            self.lru_tick = self.lru_tick.wrapping_add(1);
            *tick = self.lru_tick;
            let fitted = fit_rect_keep_aspect(tex.size_vec2(), img_box);
            painter.image(
                tex.id(),
                fitted,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                img_tint,
            );
        } else {
            painter.text(
                img_box.center(),
                Align2::CENTER_CENTER,
                "...",
                FontId::proportional(12.0),
                pal.text_muted,
            );
        }

        // Strong gray wash + scissors badge for Ctrl+X cut items (crystal clear in dark & light themes!)
        if is_cut {
            let wash = if pal.is_dark {
                Color32::from_rgba_unmultiplied(36, 38, 44, 130)
            } else {
                Color32::from_rgba_unmultiplied(210, 214, 222, 145)
            };
            painter.rect_filled(img_box, Rounding::same(2.0), wash);

            let cut_badge = Rect::from_min_size(
                Pos2::new(img_box.min.x + 3.0, img_box.min.y + 3.0),
                Vec2::new(30.0, 17.0),
            );
            painter.rect_filled(
                cut_badge,
                Rounding::same(3.0),
                Color32::from_rgba_unmultiplied(28, 30, 36, 210),
            );
            painter.text(
                cut_badge.center(),
                Align2::CENTER_CENTER,
                "剪切",
                FontId::proportional(10.5),
                Color32::from_rgb(235, 240, 248),
            );
        }

        // Top-right multi-tag badges
        if tags != 0 {
            let tag_nums = mask_to_vec(tags);
            let badge_s = 16.0;
            let gap_b = 2.0;
            let mut right_x = img_box.max.x - 2.0;
            let top_y = img_box.min.y + 2.0;
            for &t in tag_nums.iter().rev() {
                if right_x - badge_s < img_box.min.x {
                    break;
                }
                let brect = Rect::from_min_size(
                    Pos2::new(right_x - badge_s, top_y),
                    Vec2::new(badge_s, badge_s),
                );
                let col = TAG_COLORS[(t - 1) as usize];
                painter.rect(
                    brect,
                    Rounding::same(3.0),
                    col,
                    Stroke::new(1.0_f32, Color32::from_rgb(20, 20, 24)),
                );
                painter.text(
                    brect.center(),
                    Align2::CENTER_CENTER,
                    self.tag_badge_short(t),
                    FontId::proportional(11.0),
                    badge_fg_color(col),
                );
                right_x -= badge_s + gap_b;
            }
        }

        // Bottom filename
        let name_rect = Rect::from_min_max(
            Pos2::new(rect.min.x + 3.0, rect.max.y - label_h),
            Pos2::new(rect.max.x - 3.0, rect.max.y - 2.0),
        );
        let max_chars = ((rect.width() / 7.5) as usize).max(6);
        let short_name = truncate_chars(&entry.file_name, max_chars);
        painter.text(
            name_rect.center(),
            Align2::CENTER_CENTER,
            short_name,
            FontId::proportional(11.0),
            if is_cut {
                pal.text_muted
            } else if is_selected {
                pal.text_on_selected_card
            } else {
                pal.text_primary
            },
        );

        if resp.hovered() {
            let tags_str = if tags == 0 {
                "无标签".to_string()
            } else {
                mask_to_vec(tags)
                    .into_iter()
                    .map(|t| {
                        let nm = &self.config.tag_names[(t - 1) as usize];
                        if nm == &t.to_string() {
                            format!("[{}]", t)
                        } else {
                            format!("[{}:{}]", t, nm)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            resp.on_hover_text(format!(
                "{}\n大小: {}\n标签: {}",
                entry.file_name,
                format_bytes(entry.file_size),
                tags_str
            ));
        }
    }

    fn draw_center_preview(&mut self, ctx: &egui::Context) {
        let pal = self.palette();
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(pal.bg_canvas))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let active_idx = self.selection.active_entry_index(&self.view_indices);

                let Some(idx) = active_idx else {
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space((rect.height() * 0.28).max(24.0));
                            self.paint_logo(ui, 60.0, pal, false);
                            ui.add_space(12.0);
                            ui.label(
                                RichText::new(format!("{} — 极速图片打标与清洗", APP_NAME))
                                    .size(16.0)
                                    .strong()
                                    .color(pal.text_primary),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(
                                    "小键盘/主键盘 1~9 多标签  |  Shift + → 连续框选一键打标  |  Ctrl+C / X / V 剪贴板",
                                )
                                .size(13.0)
                                .color(pal.text_muted),
                            );
                        });
                    });
                    return;
                };

                let entry = &self.items[idx];
                let id = entry.id;
                let tags = entry.tags;

                if self.last_preview_id != Some(id) {
                    self.zoom = 1.0;
                    self.pan = Vec2::ZERO;
                    self.last_preview_id = Some(id);
                }

                let resp =
                    ui.interact(rect, ui.id().with("preview_canvas"), Sense::click_and_drag());
                if resp.double_clicked() {
                    self.zoom = 1.0;
                    self.pan = Vec2::ZERO;
                }
                if resp.dragged() {
                    self.pan += resp.drag_delta();
                }
                if resp.hovered() {
                    let (ctrl, scroll_y) = ctx.input(|i| {
                        (i.modifiers.ctrl || i.modifiers.command, i.smooth_scroll_delta.y)
                    });
                    if scroll_y.abs() > 0.1 && !ctrl {
                        let factor = (1.0 + scroll_y * 0.0022).clamp(0.75, 1.35);
                        self.zoom = (self.zoom * factor).clamp(0.15, 16.0);
                        if (self.zoom - 1.0).abs() < 0.03 {
                            self.zoom = 1.0;
                            self.pan = Vec2::ZERO;
                        }
                    }
                }

                let painter = ui.painter_at(rect);

                let tex_to_draw: Option<(egui::TextureId, Vec2, bool)> =
                    if let Some((tex, _, tick)) = self.full_textures.get_mut(&id) {
                        self.lru_tick = self.lru_tick.wrapping_add(1);
                        *tick = self.lru_tick;
                        Some((tex.id(), tex.size_vec2(), true))
                    } else if let Some((tex, tick)) = self.thumb_textures.get_mut(&id) {
                        self.lru_tick = self.lru_tick.wrapping_add(1);
                        *tick = self.lru_tick;
                        Some((tex.id(), tex.size_vec2(), false))
                    } else {
                        None
                    };

                if let Some((tex_id, img_sz, is_full)) = tex_to_draw {
                    let fitted = fit_rect_keep_aspect(img_sz, rect.shrink(6.0));
                    let scaled_sz = fitted.size() * self.zoom;
                    let center = fitted.center() + self.pan;
                    let draw_rect = Rect::from_center_size(center, scaled_sz);
                    painter.image(
                        tex_id,
                        draw_rect,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                    if !is_full && !self.failed_full_ids.contains(&id) {
                        painter.text(
                            Pos2::new(rect.min.x + 12.0, rect.max.y - 12.0),
                            Align2::LEFT_BOTTOM,
                            "高清加载中...",
                            FontId::proportional(12.0),
                            pal.text_muted,
                        );
                    }
                } else if self.failed_full_ids.contains(&id) {
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "无法解码此图片文件",
                        FontId::proportional(15.0),
                        pal.danger_text,
                    );
                } else {
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "加载中...",
                        FontId::proportional(14.0),
                        pal.text_muted,
                    );
                }

                // Top-left zoom & multi-selection counter badge
                let sel_count = self
                    .selection
                    .selected_item_indices(&self.items, &self.view_indices)
                    .len();
                if sel_count > 1 || (self.zoom - 1.0).abs() > 0.02 {
                    let mut parts = Vec::new();
                    if sel_count > 1 {
                        parts.push(format!("已连选 {} 张（按 1~9 批量打标）", sel_count));
                    }
                    if (self.zoom - 1.0).abs() > 0.02 {
                        parts.push(format!("{:.0}%（双击重置）", self.zoom * 100.0));
                    }
                    let txt = parts.join("  |  ");
                    let galley = painter.layout_no_wrap(
                        txt,
                        FontId::proportional(13.0),
                        Color32::WHITE,
                    );
                    let box_rect = Rect::from_min_size(
                        Pos2::new(rect.min.x + 12.0, rect.min.y + 10.0),
                        galley.size() + Vec2::new(16.0, 8.0),
                    );
                    painter.rect_filled(
                        box_rect,
                        Rounding::same(6.0),
                        Color32::from_rgba_unmultiplied(28, 46, 74, 220),
                    );
                    painter.galley(
                        Pos2::new(box_rect.min.x + 8.0, box_rect.min.y + 4.0),
                        galley,
                        Color32::WHITE,
                    );
                }

                // Top-right large multi-tag badges
                if tags != 0 {
                    let nums = mask_to_vec(tags);
                    let mut right_x = rect.max.x - 14.0;
                    let top_y = rect.min.y + 12.0;
                    for &t in nums.iter().rev() {
                        let col = TAG_COLORS[(t - 1) as usize];
                        let custom = &self.config.tag_names[(t - 1) as usize];
                        let key_str = self.tag_key_label(t);
                        let key_prefix =
                            if key_str.eq_ignore_ascii_case(&t.to_string()) || key_str.is_empty() {
                                t.to_string()
                            } else {
                                format!("{}[{}]", t, key_str)
                            };
                        let txt = if custom == &t.to_string() {
                            format!(" {} ", key_prefix)
                        } else {
                            format!(" {}: {} ", key_prefix, custom)
                        };
                        let galley = painter.layout_no_wrap(
                            txt,
                            FontId::proportional(16.0),
                            badge_fg_color(col),
                        );
                        let sz = galley.size() + Vec2::new(12.0, 8.0);
                        let brect =
                            Rect::from_min_size(Pos2::new(right_x - sz.x, top_y), sz);
                        painter.rect(
                            brect,
                            Rounding::same(6.0),
                            col,
                            Stroke::new(1.5_f32, Color32::from_rgb(15, 16, 20)),
                        );
                        painter.galley(
                            Pos2::new(brect.min.x + 6.0, brect.min.y + 4.0),
                            galley,
                            badge_fg_color(col),
                        );
                        right_x -= sz.x + 6.0;
                    }
                }
            });
    }

    fn schedule_decodes(
        &self,
        visible_thumb_ids: HashSet<u64>,
        buffer_thumb_ids: HashSet<u64>,
    ) {
        let gen = self.folder_gen;
        let active_pos = self.selection.active_pos;
        let active_idx = self.selection.active_entry_index(&self.view_indices);
        let active_id = active_idx.map(|i| self.items[i].id);

        let rapid_nav = self.last_nav_time.elapsed() < Duration::from_millis(80);
        let mut prefetch_ids = HashSet::new();
        let mut prefetch_entries: Vec<&ImageEntry> = Vec::new();
        if let Some(apos) = active_pos {
            let forward = if rapid_nav { 1 } else { 5 };
            let backward = if rapid_nav { 0 } else { 2 };
            for step in 1..=forward {
                if let Some(&idx) = self.view_indices.get(apos + step) {
                    let e = &self.items[idx];
                    prefetch_ids.insert(e.id);
                    prefetch_entries.push(e);
                }
            }
            for step in 1..=backward {
                if apos >= step {
                    if let Some(&idx) = self.view_indices.get(apos - step) {
                        let e = &self.items[idx];
                        prefetch_ids.insert(e.id);
                        prefetch_entries.push(e);
                    }
                }
            }
        }

        self.decoder.update_viewport(
            gen,
            active_id,
            prefetch_ids,
            visible_thumb_ids.clone(),
            buffer_thumb_ids.clone(),
            self.config.use_disk_thumb_cache,
        );

        if let Some(idx) = active_idx {
            let e = &self.items[idx];
            if !self.full_textures.contains_key(&e.id) && !self.failed_full_ids.contains(&e.id) {
                self.decoder.request(
                    gen,
                    e.id,
                    DecodeKind::Full,
                    Priority::FullCurrent,
                    e.path.clone(),
                    e.file_size,
                    e.modified_secs,
                );
            }
            if !self.thumb_textures.contains_key(&e.id) {
                self.decoder.request(
                    gen,
                    e.id,
                    DecodeKind::Thumb,
                    Priority::VisibleThumb,
                    e.path.clone(),
                    e.file_size,
                    e.modified_secs,
                );
            }
        }

        for e in prefetch_entries {
            if !self.full_textures.contains_key(&e.id) && !self.failed_full_ids.contains(&e.id) {
                self.decoder.request(
                    gen,
                    e.id,
                    DecodeKind::Full,
                    Priority::FullPrefetch,
                    e.path.clone(),
                    e.file_size,
                    e.modified_secs,
                );
            }
        }

        for id in visible_thumb_ids {
            if !self.thumb_textures.contains_key(&id) {
                if let Some(&idx) = self.id_to_index.get(&id) {
                    if let Some(e) = self.items.get(idx) {
                        self.decoder.request(
                            gen,
                            e.id,
                            DecodeKind::Thumb,
                            Priority::VisibleThumb,
                            e.path.clone(),
                            e.file_size,
                            e.modified_secs,
                        );
                    }
                }
            }
        }

        for id in buffer_thumb_ids {
            if !self.thumb_textures.contains_key(&id) {
                if let Some(&idx) = self.id_to_index.get(&id) {
                    if let Some(e) = self.items.get(idx) {
                        self.decoder.request(
                            gen,
                            e.id,
                            DecodeKind::Thumb,
                            Priority::BufferThumb,
                            e.path.clone(),
                            e.file_size,
                            e.modified_secs,
                        );
                    }
                }
            }
        }
    }

    fn draw_modals(&mut self, ctx: &egui::Context) {
        let pal = self.palette();

        // ---- Active File Operation Progress Modal ----
        if let Some(op) = &self.active_op {
            egui::Window::new(&op.title)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    let frac = if op.total > 0 {
                        (op.done as f32) / (op.total as f32)
                    } else {
                        0.0
                    };
                    ui.set_min_width(360.0);
                    ui.label(format!("正在处理: {} / {}", op.done, op.total));
                    ui.add(egui::ProgressBar::new(frac).show_percentage());
                    if !op.current.is_empty() {
                        ui.label(RichText::new(&op.current).size(11.5).color(pal.text_muted));
                    }
                    ui.add_space(6.0);
                    if ui.button("取消操作").clicked() {
                        op.cancel
                            .store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                });
        }

        // ---- Confirm / Export-by-Tags / Rename Dialog ----
        let mut dialog_action: Option<Option<(FileOpKind, Vec<FileOpTarget>)>> = None;
        let mut rename_result: Option<Option<(u64, String, String)>> = None;

        if let Some(dlg) = &mut self.confirm_dialog {
            match dlg {
                ConfirmDialog::Trash { targets } => {
                    egui::Window::new("确认移入回收站")
                        .collapsible(false)
                        .resizable(false)
                        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                        .show(ctx, |ui| {
                            ui.set_min_width(340.0);
                            ui.label(format!(
                                "确定要将选中的 {} 张图片删除到 Windows 回收站吗？",
                                targets.len()
                            ));
                            ui.label(
                                RichText::new("（移入回收站后可随时从系统回收站还原）")
                                    .size(11.5)
                                    .color(pal.text_muted),
                            );
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                if ui.button("确认删除到回收站").clicked()
                                    || ui.input(|i| i.key_pressed(Key::Enter))
                                {
                                    dialog_action =
                                        Some(Some((FileOpKind::Trash, targets.clone())));
                                }
                                if ui.button("取消").clicked()
                                    || ui.input(|i| i.key_pressed(Key::Escape))
                                {
                                    dialog_action = Some(None);
                                }
                            });
                        });
                }
                ConfirmDialog::PermanentDelete { targets } => {
                    egui::Window::new("确认彻底永久删除")
                        .collapsible(false)
                        .resizable(false)
                        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                        .show(ctx, |ui| {
                            ui.set_min_width(360.0);
                            ui.label(
                                RichText::new(format!(
                                    "警告：即将永久删除 {} 张图片，不经过回收站且无法恢复！",
                                    targets.len()
                                ))
                                .strong()
                                .color(pal.danger_text),
                            );
                            if let Some(first) = targets.first() {
                                ui.label(
                                    RichText::new(format!("示例文件: {}", first.file_name))
                                        .size(11.5)
                                        .color(pal.text_muted),
                                );
                            }
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                if ui
                                    .button(
                                        RichText::new("确认彻底删除").color(pal.danger_text),
                                    )
                                    .clicked()
                                {
                                    dialog_action = Some(Some((
                                        FileOpKind::PermanentDelete,
                                        targets.clone(),
                                    )));
                                }
                                if ui.button("取消").clicked()
                                    || ui.input(|i| i.key_pressed(Key::Escape))
                                {
                                    dialog_action = Some(None);
                                }
                            });
                        });
                }
                ConfirmDialog::ExportByTags { targets } => {
                    egui::Window::new("按标签一键分文件夹归类")
                        .collapsible(false)
                        .resizable(false)
                        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                        .show(ctx, |ui| {
                            ui.set_min_width(400.0);
                            ui.label(format!(
                                "将把 {} 张图片按各自的 1~9 标签自动归类到对应子目录（标签自动跟随）。",
                                targets.len()
                            ));
                            ui.label(
                                RichText::new("多标签图片（如同时带 [1] 和 [2]）会自动进入每个对应的标签目录。")
                                    .size(11.5)
                                    .color(pal.text_muted),
                            );
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                if ui.button("选择目录并「复制」归类").clicked() {
                                    let mut picker =
                                        rfd::FileDialog::new().set_title("选择归类根目录（复制）");
                                    if let Some(cur) = &self.current_folder {
                                        picker = picker.set_directory(cur);
                                    }
                                    if let Some(dest) = picker.pick_folder() {
                                        dialog_action = Some(Some((
                                            FileOpKind::ExportByTags {
                                                dest_root: dest,
                                                move_files: false,
                                                tag_names: self.config.tag_names.clone(),
                                            },
                                            targets.clone(),
                                        )));
                                    }
                                }
                                if ui.button("选择目录并「移动」归类").clicked() {
                                    let mut picker =
                                        rfd::FileDialog::new().set_title("选择归类根目录（移动）");
                                    if let Some(cur) = &self.current_folder {
                                        picker = picker.set_directory(cur);
                                    }
                                    if let Some(dest) = picker.pick_folder() {
                                        dialog_action = Some(Some((
                                            FileOpKind::ExportByTags {
                                                dest_root: dest,
                                                move_files: true,
                                                tag_names: self.config.tag_names.clone(),
                                            },
                                            targets.clone(),
                                        )));
                                    }
                                }
                                if ui.button("取消").clicked()
                                    || ui.input(|i| i.key_pressed(Key::Escape))
                                {
                                    dialog_action = Some(None);
                                }
                            });
                        });
                }
                ConfirmDialog::Rename {
                    entry_id,
                    old_name,
                    stem_input,
                    ext_suffix,
                    focus_once,
                } => {
                    egui::Window::new("重命名图片 (F2)")
                        .collapsible(false)
                        .resizable(false)
                        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                        .show(ctx, |ui| {
                            ui.set_min_width(380.0);
                            ui.label(
                                RichText::new(format!("原文件名: {}", old_name))
                                    .size(11.5)
                                    .color(pal.text_muted),
                            );
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                let resp = ui.add_sized(
                                    [296.0, 24.0],
                                    egui::TextEdit::singleline(stem_input),
                                );
                                if *focus_once {
                                    resp.request_focus();
                                    let mut state =
                                        egui::TextEdit::load_state(ctx, resp.id).unwrap_or_default();
                                    let len = stem_input.chars().count();
                                    state.cursor.set_char_range(Some(
                                        egui::text::CCursorRange::two(
                                            egui::text::CCursor::new(0),
                                            egui::text::CCursor::new(len),
                                        ),
                                    ));
                                    state.store(ctx, resp.id);
                                    *focus_once = false;
                                }
                                if !ext_suffix.is_empty() {
                                    egui::Frame::none()
                                        .fill(pal.card_bg)
                                        .stroke(Stroke::new(1.0_f32, pal.border))
                                        .rounding(Rounding::same(4.0))
                                        .inner_margin(egui::Margin::symmetric(8.0, 3.0))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(ext_suffix.as_str())
                                                    .color(pal.text_muted)
                                                    .strong(),
                                            );
                                        });
                                }
                            });
                            ui.label(
                                RichText::new("（已自动锁定扩展名，仅修改文件名主体）")
                                    .size(11.0)
                                    .color(pal.text_muted),
                            );
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                if ui.button("确认重命名").clicked()
                                    || ui.input(|i| i.key_pressed(Key::Enter))
                                {
                                    rename_result = Some(Some((
                                        *entry_id,
                                        stem_input.clone(),
                                        ext_suffix.clone(),
                                    )));
                                }
                                if ui.button("取消").clicked()
                                    || ui.input(|i| i.key_pressed(Key::Escape))
                                {
                                    rename_result = Some(None);
                                }
                            });
                        });
                }
            }
        }
        if let Some(action) = dialog_action {
            self.confirm_dialog = None;
            if let Some((kind, targets)) = action {
                self.flush_tags_now();
                self.active_op = Some(spawn_file_op(kind, targets, ctx.clone()));
            }
        }
        if let Some(res) = rename_result {
            self.confirm_dialog = None;
            if let Some((eid, stem, ext)) = res {
                self.execute_rename(eid, stem, ext);
            }
        }

        // ---- Unified Fixed-Size Settings Modal ("设置": Left Sidebar Menu + Fixed Right Content) ----
        if self.show_settings {
            // Handle active shortcut key capture while on the Shortcuts tab
            if self.settings_tab == SettingsTab::Shortcuts {
                if let Some(slot) = self.capturing_shortcut {
                    let events = ctx.input(|i| i.events.clone());
                    for ev in &events {
                        if let egui::Event::Key {
                            key,
                            pressed: true,
                            repeat: false,
                            modifiers,
                            ..
                        } = ev
                        {
                            if *key == Key::Escape {
                                self.capturing_shortcut = None;
                                self.shortcut_warning = None;
                                break;
                            }
                            if modifiers.ctrl || modifiers.alt || modifiers.command {
                                self.shortcut_warning = Some((
                                    "请直接按单个按键（0~9 或 A~Z），不要带 Ctrl / Alt 组合键".into(),
                                    Instant::now(),
                                ));
                                break;
                            }
                            if let Some(name) = key_to_bind_name(*key) {
                                // Check duplicate conflicts against other tag/clear slots
                                let mut conflict: Option<String> = None;
                                for (i, existing) in self.config.tag_keys.iter().enumerate() {
                                    if slot != ShortcutSlot::Tag(i)
                                        && existing.eq_ignore_ascii_case(name)
                                    {
                                        conflict = Some(format!(
                                            "按键 [{}] 已被「标签 {}」占用，请先修改该标签或选择其他键",
                                            name,
                                            i + 1
                                        ));
                                        break;
                                    }
                                }
                                if conflict.is_none()
                                    && slot != ShortcutSlot::Clear
                                    && self.config.clear_tag_key.eq_ignore_ascii_case(name)
                                {
                                    conflict = Some(format!(
                                        "按键 [{}] 已被「清空标签」占用，请选择其他键",
                                        name
                                    ));
                                }

                                if let Some(msg) = conflict {
                                    self.shortcut_warning = Some((msg, Instant::now()));
                                } else {
                                    match slot {
                                        ShortcutSlot::Tag(idx) => {
                                            self.config.tag_keys[idx] = name.to_string();
                                        }
                                        ShortcutSlot::Clear => {
                                            self.config.clear_tag_key = name.to_string();
                                        }
                                    }
                                    save_config(&self.config);
                                    self.capturing_shortcut = None;
                                    self.shortcut_warning = None;
                                }
                            } else {
                                self.shortcut_warning = Some((
                                    "该键为系统保留操作键，请选择 0~9 或 A~Z 单键".into(),
                                    Instant::now(),
                                ));
                            }
                            break;
                        }
                    }
                }
            } else {
                self.capturing_shortcut = None;
            }

            let mut open = self.show_settings;
            egui::Window::new("设置")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    // Allocate one rock-solid fixed inner canvas (620x450) so the Window title bar
                    // and outer border NEVER shrink, split, or resize across any submenu tab!
                    let (total_rect, _) =
                        ui.allocate_exact_size(Vec2::new(620.0, 450.0), Sense::hover());

                    let sidebar_w = 128.0;
                    let gap = 12.0;
                    let left_rect = Rect::from_min_max(
                        total_rect.min,
                        Pos2::new(total_rect.min.x + sidebar_w, total_rect.max.y),
                    );
                    let right_rect = Rect::from_min_max(
                        Pos2::new(left_rect.max.x + gap, total_rect.min.y),
                        total_rect.max,
                    );

                    // Paint left sidebar card background & border
                    ui.painter().rect(
                        left_rect,
                        Rounding::same(6.0),
                        pal.bg_panel,
                        Stroke::new(1.0_f32, pal.border),
                    );

                    // ---- Left Navigation Sidebar ----
                    let left_inner = left_rect.shrink(6.0);
                    let mut left_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt("settings_nav_sidebar")
                            .max_rect(left_inner)
                            .layout(Layout::top_down(Align::LEFT)),
                    );
                    left_ui.set_clip_rect(left_inner);
                    left_ui.spacing_mut().item_spacing.y = 4.0;
                    let tabs = [
                        (SettingsTab::Tags, "标签设置"),
                        (SettingsTab::Appearance, "外观"),
                        (SettingsTab::Shortcuts, "快捷键"),
                        (SettingsTab::About, "关于"),
                    ];
                    for (tab, title) in tabs {
                        let selected = self.settings_tab == tab;
                        if draw_sidebar_nav_item(&mut left_ui, title, selected, pal) {
                            self.settings_tab = tab;
                            if tab != SettingsTab::Shortcuts {
                                self.capturing_shortcut = None;
                                self.shortcut_warning = None;
                            }
                        }
                    }

                    // ---- Fixed Right Content Area with internal vertical scroll ----
                    let mut right_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt("settings_content_area")
                            .max_rect(right_rect)
                            .layout(Layout::top_down(Align::LEFT)),
                    );
                    right_ui.set_clip_rect(right_rect);
                    egui::ScrollArea::vertical()
                        .id_salt("settings_content_scroll")
                        .auto_shrink([false, false])
                        .show(&mut right_ui, |ui| match self.settings_tab {
                                    SettingsTab::Tags => {
                                        ui.label(
                                            RichText::new("标签名称与存储（本机方式 B）")
                                                .size(14.5)
                                                .strong()
                                                .color(pal.text_primary),
                                        );
                                        ui.label(
                                            RichText::new(
                                                "自定义 1~9 标签名（同步用于下拉筛选、大图角标及按标签归类的子目录名）：",
                                            )
                                            .size(11.5)
                                            .color(pal.text_muted),
                                        );
                                        ui.add_space(6.0);
                                        let mut changed = false;
                                        egui::Grid::new("tag_names_grid")
                                            .num_columns(2)
                                            .spacing([10.0, 5.0])
                                            .show(ui, |ui| {
                                                for i in 0..9 {
                                                    let col = TAG_COLORS[i];
                                                    ui.horizontal(|ui| {
                                                        let (dot_r, _) = ui.allocate_exact_size(
                                                            Vec2::new(10.0, 10.0),
                                                            Sense::hover(),
                                                        );
                                                        ui.painter().circle_filled(
                                                            dot_r.center(),
                                                            4.5,
                                                            col,
                                                        );
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "标签 [{}] :",
                                                                i + 1
                                                            ))
                                                            .color(pal.text_primary),
                                                        );
                                                    });
                                                    if ui
                                                        .add_sized(
                                                            [290.0, 22.0],
                                                            egui::TextEdit::singleline(
                                                                &mut self.config.tag_names[i],
                                                            ),
                                                        )
                                                        .changed()
                                                    {
                                                        changed = true;
                                                    }
                                                    ui.end_row();
                                                }
                                            });
                                        if changed {
                                            save_config(&self.config);
                                        }

                                        ui.add_space(8.0);
                                        ui.separator();
                                        ui.add_space(4.0);
                                        let mut disk_cache = self.config.use_disk_thumb_cache;
                                        if ui
                                            .checkbox(
                                                &mut disk_cache,
                                                RichText::new(
                                                    "启用本机 SSD 缩略图缓存（加速 X:\\ 公盘二次打开）",
                                                )
                                                .color(pal.text_primary),
                                            )
                                            .changed()
                                        {
                                            self.config.use_disk_thumb_cache = disk_cache;
                                            save_config(&self.config);
                                        }

                                        ui.add_space(6.0);
                                        ui.horizontal(|ui| {
                                            if ui.button("导出当前目录标签").clicked() {
                                                if let Some(cur) = &self.current_folder {
                                                    if let Some(dest) = rfd::FileDialog::new()
                                                        .set_title("导出标签 JSON")
                                                        .set_file_name("image_tags.json")
                                                        .save_file()
                                                    {
                                                        let map: HashMap<String, TagMask> = self
                                                            .items
                                                            .iter()
                                                            .filter(|e| e.tags != 0)
                                                            .map(|e| (e.file_name.clone(), e.tags))
                                                            .collect();
                                                        match export_tags_to_file(cur, &dest, &map) {
                                                            Ok(n) => self.set_toast(format!(
                                                                "已导出 {} 条标签记录",
                                                                n
                                                            )),
                                                            Err(e) => self.set_toast(e),
                                                        }
                                                    }
                                                }
                                            }
                                            if ui.button("导入标签 JSON").clicked() {
                                                if let Some(src) = rfd::FileDialog::new()
                                                    .set_title("导入标签 JSON")
                                                    .add_filter("JSON", &["json"])
                                                    .pick_file()
                                                {
                                                    match import_tags_from_file(&src) {
                                                        Ok(map) => {
                                                            let mut matched = 0usize;
                                                            for e in &mut self.items {
                                                                if let Some(&mask) =
                                                                    map.get(&e.file_name)
                                                                {
                                                                    e.tags = mask;
                                                                    matched += 1;
                                                                }
                                                            }
                                                            self.mark_tags_dirty();
                                                            self.rebuild_view(true);
                                                            self.set_toast(format!(
                                                                "已导入并匹配 {} 张图片标签",
                                                                matched
                                                            ));
                                                        }
                                                        Err(e) => self.set_toast(e),
                                                    }
                                                }
                                            }
                                        });

                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            if ui.button("清理本机缩略图缓存").clicked() {
                                                let dir = thumb_cache_dir();
                                                let _ = fs::remove_dir_all(&dir);
                                                self.set_toast("已清空本机缩略图缓存");
                                            }
                                            if ui.button("重置标签名为 1~9").clicked() {
                                                for i in 0..9 {
                                                    self.config.tag_names[i] = (i + 1).to_string();
                                                }
                                                save_config(&self.config);
                                            }
                                        });
                                    }
                                    SettingsTab::Appearance => {
                                        ui.label(
                                            RichText::new("界面外观主题")
                                                .size(14.5)
                                                .strong()
                                                .color(pal.text_primary),
                                        );
                                        ui.label(
                                            RichText::new(
                                                "深色与浅色均采用低眩光护眼灰阶配色（非纯黑、非纯白），长时间看图清洗更柔和。",
                                            )
                                            .size(11.5)
                                            .color(pal.text_muted),
                                        );
                                        ui.add_space(12.0);

                                        let prev = self.config.theme_mode;
                                        for mode in [
                                            ThemeMode::FollowSystem,
                                            ThemeMode::Dark,
                                            ThemeMode::Light,
                                        ] {
                                            ui.radio_value(
                                                &mut self.config.theme_mode,
                                                mode,
                                                RichText::new(mode.label())
                                                    .color(pal.text_primary),
                                            );
                                            ui.add_space(5.0);
                                        }

                                        if self.config.theme_mode != prev {
                                            save_config(&self.config);
                                            let want_dark =
                                                resolve_is_dark(self.config.theme_mode);
                                            self.applied_dark = want_dark;
                                            apply_theme_visuals(ctx, want_dark);
                                        }

                                        ui.add_space(14.0);
                                        ui.separator();
                                        ui.add_space(8.0);
                                        let active_desc = if self.applied_dark {
                                            "当前生效：深色护眼主题（柔暗炭灰 #1A1C21 / #22252B）"
                                        } else {
                                            "当前生效：浅色护眼主题（柔雾灰白 #E3E6EB / #ECEEF2）"
                                        };
                                        ui.label(
                                            RichText::new(active_desc)
                                                .size(12.0)
                                                .color(pal.text_muted),
                                        );
                                    }
                                    SettingsTab::Shortcuts => {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new("打标快捷键（可自定义 1~9 与 0）")
                                                    .size(14.5)
                                                    .strong()
                                                    .color(pal.text_primary),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if ui.small_button("恢复默认 (1~9 / 0)").clicked() {
                                                        self.config.tag_keys = default_tag_keys();
                                                        self.config.clear_tag_key =
                                                            default_clear_tag_key();
                                                        self.capturing_shortcut = None;
                                                        self.shortcut_warning = None;
                                                        save_config(&self.config);
                                                    }
                                                },
                                            );
                                        });
                                        ui.label(
                                            RichText::new(
                                                "点击按键框后直接按键盘录入（支持 0~9、A~Z；数字键同时兼容主键盘和小键盘，Esc 取消）。",
                                            )
                                            .size(11.5)
                                            .color(pal.text_muted),
                                        );
                                        ui.add_space(6.0);

                                        // 2-column compact layout: 5 rows x 2 columns = 9 tags + Clear
                                        egui::Grid::new("custom_tag_keys_grid")
                                            .num_columns(2)
                                            .spacing([18.0, 6.0])
                                            .show(ui, |ui| {
                                                for row in 0..5 {
                                                    // Left column: Tag 1..=5
                                                    let left_idx = row;
                                                    self.draw_shortcut_bind_cell(
                                                        ui,
                                                        ShortcutSlot::Tag(left_idx),
                                                        pal,
                                                    );

                                                    // Right column: Tag 6..=9, then Clear
                                                    if row < 4 {
                                                        let right_idx = row + 5;
                                                        self.draw_shortcut_bind_cell(
                                                            ui,
                                                            ShortcutSlot::Tag(right_idx),
                                                            pal,
                                                        );
                                                    } else {
                                                        self.draw_shortcut_bind_cell(
                                                            ui,
                                                            ShortcutSlot::Clear,
                                                            pal,
                                                        );
                                                    }
                                                    ui.end_row();
                                                }
                                            });

                                        if let Some((warn, at)) = &self.shortcut_warning {
                                            if at.elapsed() < Duration::from_secs(6) {
                                                ui.add_space(4.0);
                                                ui.label(
                                                    RichText::new(warn)
                                                        .size(11.5)
                                                        .color(pal.danger_text),
                                                );
                                            }
                                        }

                                        ui.add_space(10.0);
                                        ui.separator();
                                        ui.add_space(6.0);
                                        ui.label(
                                            RichText::new("固定操作快捷键速查")
                                                .size(13.5)
                                                .strong()
                                                .color(pal.text_primary),
                                        );
                                        ui.add_space(4.0);

                                        let fixed_rows = [
                                            ("← / →", "切换上一张 / 下一张图片"),
                                            ("Shift + ← / →", "连续框选 / 回退多选图片"),
                                            ("Ctrl+左键 / Shift+左键", "单选增减 / 区间连选"),
                                            ("Ctrl+A  /  Esc", "全选当前视图 / 取消多选与剪切"),
                                            ("Ctrl+C / X / V", "复制 / 剪切 / 粘贴（标签自动跟随）"),
                                            ("Ctrl+Z", "撤销上一次打标改动"),
                                            ("F2  /  F5", "重命名（锁定扩展名）/ 刷新目录"),
                                            ("Delete / Shift+Delete", "移入回收站 / 彻底永久删除"),
                                            ("Ctrl+L 或 Alt+D", "聚焦并全选顶部地址栏"),
                                            ("Ctrl+F", "聚焦文件名快速搜索"),
                                            ("滚轮 / 双击 / Space", "缩放预览图 / 复位 100%"),
                                        ];
                                        egui::Grid::new("fixed_shortcuts_grid")
                                            .num_columns(2)
                                            .spacing([14.0, 4.0])
                                            .striped(true)
                                            .show(ui, |ui| {
                                                for (k, desc) in fixed_rows {
                                                    ui.label(
                                                        RichText::new(k)
                                                            .monospace()
                                                            .size(11.5)
                                                            .strong()
                                                            .color(pal.text_primary),
                                                    );
                                                    ui.label(
                                                        RichText::new(desc)
                                                            .size(11.5)
                                                            .color(pal.text_muted),
                                                    );
                                                    ui.end_row();
                                                }
                                            });
                                    }
                                    SettingsTab::About => {
                                        ui.vertical_centered(|ui| {
                                            ui.add_space(8.0);
                                            self.paint_logo(ui, 68.0, pal, false);
                                            ui.add_space(10.0);
                                            ui.label(
                                                RichText::new(APP_NAME)
                                                    .size(20.0)
                                                    .strong()
                                                    .color(pal.text_primary),
                                            );
                                            ui.label(
                                                RichText::new("极速图片打标与数据集清洗工具")
                                                    .size(12.5)
                                                    .color(pal.text_muted),
                                            );
                                            ui.add_space(4.0);
                                            ui.label(
                                                RichText::new(format!(
                                                    "版本 v{}  |  版本日期 {}",
                                                    APP_VERSION, APP_RELEASE_DATE
                                                ))
                                                .size(12.0)
                                                .color(pal.text_muted),
                                            );
                                        });

                                        ui.add_space(14.0);

                                        // Info card
                                        egui::Frame::none()
                                            .fill(pal.bg_panel)
                                            .stroke(Stroke::new(1.0_f32, pal.border))
                                            .rounding(Rounding::same(6.0))
                                            .inner_margin(egui::Margin::symmetric(12.0, 10.0))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                egui::Grid::new("about_info_grid")
                                                    .num_columns(2)
                                                    .spacing([12.0, 8.0])
                                                    .show(ui, |ui| {
                                                        ui.label(
                                                            RichText::new("作者")
                                                                .size(12.5)
                                                                .color(pal.text_muted),
                                                        );
                                                        ui.label(
                                                            RichText::new(APP_AUTHOR)
                                                                .size(12.5)
                                                                .strong()
                                                                .color(pal.text_primary),
                                                        );
                                                        ui.end_row();

                                                        ui.label(
                                                            RichText::new("GitHub 开源地址")
                                                                .size(12.5)
                                                                .color(pal.text_muted),
                                                        );
                                                        ui.horizontal(|ui| {
                                                            ui.hyperlink_to(
                                                                RichText::new(APP_GITHUB_URL)
                                                                    .size(12.0),
                                                                APP_GITHUB_URL,
                                                            );
                                                            if ui.small_button("复制").clicked() {
                                                                ctx.copy_text(
                                                                    APP_GITHUB_URL.to_string(),
                                                                );
                                                                self.set_toast(
                                                                    "已复制 GitHub 开源地址",
                                                                );
                                                            }
                                                        });
                                                        ui.end_row();

                                                        ui.label(
                                                            RichText::new("联系邮箱")
                                                                .size(12.5)
                                                                .color(pal.text_muted),
                                                        );
                                                        ui.horizontal(|ui| {
                                                            ui.label(
                                                                RichText::new(APP_EMAIL)
                                                                    .size(12.5)
                                                                    .color(pal.text_primary),
                                                            );
                                                            if ui.small_button("复制").clicked() {
                                                                ctx.copy_text(
                                                                    APP_EMAIL.to_string(),
                                                                );
                                                                self.set_toast(format!(
                                                                    "已复制邮箱: {}",
                                                                    APP_EMAIL
                                                                ));
                                                            }
                                                        });
                                                        ui.end_row();
                                                    });
                                            });

                                        ui.add_space(10.0);

                                        // Open-source & non-commercial notice box
                                        egui::Frame::none()
                                            .fill(pal.bg_panel)
                                            .stroke(Stroke::new(1.0_f32, pal.border))
                                            .rounding(Rounding::same(6.0))
                                            .inner_margin(egui::Margin::symmetric(12.0, 10.0))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.label(
                                                    RichText::new("开源与免费使用声明")
                                                        .size(12.5)
                                                        .strong()
                                                        .color(pal.text_primary),
                                                );
                                                ui.add_space(4.0);
                                                ui.label(
                                                    RichText::new(
                                                        "本软件为开源免费软件，欢迎学习交流及个人/非商业自由使用；严禁任何形式的二次打包、倒卖或商业售卖行为。",
                                                    )
                                                    .size(12.0)
                                                    .color(pal.text_muted),
                                                );
                                            });
                                    }
                                });
                });
            if !open {
                self.capturing_shortcut = None;
                self.shortcut_warning = None;
            }
            self.show_settings = open;
        }
    }

    fn draw_shortcut_bind_cell(
        &mut self,
        ui: &mut egui::Ui,
        slot: ShortcutSlot,
        pal: ThemePalette,
    ) {
        let is_capturing = self.capturing_shortcut == Some(slot);
        let (label_text, dot_col, current_key) = match slot {
            ShortcutSlot::Tag(idx) => {
                let nm = &self.config.tag_names[idx];
                let lbl = if nm == &(idx + 1).to_string() {
                    format!("标签 {}", idx + 1)
                } else {
                    format!("{}: {}", idx + 1, truncate_chars(nm, 6))
                };
                (lbl, Some(TAG_COLORS[idx]), self.config.tag_keys[idx].clone())
            }
            ShortcutSlot::Clear => (
                "清空标签".to_string(),
                None,
                self.config.clear_tag_key.clone(),
            ),
        };

        ui.horizontal(|ui| {
            ui.set_width(205.0);
            if let Some(col) = dot_col {
                let (dot_r, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), Sense::hover());
                ui.painter().circle_filled(dot_r.center(), 4.5, col);
            } else {
                let (dot_r, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), Sense::hover());
                ui.painter().circle_stroke(
                    dot_r.center(),
                    4.0,
                    Stroke::new(1.2_f32, pal.text_muted),
                );
            }

            ui.label(
                RichText::new(label_text)
                    .size(12.0)
                    .color(pal.text_primary),
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let btn_text = if is_capturing {
                    "请按键...".to_string()
                } else {
                    current_key
                };
                let fill = if is_capturing {
                    pal.accent
                } else {
                    pal.bg_input
                };
                let fg = if is_capturing {
                    badge_fg_color(pal.accent)
                } else {
                    pal.text_primary
                };
                let stroke = if is_capturing {
                    Stroke::new(1.5_f32, pal.accent)
                } else {
                    Stroke::new(1.0_f32, pal.border)
                };
                let resp = ui.add_sized(
                    [68.0, 22.0],
                    egui::Button::new(RichText::new(btn_text).size(12.0).strong().color(fg))
                        .fill(fill)
                        .stroke(stroke)
                        .rounding(Rounding::same(4.0)),
                );
                if resp.clicked() {
                    self.shortcut_warning = None;
                    if is_capturing {
                        self.capturing_shortcut = None;
                    } else {
                        self.capturing_shortcut = Some(slot);
                    }
                }
            });
        });
    }
}

#[derive(Clone, Copy)]
enum ContextAction {
    ClipboardCopy,
    ClipboardCut,
    ClipboardPaste,
    Rename,
    Move,
    Copy,
    ExportByTags,
    Trash,
    PermanentDelete,
    ClearTags,
    OpenInExplorer,
}

impl eframe::App for FastTagApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.sync_theme(ctx);
        self.poll_background(ctx);
        self.handle_dropped_files(ctx);
        self.handle_keyboard(ctx);

        self.draw_top_bar(ctx);
        self.draw_status_bar(ctx);
        self.draw_left_dir_tree(ctx);
        let (vis_ids, buf_ids) = self.draw_bottom_album_panel(ctx);
        self.draw_center_preview(ctx);
        self.draw_modals(ctx);

        self.schedule_decodes(vis_ids, buf_ids);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.flush_tags_now();
        save_config(&self.config);
    }
}

fn resolve_is_dark(mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::FollowSystem => is_windows_dark_theme(),
    }
}

fn badge_fg_color(bg: Color32) -> Color32 {
    let lum = 0.299 * (bg.r() as f32) + 0.587 * (bg.g() as f32) + 0.114 * (bg.b() as f32);
    if lum > 155.0 {
        Color32::from_rgb(18, 20, 24)
    } else {
        Color32::WHITE
    }
}

fn fit_rect_keep_aspect(img_sz: Vec2, bounds: Rect) -> Rect {
    if img_sz.x <= 0.0 || img_sz.y <= 0.0 || bounds.width() <= 0.0 || bounds.height() <= 0.0 {
        return bounds;
    }
    let scale = (bounds.width() / img_sz.x).min(bounds.height() / img_sz.y);
    let sz = img_sz * scale;
    Rect::from_center_size(bounds.center(), sz)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = s.chars().take(keep).collect();
    out.push('…');
    out
}

fn format_bytes(b: u64) -> String {
    if b >= 1024 * 1024 {
        format!("{:.2} MB", (b as f64) / (1024.0 * 1024.0))
    } else if b >= 1024 {
        format!("{:.1} KB", (b as f64) / 1024.0)
    } else {
        format!("{} B", b)
    }
}

fn load_logo_texture(ctx: &egui::Context) -> Option<TextureHandle> {
    let img = image::load_from_memory(LOGO_PNG_BYTES).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let color_img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
    Some(ctx.load_texture("app_logo_256", color_img, TextureOptions::LINEAR))
}

fn draw_sidebar_nav_item(
    ui: &mut egui::Ui,
    title: &str,
    selected: bool,
    pal: ThemePalette,
) -> bool {
    let row_w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(row_w, 28.0), Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, Rounding::same(4.0), pal.tree_selected_bg);
        let bar = Rect::from_min_max(
            Pos2::new(rect.min.x, rect.min.y + 4.0),
            Pos2::new(rect.min.x + 2.0, rect.max.y - 4.0),
        );
        painter.rect_filled(bar, Rounding::same(1.0), pal.tree_indicator);
    } else if resp.hovered() {
        painter.rect_filled(rect, Rounding::same(4.0), pal.tree_hover_bg);
    }
    let text_col = if selected {
        pal.tree_selected_text
    } else {
        pal.text_primary
    };
    painter.text(
        Pos2::new(rect.min.x + 12.0, rect.center().y),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(13.0),
        text_col,
    );
    resp.clicked()
}

fn paint_chevron(painter: &egui::Painter, center: Pos2, expanded: bool, color: Color32) {
    let pts = if expanded {
        vec![
            Pos2::new(center.x - 3.5, center.y - 2.0),
            Pos2::new(center.x + 3.5, center.y - 2.0),
            Pos2::new(center.x, center.y + 2.5),
        ]
    } else {
        vec![
            Pos2::new(center.x - 2.0, center.y - 3.5),
            Pos2::new(center.x + 2.5, center.y),
            Pos2::new(center.x - 2.0, center.y + 3.5),
        ]
    };
    painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn paint_folder_icon(painter: &egui::Painter, rect: Rect, expanded: bool, color: Color32) {
    let tab = Rect::from_min_max(
        Pos2::new(rect.min.x, rect.min.y),
        Pos2::new(rect.min.x + rect.width() * 0.44, rect.min.y + 3.5),
    );
    let body = Rect::from_min_max(
        Pos2::new(rect.min.x, rect.min.y + 2.5),
        Pos2::new(rect.max.x, rect.max.y),
    );
    let fill = if expanded {
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 65)
    } else {
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 30)
    };
    painter.rect_filled(tab, Rounding::same(1.5), color);
    painter.rect(body, Rounding::same(2.0), fill, Stroke::new(1.2_f32, color));
}

fn split_filename_ext(name: &str) -> (String, String) {
    if let Some(dot) = name.rfind('.') {
        if dot > 0 && dot + 1 < name.len() {
            return (name[..dot].to_string(), name[dot..].to_string());
        }
    }
    (name.to_string(), String::new())
}

fn key_to_bind_name(key: Key) -> Option<&'static str> {
    match key {
        Key::Num0 => Some("0"),
        Key::Num1 => Some("1"),
        Key::Num2 => Some("2"),
        Key::Num3 => Some("3"),
        Key::Num4 => Some("4"),
        Key::Num5 => Some("5"),
        Key::Num6 => Some("6"),
        Key::Num7 => Some("7"),
        Key::Num8 => Some("8"),
        Key::Num9 => Some("9"),
        Key::A => Some("A"),
        Key::B => Some("B"),
        Key::C => Some("C"),
        Key::D => Some("D"),
        Key::E => Some("E"),
        Key::F => Some("F"),
        Key::G => Some("G"),
        Key::H => Some("H"),
        Key::I => Some("I"),
        Key::J => Some("J"),
        Key::K => Some("K"),
        Key::L => Some("L"),
        Key::M => Some("M"),
        Key::N => Some("N"),
        Key::O => Some("O"),
        Key::P => Some("P"),
        Key::Q => Some("Q"),
        Key::R => Some("R"),
        Key::S => Some("S"),
        Key::T => Some("T"),
        Key::U => Some("U"),
        Key::V => Some("V"),
        Key::W => Some("W"),
        Key::X => Some("X"),
        Key::Y => Some("Y"),
        Key::Z => Some("Z"),
        _ => None,
    }
}

fn bind_name_to_key(name: &str) -> Option<Key> {
    match name.trim().to_ascii_uppercase().as_str() {
        "0" => Some(Key::Num0),
        "1" => Some(Key::Num1),
        "2" => Some(Key::Num2),
        "3" => Some(Key::Num3),
        "4" => Some(Key::Num4),
        "5" => Some(Key::Num5),
        "6" => Some(Key::Num6),
        "7" => Some(Key::Num7),
        "8" => Some(Key::Num8),
        "9" => Some(Key::Num9),
        "A" => Some(Key::A),
        "B" => Some(Key::B),
        "C" => Some(Key::C),
        "D" => Some(Key::D),
        "E" => Some(Key::E),
        "F" => Some(Key::F),
        "G" => Some(Key::G),
        "H" => Some(Key::H),
        "I" => Some(Key::I),
        "J" => Some(Key::J),
        "K" => Some(Key::K),
        "L" => Some(Key::L),
        "M" => Some(Key::M),
        "N" => Some(Key::N),
        "O" => Some(Key::O),
        "P" => Some(Key::P),
        "Q" => Some(Key::Q),
        "R" => Some(Key::R),
        "S" => Some(Key::S),
        "T" => Some(Key::T),
        "U" => Some(Key::U),
        "V" => Some(Key::V),
        "W" => Some(Key::W),
        "X" => Some(Key::X),
        "Y" => Some(Key::Y),
        "Z" => Some(Key::Z),
        _ => None,
    }
}

fn install_chinese_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\msyhbd.ttc",
    ];
    for p in candidates {
        if let Ok(bytes) = fs::read(p) {
            fonts
                .font_data
                .insert("win_cjk".to_owned(), FontData::from_owned(bytes));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "win_cjk".to_owned());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, "win_cjk".to_owned());
            break;
        }
    }
    // Secondary monochrome symbol fallback (eliminates missing-glyph tofu squares on Windows)
    if let Ok(bytes) = fs::read(r"C:\Windows\Fonts\seguisym.ttf") {
        fonts
            .font_data
            .insert("win_sym".to_owned(), FontData::from_owned(bytes));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .push("win_sym".to_owned());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push("win_sym".to_owned());
    }
    ctx.set_fonts(fonts);
}

fn build_egui_visuals(dark: bool) -> egui::Visuals {
    let pal = if dark {
        ThemePalette::dark()
    } else {
        ThemePalette::light()
    };
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    visuals.window_fill = pal.bg_bar;
    visuals.panel_fill = pal.bg_panel;
    visuals.extreme_bg_color = pal.bg_input;
    visuals.faint_bg_color = pal.card_bg;
    visuals.override_text_color = Some(pal.text_primary);
    visuals.selection.bg_fill = pal.accent;
    visuals.selection.stroke = Stroke::new(1.0_f32, badge_fg_color(pal.accent));

    let control_border = if dark {
        Color32::from_rgb(86, 95, 112)
    } else {
        Color32::from_rgb(174, 183, 198)
    };

    visuals.widgets.noninteractive.bg_fill = pal.card_bg;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.border);

    visuals.widgets.inactive.bg_fill = pal.card_bg;
    visuals.widgets.inactive.weak_bg_fill = pal.card_bg;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, control_border);

    visuals.widgets.hovered.bg_fill = pal.card_hover;
    visuals.widgets.hovered.weak_bg_fill = pal.card_hover;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5_f32, pal.text_primary);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, pal.accent);

    visuals.widgets.active.bg_fill = pal.accent;
    visuals.widgets.active.weak_bg_fill = pal.accent;
    visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, badge_fg_color(pal.accent));

    visuals.window_stroke = Stroke::new(1.0_f32, pal.border);
    visuals
}

fn apply_theme_visuals(ctx: &egui::Context, dark: bool) {
    // Register BOTH slots explicitly AND lock egui's ThemePreference so eframe 0.29 never
    // overrides Dark mode with Light visuals on Frame 1 when Windows OS is in Light mode!
    ctx.set_visuals_of(egui::Theme::Dark, build_egui_visuals(true));
    ctx.set_visuals_of(egui::Theme::Light, build_egui_visuals(false));
    ctx.set_theme(if dark {
        egui::ThemePreference::Dark
    } else {
        egui::ThemePreference::Light
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_split_filename_ext() {
        assert_eq!(
            split_filename_ext("frame_001.jpg"),
            ("frame_001".to_string(), ".jpg".to_string())
        );
        assert_eq!(
            split_filename_ext("a.b.c.png"),
            ("a.b.c".to_string(), ".png".to_string())
        );
        assert_eq!(
            split_filename_ext("noext"),
            ("noext".to_string(), "".to_string())
        );
        assert_eq!(
            split_filename_ext(".hidden"),
            (".hidden".to_string(), "".to_string())
        );
    }

    #[test]
    fn test_shortcut_key_roundtrip() {
        for k in [Key::Num0, Key::Num1, Key::Num9, Key::Q, Key::W, Key::Z] {
            let name = key_to_bind_name(k).expect("bindable");
            assert_eq!(bind_name_to_key(name), Some(k));
        }
        assert_eq!(key_to_bind_name(Key::Delete), None);
        assert_eq!(key_to_bind_name(Key::ArrowRight), None);
        assert_eq!(key_to_bind_name(Key::F2), None);
        assert_eq!(key_to_bind_name(Key::Space), None);
        assert_eq!(bind_name_to_key("q"), Some(Key::Q));
    }
}
