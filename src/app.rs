use crate::clipboard::{get_clipboard_files, is_windows_dark_theme, set_clipboard_files};
use crate::decoder::{DecodeEngine, DecodeKind, Priority};
use crate::dir_tree::{
    branch_node_key, LazyDirTree, TreeNodeIcon, BRANCH_QUICK_ACCESS, BRANCH_THIS_PC,
};
use crate::file_ops::{
    resolve_classify_root, spawn_file_op, ActiveFileOp, ClassifyDestMode, FileOpKind, FileOpTarget,
    FileOpUpdate, CLASSIFY_FOLDER_NAME,
};
use crate::model::{
    apply_tag_exclusive, apply_tag_smart, apply_undo, clear_tags, is_supported_image_ext,
    mask_to_vec, sort_view, tag_bit, FilterMode, FilterState, ImageEntry, SelectionState, SortBy,
    TagMask, TagUndoStep, ALL_TAGS_MASK, TAG_COLORS,
};
use crate::storage::{
    canonicalize_display_path, default_clear_tag_alt_key, default_clear_tag_key, default_tag_keys,
    export_tags_to_file, import_tags_from_file, load_config, load_folder_tags, log_error,
    log_file_path, log_info, log_warn, logs_dir, normalize_folder_key, prune_thumb_cache_async,
    save_config, save_folder_tags, thumb_cache_dir, AppConfig, ThemeMode,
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
    ClearAlt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClassifyLocationMode {
    /// 单选：本目录；多选：独立分类（各选中目录分别新建 ！标签分类）
    IndependentInSource,
    /// 多选专属：合并分类（汇总到所有选中目录的公共父目录下新建 ！标签分类）
    MergeToCommonParent,
    /// 单选/多选：指定目录（在自选目录下新建 ！标签分类；多选时自动合并）
    CustomDir,
}

#[derive(Debug, Clone)]
struct DraggingImagesState {
    ids: Vec<u64>,
}

#[derive(Debug, Clone)]
enum ConfirmDialog {
    Trash {
        targets: Vec<FileOpTarget>,
    },
    PermanentDelete {
        targets: Vec<FileOpTarget>,
    },
    ClassifyByTags {
        move_files: bool,
        loc_mode: ClassifyLocationMode,
        custom_dir: Option<PathBuf>,
        prefix_folder_name: bool,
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
    folders: Vec<PathBuf>,
    items: Vec<ImageEntry>,
    select_path: Option<PathBuf>,
    errors: Vec<String>,
}

pub struct FastTagApp {
    config: AppConfig,
    current_folder: Option<PathBuf>,
    selected_folders: Vec<PathBuf>,
    loaded_folders: Vec<PathBuf>,
    tree_anchor_folder: Option<PathBuf>,
    tree_anchor_bkey: Option<String>,
    dirty_folders: HashMap<String, PathBuf>,
    pending_open_classify: bool,
    last_multi_classify_mode: ClassifyLocationMode,
    last_classify_prefix_folder: bool,
    reload_folders_after_op: bool,
    path_input: String,
    focus_path_bar: bool,
    path_bar_arm_first_click_select: bool,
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

    // Album layout & drag-to-folder state
    last_grid_cols: usize,
    dragging_images: Option<DraggingImagesState>,
    drag_hover_target: Option<PathBuf>,
    drag_expand_hover: Option<(String, Instant)>,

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
            selected_folders: Vec::new(),
            loaded_folders: Vec::new(),
            tree_anchor_folder: None,
            tree_anchor_bkey: None,
            dirty_folders: HashMap::new(),
            pending_open_classify: false,
            last_multi_classify_mode: ClassifyLocationMode::IndependentInSource,
            last_classify_prefix_folder: false,
            reload_folders_after_op: false,
            path_input: String::new(),
            focus_path_bar: false,
            path_bar_arm_first_click_select: false,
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
            last_grid_cols: 1,
            dragging_images: None,
            drag_hover_target: None,
            drag_expand_hover: None,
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
                app.open_single_folder(p, None, true, &cc.egui_ctx);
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
        let s = msg.into();
        if s.contains("失败") || s.contains("错误") || s.contains("无法") || s.contains("不存在") {
            log_warn("ui_toast", &s);
        }
        self.status_toast = Some((s, Instant::now()));
    }

    fn sync_path_input_display(&mut self) {
        if self.selected_folders.len() == 1 {
            self.path_input = self.selected_folders[0].to_string_lossy().to_string();
        } else if self.selected_folders.len() > 1 {
            let names: Vec<String> = self
                .selected_folders
                .iter()
                .map(|p| {
                    p.file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| p.to_string_lossy().to_string())
                })
                .collect();
            self.path_input = format!(
                "[已选 {} 个目录] {}",
                self.selected_folders.len(),
                names.join(" ; ")
            );
        }
    }

    fn open_path_any(&mut self, path: PathBuf, ctx: &egui::Context) {
        let clean = canonicalize_display_path(&path);
        if clean.is_dir() {
            self.open_single_folder(clean, None, true, ctx);
        } else if clean.is_file() {
            let fname = clean
                .file_name()
                .map(|s| s.to_string_lossy().to_string());
            if let Some(parent) = clean.parent() {
                self.open_single_folder(parent.to_path_buf(), fname, true, ctx);
            }
        }
    }

    fn flush_tags_now(&mut self) {
        if !self.tags_dirty || self.scanning {
            return;
        }
        let dirty = std::mem::take(&mut self.dirty_folders);
        let mut grouped: HashMap<String, HashMap<String, TagMask>> = HashMap::new();
        for e in &self.items {
            if e.tags != 0 {
                let key = normalize_folder_key(&e.source_dir);
                if dirty.contains_key(&key) {
                    grouped
                        .entry(key)
                        .or_default()
                        .insert(e.file_name.clone(), e.tags);
                }
            }
        }
        let mut first_err: Option<String> = None;
        for (key, folder_path) in dirty {
            let map = grouped.remove(&key).unwrap_or_default();
            if let Err(e) = save_folder_tags(&folder_path, &map) {
                if first_err.is_none() {
                    first_err = Some(format!("保存标签失败: {e}"));
                }
            }
        }
        if let Some(err) = first_err {
            self.set_toast(err);
        }
        self.tags_dirty = false;
        self.tags_dirty_since = None;
    }

    fn mark_folder_tags_dirty(&mut self, folder: &Path) {
        let clean = canonicalize_display_path(folder);
        let key = normalize_folder_key(&clean);
        self.dirty_folders.insert(key, clean);
        self.tags_dirty = true;
        self.tags_dirty_since = Some(Instant::now());
        self.recompute_tag_counts();
    }

    fn mark_indices_tags_dirty(&mut self, indices: &[usize]) {
        for &i in indices {
            if let Some(entry) = self.items.get(i) {
                let key = normalize_folder_key(&entry.source_dir);
                self.dirty_folders
                    .entry(key)
                    .or_insert_with(|| canonicalize_display_path(&entry.source_dir));
            }
        }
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

    fn open_single_folder(
        &mut self,
        folder: PathBuf,
        select_file: Option<String>,
        scroll_tree: bool,
        ctx: &egui::Context,
    ) {
        let clean = canonicalize_display_path(&folder);
        let select_path = select_file.map(|f| clean.join(f));
        self.open_folders(vec![clean], select_path, scroll_tree, ctx);
    }

    fn open_folders(
        &mut self,
        raw_folders: Vec<PathBuf>,
        select_path: Option<PathBuf>,
        scroll_tree: bool,
        ctx: &egui::Context,
    ) {
        self.flush_tags_now();

        let mut seen = HashSet::new();
        let mut folders = Vec::new();
        for f in raw_folders {
            let clean = canonicalize_display_path(&f);
            if !clean.is_dir() {
                continue;
            }
            let key = normalize_folder_key(&clean);
            if seen.insert(key) {
                folders.push(clean);
            }
        }
        if folders.is_empty() {
            self.set_toast("所选文件夹不存在或无法访问");
            return;
        }

        self.folder_gen = self.folder_gen.wrapping_add(1);
        let gen = self.folder_gen;

        self.selected_folders = folders.clone();
        self.loaded_folders = folders.clone();
        self.current_folder = folders.last().cloned();
        if self.tree_anchor_folder.is_none() {
            self.tree_anchor_folder = self.current_folder.clone();
        }
        self.sync_path_input_display();
        self.config.last_folder = Some(folders[0].to_string_lossy().to_string());
        save_config(&self.config);

        self.items.clear();
        self.id_to_index.clear();
        self.dirty_folders.clear();
        self.tags_dirty = false;
        self.tags_dirty_since = None;
        self.dragging_images = None;
        self.drag_hover_target = None;
        self.drag_expand_hover = None;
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
        if scroll_tree {
            if let Some(primary) = self.current_folder.clone() {
                self.dir_tree.expand_and_scroll_to(&primary, ctx.clone());
            }
        }

        let (tx, rx) = unbounded();
        self.scan_rx = Some(rx);
        let ctx_bg = ctx.clone();

        thread::spawn(move || {
            let mut entries = Vec::new();
            let mut errors = Vec::new();
            let mut next_id: u64 = 1;

            for (folder_order, folder) in folders.iter().enumerate() {
                let saved_tags = load_folder_tags(folder);
                let folder_name = folder
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| folder.to_string_lossy().to_string());

                match fs::read_dir(folder) {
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
                                source_dir: folder.clone(),
                                folder_name: folder_name.clone(),
                                folder_order,
                                file_name,
                                file_name_lower,
                                file_size,
                                modified_secs,
                                tags,
                                dims: None,
                            });
                            next_id += 1;
                        }
                    }
                    Err(e) => errors.push(format!("{}: 无法读取目录: {e}", folder_name)),
                }
            }

            let _ = tx.send(ScanResult {
                gen,
                folders,
                items: entries,
                select_path,
                errors,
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
        if self.selected_folders.len() > 1 {
            self.set_toast("当前多选了多个文件夹，请先在左侧单选一个目标文件夹后再粘贴");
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
        let parent_buf = parent.to_path_buf();
        let new_path = parent_buf.join(&full_new_name);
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
                self.mark_folder_tags_dirty(&parent_buf);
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
                    self.items = res.items;
                    self.loaded_folders = res.folders.clone();
                    self.rebuild_id_index();
                    self.recompute_tag_counts();
                    self.rebuild_view(false);
                    if let Some(target_p) = res.select_path {
                        let target_key = normalize_folder_key(&target_p);
                        if let Some(pos) = self
                            .view_indices
                            .iter()
                            .position(|&i| normalize_folder_key(&self.items[i].path) == target_key)
                        {
                            self.selection
                                .select_single(pos, &self.items, &self.view_indices);
                            self.scroll_to_active = true;
                        }
                    }
                    let err_note = if res.errors.is_empty() {
                        String::new()
                    } else {
                        for err in &res.errors {
                            log_error("scan", err);
                        }
                        format!("（{} 个目录读取失败：{}）", res.errors.len(), res.errors[0])
                    };
                    if res.folders.len() == 1 {
                        let name = res.folders[0]
                            .file_name()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_else(|| res.folders[0].to_string_lossy().to_string());
                        self.set_toast(format!(
                            "已加载 {}（{} 张图片）{}",
                            name,
                            self.items.len(),
                            err_note
                        ));
                    } else {
                        self.set_toast(format!(
                            "已合并加载 {} 个文件夹（共 {} 张图片）{}",
                            res.folders.len(),
                            self.items.len(),
                            err_note
                        ));
                    }
                    if self.pending_open_classify {
                        self.pending_open_classify = false;
                        self.open_classify_dialog();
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
        let mut finished_op: Option<(
            String,
            usize,
            usize,
            Vec<u64>,
            bool,
            Vec<PathBuf>,
            Vec<String>,
            bool,
        )> = None;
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
                        refresh_tree_dirs,
                        errors,
                        cancelled,
                    } => {
                        finished_op = Some((
                            title,
                            succeeded,
                            failed,
                            removed_ids,
                            pasted_into_current,
                            refresh_tree_dirs,
                            errors,
                            cancelled,
                        ));
                    }
                }
            }
        }
        if let Some((
            title,
            succeeded,
            failed,
            removed_ids,
            pasted_into_current,
            refresh_tree_dirs,
            errors,
            cancelled,
        )) = finished_op
        {
            self.active_op = None;
            let should_reload = self.reload_folders_after_op;
            self.reload_folders_after_op = false;
            if failed > 0 {
                for err in &errors {
                    log_error("file_ops_finished", format!("{}: {}", title, err));
                }
            }
            for dir in refresh_tree_dirs {
                let key = normalize_folder_key(&dir);
                if self.dir_tree.children_cache.contains_key(&key)
                    || self.dir_tree.is_any_branch_expanded(&dir)
                {
                    self.dir_tree.invalidate_path(&dir, ctx.clone());
                }
            }
            if !removed_ids.is_empty() {
                let removed_set: HashSet<u64> = removed_ids.into_iter().collect();
                for &rid in &removed_set {
                    self.thumb_textures.remove(&rid);
                    self.full_textures.remove(&rid);
                }
                self.items.retain(|e| !removed_set.contains(&e.id));
                self.rebuild_id_index();
                // Note: `file_ops.rs` already atomically cleaned `src_tag_removals` on disk;
                // avoid redundant immediate double-write that can race corporate EDR file scanners!
                self.recompute_tag_counts();
                if self.tags_dirty {
                    self.flush_tags_now();
                }
                self.rebuild_view(true);
            }
            if (pasted_into_current || should_reload) && succeeded > 0 {
                let reload = self.selected_folders.clone();
                if !reload.is_empty() {
                    self.open_folders(reload, None, false, ctx);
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
            self.mark_indices_tags_dirty(&targets);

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
            self.mark_indices_tags_dirty(&targets);
            self.set_toast(format!("已清空 {} 张图片的标签", n));
            if !matches!(self.filter.mode, FilterMode::All) {
                self.rebuild_view(true);
            }
        }
    }

    fn undo_tag_action(&mut self) {
        if let Some(step) = self.undo_stack.pop() {
            let affected_dirs: Vec<PathBuf> = step
                .changes
                .iter()
                .filter_map(|(id, _)| {
                    self.id_to_index
                        .get(id)
                        .map(|&idx| self.items[idx].source_dir.clone())
                })
                .collect();
            let n = apply_undo(&mut self.items, step);
            for d in affected_dirs {
                self.mark_folder_tags_dirty(&d);
            }
            if !matches!(self.filter.mode, FilterMode::All) {
                self.rebuild_view(true);
            }
            self.set_toast(format!("已撤销 {} 张图片的标签改动", n));
        }
    }

    fn open_classify_dialog(&mut self) {
        self.flush_tags_now();
        if self.scanning {
            self.set_toast("正在扫描文件夹，请稍后再进行标签归类");
            return;
        }
        if self.loaded_folders.is_empty() {
            self.set_toast("请先打开至少一个图片文件夹");
            return;
        }
        let loc_mode = if self.loaded_folders.len() > 1 {
            let preferred = self.last_multi_classify_mode;
            if preferred == ClassifyLocationMode::MergeToCommonParent
                && true_common_parent_dir(&self.loaded_folders).is_none()
            {
                ClassifyLocationMode::IndependentInSource
            } else {
                preferred
            }
        } else {
            ClassifyLocationMode::IndependentInSource
        };
        self.confirm_dialog = Some(ConfirmDialog::ClassifyByTags {
            move_files: true,
            loc_mode,
            custom_dir: None,
            prefix_folder_name: self.last_classify_prefix_folder,
        });
    }

    fn start_move_to_folder(&mut self, dest_dir: PathBuf, targets: Vec<FileOpTarget>, ctx: &egui::Context) {
        if targets.is_empty() || self.active_op.is_some() {
            return;
        }
        self.flush_tags_now();
        let dest_key = normalize_folder_key(&dest_dir);
        self.reload_folders_after_op = self
            .loaded_folders
            .iter()
            .any(|f| normalize_folder_key(f) == dest_key);
        self.active_op = Some(spawn_file_op(
            FileOpKind::MoveTo { dest_dir },
            targets,
            ctx.clone(),
        ));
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
            self.start_move_to_folder(dest, targets, ctx);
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
        let mut backtick_handled = false;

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
                physical_key,
                pressed: true,
                repeat,
                modifiers,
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
                            if self.dragging_images.is_some() {
                                self.dragging_images = None;
                                self.drag_hover_target = None;
                                self.drag_expand_hover = None;
                                continue;
                            }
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
                            let reload = self.selected_folders.clone();
                            if !reload.is_empty() {
                                self.open_folders(reload, None, false, ctx);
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

                // Customizable tagging keys (default 1..=9 & 0 / `~; numbers match both top-row and Numpad!)
                if !ctrl && !alt && !repeat {
                    if *key == Key::Backtick || *physical_key == Some(Key::Backtick) {
                        backtick_handled = true;
                    }
                    let mut handled_tag = false;
                    if key_event_matches_bind(&self.config.clear_tag_key, *key, *physical_key)
                        || key_event_matches_bind(
                            &self.config.clear_tag_key_alt,
                            *key,
                            *physical_key,
                        )
                    {
                        self.clear_tags_action();
                        handled_tag = true;
                    } else {
                        for idx in 0..9 {
                            if key_event_matches_bind(
                                &self.config.tag_keys[idx],
                                *key,
                                *physical_key,
                            ) {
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

        // Chinese IME fallback: pressing the key left of `1` may emit Text("·" / "～") or Ime::Commit
        // without a matching Event::Key::Backtick. Handle it cleanly without double-firing!
        if !backtick_handled
            && !ctx.wants_keyboard_input()
            && !ctx.input(|i| i.modifiers.ctrl || i.modifiers.alt || i.modifiers.command)
        {
            let got_backtick_text = events.iter().any(|ev| match ev {
                egui::Event::Text(s) => matches!(s.as_str(), "`" | "~" | "·" | "～"),
                egui::Event::Ime(egui::ImeEvent::Commit(s)) => {
                    matches!(s.as_str(), "`" | "~" | "·" | "～")
                }
                _ => false,
            });
            if got_backtick_text {
                if key_event_matches_bind(&self.config.clear_tag_key, Key::Backtick, Some(Key::Backtick))
                    || key_event_matches_bind(
                        &self.config.clear_tag_key_alt,
                        Key::Backtick,
                        Some(Key::Backtick),
                    )
                {
                    self.clear_tags_action();
                } else {
                    for idx in 0..9 {
                        if key_event_matches_bind(
                            &self.config.tag_keys[idx],
                            Key::Backtick,
                            Some(Key::Backtick),
                        ) {
                            self.apply_tag_action((idx + 1) as u8);
                            break;
                        }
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
                            self.open_single_folder(dir, None, true, ctx);
                        }
                    }

                    if ui.button("刷新").on_hover_text("刷新当前目录 (F5)").clicked() {
                        let reload = self.selected_folders.clone();
                        if !reload.is_empty() {
                            self.open_folders(reload, None, false, ctx);
                        }
                    }

                    ui.separator();

                    // Path input box: Chrome-style first-click select-all + Enter to jump directly!
                    let search_w = 180.0;
                    let clear_btn_w = if self.filter.search_query.is_empty() {
                        0.0
                    } else {
                        28.0
                    };
                    let path_w = (ui.available_width() - search_w - clear_btn_w - 78.0).max(160.0);
                    let path_bar_id = ui.make_persistent_id("top_address_path_bar");
                    let had_path_focus_before = ctx.memory(|m| m.has_focus(path_bar_id));
                    let resp = ui.add_sized(
                        [path_w, 24.0],
                        egui::TextEdit::singleline(&mut self.path_input)
                            .id(path_bar_id)
                            .hint_text("粘贴文件夹路径（单击自动全选，支持 X:\\ 公盘，Ctrl+L / Alt+D 聚焦），按回车直达..."),
                    );
                    if self.focus_path_bar {
                        resp.request_focus();
                        select_all_text_edit(ctx, path_bar_id, &self.path_input);
                        self.focus_path_bar = false;
                        self.path_bar_arm_first_click_select = false;
                    } else {
                        if !had_path_focus_before && resp.has_focus() {
                            self.path_bar_arm_first_click_select = true;
                        }
                        if self.path_bar_arm_first_click_select {
                            if ctx.is_being_dragged(path_bar_id) {
                                // User dragged on first click to highlight a specific substring (Chrome behavior)
                                self.path_bar_arm_first_click_select = false;
                            } else if resp.clicked() || !ui.input(|i| i.pointer.primary_down()) {
                                // First click completed -> select all text once; second click places caret normally!
                                select_all_text_edit(ctx, path_bar_id, &self.path_input);
                                self.path_bar_arm_first_click_select = false;
                                ctx.request_repaint();
                            }
                        }
                        if !resp.has_focus() {
                            self.path_bar_arm_first_click_select = false;
                        }
                    }
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        let raw = self.path_input.trim().trim_matches('"');
                        if raw.starts_with("[已选 ") {
                            self.sync_path_input_display();
                        } else if !raw.is_empty() {
                            let p = canonicalize_display_path(Path::new(raw));
                            if p.exists() {
                                self.open_path_any(p, ctx);
                            } else {
                                self.set_toast(format!("路径不存在: {}", raw));
                            }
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

                    // Quick Tag Classification works on ALL loaded folders (even if filter view is empty!)
                    let classify_enabled =
                        !self.scanning && self.active_op.is_none() && !self.loaded_folders.is_empty();
                    ui.add_enabled_ui(classify_enabled, |ui| {
                        if ui
                            .button("快速标签归类")
                            .on_hover_text(
                                "新建「！标签分类」文件夹并将所有已打标图片按标签放入（支持多选目录、移动/复制、自选目录）",
                            )
                            .clicked()
                        {
                            self.open_classify_dialog();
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
            self.drag_hover_target = None;
            return;
        }
        let pal = self.palette();
        let selected_keys: HashSet<String> = self
            .selected_folders
            .iter()
            .map(|p| normalize_folder_key(p))
            .collect();
        let primary_key: Option<String> = self
            .current_folder
            .as_deref()
            .map(normalize_folder_key);
        let is_multi = self.selected_folders.len() > 1;
        let mut collapse_to_single = false;
        let is_dragging_imgs = self.dragging_images.is_some();
        let drag_pointer_pos = if is_dragging_imgs {
            ctx.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.hover_pos()))
        } else {
            None
        };
        let mut hovered_drop_node: Option<(&'static str, PathBuf)> = None;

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
                    let header_lbl = if is_multi {
                        RichText::new(format!("文件夹 (已选 {})", self.selected_folders.len()))
                            .strong()
                            .color(pal.accent)
                    } else {
                        RichText::new("文件夹").strong().color(pal.text_primary)
                    };
                    ui.label(header_lbl)
                        .on_hover_text("左键单选目录 | Ctrl+左键增减多选 | Shift+左键区间连选 | 支持从下方拖拽图片到此移动");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button("刷新")
                            .on_hover_text("刷新盘符和当前目录树")
                            .clicked()
                        {
                            self.dir_tree.refresh_drives(ctx.clone());
                            for f in &self.selected_folders {
                                self.dir_tree.invalidate_path(f, ctx.clone());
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
                        if is_multi
                            && ui
                                .small_button("单选")
                                .on_hover_text("恢复为单选主目录")
                                .clicked()
                        {
                            collapse_to_single = true;
                        }
                    });
                });
                ui.separator();

                let scroll_outer_rect = ui.available_rect_before_wrap();
                let mut visible_nodes: Vec<(String, PathBuf)> = Vec::new();
                let mut tree_click: Option<TreeClickEvent> = None;
                let mut tree_ctx: Option<TreeContextAction> = None;
                let mut toggle_expand: Option<(&'static str, PathBuf)> = None;
                let mut toggle_qa_section = false;
                let mut toggle_pc_section = false;
                let mut scrolled_target = false;

                egui::ScrollArea::both()
                    .id_salt("dir_tree_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;

                        // Auto-scroll folder tree when dragging images near top/bottom edge
                        if let Some(p) = drag_pointer_pos {
                            if scroll_outer_rect.contains(p) {
                                let edge = 26.0;
                                if p.y < scroll_outer_rect.min.y + edge {
                                    ui.scroll_with_delta(Vec2::new(0.0, 7.0));
                                    ctx.request_repaint();
                                } else if p.y > scroll_outer_rect.max.y - edge {
                                    ui.scroll_with_delta(Vec2::new(0.0, -7.0));
                                    ctx.request_repaint();
                                }
                            }
                        }

                        // ---- Section 1: 快速访问 (桌面、下载、文档、图片) ----
                        let qa_entries = self.dir_tree.quick_access.clone();
                        if !qa_entries.is_empty() {
                            if draw_tree_section_header(
                                ui,
                                "快速访问",
                                TreeNodeIcon::QuickAccessStar,
                                self.dir_tree.quick_access_expanded,
                                pal,
                            ) {
                                toggle_qa_section = true;
                            }
                            if self.dir_tree.quick_access_expanded {
                                for qa in qa_entries {
                                    self.draw_tree_node(
                                        ui,
                                        BRANCH_QUICK_ACCESS,
                                        &qa.path,
                                        &qa.label,
                                        qa.icon,
                                        1,
                                        pal,
                                        &selected_keys,
                                        primary_key.as_deref(),
                                        is_multi,
                                        drag_pointer_pos,
                                        &mut hovered_drop_node,
                                        &mut visible_nodes,
                                        &mut tree_click,
                                        &mut tree_ctx,
                                        &mut toggle_expand,
                                        &mut scrolled_target,
                                    );
                                }
                            }

                            // Crisp Explorer-style subtle divider between 快速访问 and 此电脑
                            ui.add_space(4.0);
                            let sep_w = ui.available_width().max(80.0);
                            let (sep_rect, _) =
                                ui.allocate_exact_size(Vec2::new(sep_w, 5.0), Sense::hover());
                            ui.painter().line_segment(
                                [
                                    Pos2::new(sep_rect.min.x + 6.0, sep_rect.center().y),
                                    Pos2::new(sep_rect.max.x - 6.0, sep_rect.center().y),
                                ],
                                Stroke::new(1.0_f32, pal.border),
                            );
                            ui.add_space(2.0);
                        }

                        // ---- Section 2: 此电脑 (Windows Shell real volume names & drives) ----
                        if draw_tree_section_header(
                            ui,
                            "此电脑",
                            TreeNodeIcon::ThisPcMonitor,
                            self.dir_tree.this_pc_expanded,
                            pal,
                        ) {
                            toggle_pc_section = true;
                        }
                        if self.dir_tree.this_pc_expanded {
                            if !self.dir_tree.drives_loaded {
                                ui.horizontal(|ui| {
                                    ui.add_space(24.0);
                                    ui.label(
                                        RichText::new("正在检测盘符...")
                                            .size(11.5)
                                            .color(pal.text_muted),
                                    );
                                });
                            } else {
                                let drives = self.dir_tree.drives.clone();
                                for drv in drives {
                                    self.draw_tree_node(
                                        ui,
                                        BRANCH_THIS_PC,
                                        &drv.path,
                                        &drv.label,
                                        TreeNodeIcon::Drive {
                                            is_network: drv.is_network,
                                        },
                                        1,
                                        pal,
                                        &selected_keys,
                                        primary_key.as_deref(),
                                        is_multi,
                                        drag_pointer_pos,
                                        &mut hovered_drop_node,
                                        &mut visible_nodes,
                                        &mut tree_click,
                                        &mut tree_ctx,
                                        &mut toggle_expand,
                                        &mut scrolled_target,
                                    );
                                }
                            }
                        }
                    });

                if toggle_qa_section {
                    self.dir_tree.quick_access_expanded = !self.dir_tree.quick_access_expanded;
                }
                if toggle_pc_section {
                    self.dir_tree.this_pc_expanded = !self.dir_tree.this_pc_expanded;
                }
                if scrolled_target {
                    self.dir_tree.pending_scroll_node_key = None;
                }

                // Hovering over a collapsed folder for 600ms while dragging auto-expands that branch!
                if is_dragging_imgs {
                    if let Some((hov_branch, ref hov_dir)) = hovered_drop_node {
                        let hov_bkey = branch_node_key(hov_branch, hov_dir);
                        if !self.dir_tree.is_branch_expanded(hov_branch, hov_dir) {
                            match &self.drag_expand_hover {
                                Some((k, since)) if k == &hov_bkey => {
                                    if since.elapsed() >= Duration::from_millis(600) {
                                        self.dir_tree
                                            .toggle_branch_expand(hov_branch, hov_dir, ctx.clone());
                                        self.drag_expand_hover = None;
                                    } else {
                                        ctx.request_repaint_after(Duration::from_millis(100));
                                    }
                                }
                                _ => {
                                    self.drag_expand_hover = Some((hov_bkey, Instant::now()));
                                    ctx.request_repaint_after(Duration::from_millis(100));
                                }
                            }
                        } else {
                            self.drag_expand_hover = None;
                        }
                    } else {
                        self.drag_expand_hover = None;
                    }
                } else {
                    self.drag_expand_hover = None;
                }

                if let Some((branch, p)) = toggle_expand {
                    self.dir_tree.toggle_branch_expand(branch, &p, ctx.clone());
                }
                if !is_dragging_imgs {
                    if collapse_to_single {
                        if let Some(primary) = self.current_folder.clone() {
                            self.tree_anchor_folder = Some(primary.clone());
                            self.open_folders(vec![primary], None, false, ctx);
                        }
                    } else if let Some(ev) = tree_click {
                        let clicked = canonicalize_display_path(&ev.path);
                        let clicked_key = normalize_folder_key(&clicked);
                        let clicked_bkey = branch_node_key(ev.branch, &clicked);
                        if ev.shift {
                            let anchor = self
                                .tree_anchor_folder
                                .clone()
                                .or_else(|| self.current_folder.clone())
                                .unwrap_or_else(|| clicked.clone());
                            let anchor_key = normalize_folder_key(&anchor);
                            let pos_a = self
                                .tree_anchor_bkey
                                .as_ref()
                                .and_then(|abk| visible_nodes.iter().position(|(bk, _)| bk == abk))
                                .or_else(|| {
                                    visible_nodes
                                        .iter()
                                        .position(|(_, p)| normalize_folder_key(p) == anchor_key)
                                });
                            let pos_b = visible_nodes
                                .iter()
                                .position(|(bk, _)| bk == &clicked_bkey)
                                .or_else(|| {
                                    visible_nodes
                                        .iter()
                                        .position(|(_, p)| normalize_folder_key(p) == clicked_key)
                                });
                            let range_folders: Vec<PathBuf> = match (pos_a, pos_b) {
                                (Some(a), Some(b)) => {
                                    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                                    visible_nodes[lo..=hi]
                                        .iter()
                                        .map(|(_, p)| p.clone())
                                        .collect()
                                }
                                _ => vec![clicked.clone()],
                            };
                            let mut next = if ev.ctrl {
                                self.selected_folders.clone()
                            } else {
                                Vec::new()
                            };
                            let mut seen: HashSet<String> =
                                next.iter().map(|p| normalize_folder_key(p)).collect();
                            for f in range_folders {
                                let k = normalize_folder_key(&f);
                                if seen.insert(k) {
                                    next.push(f);
                                }
                            }
                            self.tree_anchor_folder = Some(anchor);
                            self.open_folders(next, None, false, ctx);
                        } else if ev.ctrl {
                            let mut next = self.selected_folders.clone();
                            if let Some(pos) =
                                next.iter().position(|p| normalize_folder_key(p) == clicked_key)
                            {
                                if next.len() <= 1 {
                                    self.set_toast("至少保留一个选中的文件夹");
                                } else {
                                    next.remove(pos);
                                    self.tree_anchor_folder = Some(clicked);
                                    self.tree_anchor_bkey = Some(clicked_bkey);
                                    self.open_folders(next, None, false, ctx);
                                }
                            } else {
                                next.push(clicked.clone());
                                self.tree_anchor_folder = Some(clicked);
                                self.tree_anchor_bkey = Some(clicked_bkey);
                                self.open_folders(next, None, false, ctx);
                            }
                        } else {
                            self.tree_anchor_folder = Some(clicked.clone());
                            self.tree_anchor_bkey = Some(clicked_bkey);
                            if !self.dir_tree.is_branch_expanded(ev.branch, &clicked) {
                                self.dir_tree
                                    .toggle_branch_expand(ev.branch, &clicked, ctx.clone());
                            }
                            self.open_folders(vec![clicked], None, false, ctx);
                        }
                    } else if let Some(act) = tree_ctx {
                        match act {
                            TreeContextAction::Classify(p) => {
                                let key = normalize_folder_key(&p);
                                if selected_keys.contains(&key) {
                                    self.open_classify_dialog();
                                } else {
                                    self.tree_anchor_folder = Some(p.clone());
                                    self.pending_open_classify = true;
                                    self.open_folders(vec![p], None, false, ctx);
                                }
                            }
                            TreeContextAction::ToggleSelect(branch, p) => {
                                let clean = canonicalize_display_path(&p);
                                let key = normalize_folder_key(&clean);
                                let bkey = branch_node_key(branch, &clean);
                                let mut next = self.selected_folders.clone();
                                if let Some(pos) =
                                    next.iter().position(|x| normalize_folder_key(x) == key)
                                {
                                    if next.len() <= 1 {
                                        self.set_toast("至少保留一个选中的文件夹");
                                    } else {
                                        next.remove(pos);
                                        self.tree_anchor_folder = Some(clean);
                                        self.tree_anchor_bkey = Some(bkey);
                                        self.open_folders(next, None, false, ctx);
                                    }
                                } else {
                                    next.push(clean.clone());
                                    self.tree_anchor_folder = Some(clean);
                                    self.tree_anchor_bkey = Some(bkey);
                                    self.open_folders(next, None, false, ctx);
                                }
                            }
                            TreeContextAction::OpenInExplorer(p) => {
                                let _ = Command::new("explorer.exe")
                                    .arg(p.to_string_lossy().to_string())
                                    .spawn();
                            }
                        }
                    }
                }
            });

        self.drag_hover_target = hovered_drop_node.map(|(_, p)| p);

        let new_w = resp.response.rect.width();
        if (new_w - self.config.left_panel_width).abs() > 2.0 {
            self.config.left_panel_width = new_w;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_tree_node(
        &self,
        ui: &mut egui::Ui,
        branch: &'static str,
        path: &Path,
        label: &str,
        icon: TreeNodeIcon,
        depth: usize,
        pal: ThemePalette,
        selected_keys: &HashSet<String>,
        primary_key: Option<&str>,
        is_multi: bool,
        drag_pointer_pos: Option<Pos2>,
        hovered_drop_node: &mut Option<(&'static str, PathBuf)>,
        visible_nodes: &mut Vec<(String, PathBuf)>,
        tree_click: &mut Option<TreeClickEvent>,
        tree_ctx: &mut Option<TreeContextAction>,
        toggle_expand: &mut Option<(&'static str, PathBuf)>,
        scrolled_target: &mut bool,
    ) {
        let node_key = normalize_folder_key(path);
        let bkey = branch_node_key(branch, path);
        visible_nodes.push((bkey.clone(), path.to_path_buf()));
        let is_expanded = self.dir_tree.is_branch_expanded(branch, path);
        let is_selected = selected_keys.contains(&node_key);
        let is_primary = primary_key == Some(node_key.as_str());

        let indent = (depth as f32) * 14.0;
        let row_h = 23.0;
        let chevron_w = 16.0;
        let icon_w = 17.0;
        let text_color = if is_selected {
            pal.tree_selected_text
        } else {
            pal.text_primary
        };
        let font_id = FontId::proportional(13.0);
        let galley = ui
            .painter()
            .layout_no_wrap(label.to_string(), font_id, text_color);

        let content_w = 4.0 + indent + chevron_w + 2.0 + icon_w + 6.0 + galley.size().x + 10.0;
        let row_w = ui.available_width().max(content_w);
        let (row_rect, row_resp) =
            ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());

        let visible_row_rect = row_rect.intersect(ui.clip_rect());
        let is_drop_hovered = drag_pointer_pos
            .map(|p| visible_row_rect.is_positive() && visible_row_rect.contains(p))
            .unwrap_or(false);
        if is_drop_hovered {
            *hovered_drop_node = Some((branch, path.to_path_buf()));
        }

        // Separate hit area for the expand/collapse chevron
        let chevron_rect = Rect::from_min_size(
            Pos2::new(row_rect.min.x + 2.0 + indent, row_rect.min.y),
            Vec2::new(chevron_w, row_h),
        );

        // Background highlight + drop target highlight + crisp left vertical indicator bar
        let painter = ui.painter();
        if is_drop_hovered {
            let drop_fill = Color32::from_rgba_unmultiplied(
                pal.accent.r(),
                pal.accent.g(),
                pal.accent.b(),
                70,
            );
            painter.rect(
                row_rect.shrink(0.5),
                Rounding::same(4.0),
                drop_fill,
                Stroke::new(1.8_f32, pal.accent),
            );
        } else if is_selected {
            painter.rect_filled(row_rect, Rounding::same(4.0), pal.tree_selected_bg);
            let bar_w = if is_multi && is_primary { 2.5 } else { 2.0 };
            let bar_col = if is_multi && is_primary {
                pal.accent
            } else {
                pal.tree_indicator
            };
            let bar_rect = Rect::from_min_max(
                Pos2::new(row_rect.min.x, row_rect.min.y + 3.0),
                Pos2::new(row_rect.min.x + bar_w, row_rect.max.y - 3.0),
            );
            painter.rect_filled(bar_rect, Rounding::same(1.0), bar_col);
        } else if row_resp.hovered() && drag_pointer_pos.is_none() {
            painter.rect_filled(row_rect, Rounding::same(4.0), pal.tree_hover_bg);
        }

        // Explorer-style crisp stroke chevron
        let chev_hovered = row_resp
            .hover_pos()
            .map(|p| chevron_rect.contains(p))
            .unwrap_or(false);
        let chev_color = if chev_hovered || is_drop_hovered {
            pal.card_active_ring
        } else if is_selected {
            pal.tree_selected_text
        } else {
            pal.text_muted
        };
        paint_chevron(painter, chevron_rect.center(), is_expanded, chev_color);

        // Explorer-style vector icon (Drive / Desktop / Downloads / Documents / Pictures / Folder)
        let icon_rect = Rect::from_min_size(
            Pos2::new(chevron_rect.max.x + 2.0, row_rect.center().y - 7.0),
            Vec2::new(15.0, 14.0),
        );
        paint_tree_icon(painter, icon_rect, icon, is_expanded, is_selected, pal);

        // Folder / Drive label text
        let text_pos = Pos2::new(
            icon_rect.max.x + 6.0,
            row_rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(text_pos, galley, text_color);

        // Auto-scroll left directory tree directly to the newly opened/pasted folder!
        if self.dir_tree.pending_scroll_node_key.as_deref() == Some(bkey.as_str()) {
            row_resp.scroll_to_me(Some(Align::Center));
            *scrolled_target = true;
        }

        if drag_pointer_pos.is_none() && row_resp.clicked() {
            let clicked_chevron = row_resp
                .interact_pointer_pos()
                .map(|p| chevron_rect.expand2(Vec2::new(2.0, 0.0)).contains(p))
                .unwrap_or(false);
            if clicked_chevron {
                *toggle_expand = Some((branch, path.to_path_buf()));
            } else {
                let (ctrl, shift) =
                    ui.input(|i| (i.modifiers.ctrl || i.modifiers.command, i.modifiers.shift));
                *tree_click = Some(TreeClickEvent {
                    branch,
                    path: path.to_path_buf(),
                    ctrl,
                    shift,
                });
            }
        }

        if drag_pointer_pos.is_none() {
            row_resp.context_menu(|ui| {
                let classify_lbl = if is_selected && is_multi {
                    format!("快速标签归类 (已选 {} 个目录)...", selected_keys.len())
                } else {
                    "快速标签归类...".to_string()
                };
                if ui.button(classify_lbl).clicked() {
                    *tree_ctx = Some(TreeContextAction::Classify(path.to_path_buf()));
                    ui.close_menu();
                }
                let toggle_lbl = if is_selected {
                    "从多选中移除 (Ctrl+左键)"
                } else {
                    "增选此目录 (Ctrl+左键)"
                };
                if ui.button(toggle_lbl).clicked() {
                    *tree_ctx = Some(TreeContextAction::ToggleSelect(branch, path.to_path_buf()));
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("在资源管理器中打开").clicked() {
                    *tree_ctx = Some(TreeContextAction::OpenInExplorer(path.to_path_buf()));
                    ui.close_menu();
                }
            });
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
                        branch,
                        child,
                        &cname,
                        TreeNodeIcon::Folder,
                        depth + 1,
                        pal,
                        selected_keys,
                        primary_key,
                        is_multi,
                        drag_pointer_pos,
                        hovered_drop_node,
                        visible_nodes,
                        tree_click,
                        tree_ctx,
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
                    let clear_hint = format!(
                        "{}/{}",
                        format_key_cap(&self.config.clear_tag_key),
                        format_key_cap(&self.config.clear_tag_key_alt)
                    );
                    let multi_dir_count = self.loaded_folders.len();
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
                            let name_display = if multi_dir_count > 1 {
                                format!("[{}] {}", e.folder_name, e.file_name)
                            } else {
                                e.file_name.clone()
                            };
                            format!(
                                "[{}]  {}  |  {}  |  {}  |  已选中: {} 张",
                                pos_str, name_display, dim_str, sz_str, sel_n
                            )
                        })
                        .unwrap_or_else(|| {
                            if self.scanning {
                                "正在扫描目录...".into()
                            } else {
                                let dir_prefix = if multi_dir_count > 1 {
                                    format!("已选 {} 个目录 | ", multi_dir_count)
                                } else {
                                    String::new()
                                };
                                format!(
                                    "{}共 {} 张 | 筛选 {} 张 | 1~9打标  {}清标  Shift+→连选  Ctrl+C/X/V  F2重命名  Del回收站",
                                    dir_prefix,
                                    self.items.len(),
                                    self.view_indices.len(),
                                    clear_hint
                                )
                            }
                        });

                    ui.label(RichText::new(active_info).size(12.0).color(pal.text_primary));

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let is_multi_row = self.config.album_multi_row;
                        if is_multi_row {
                            let prev_sz = self.config.thumb_size;
                            ui.add(
                                egui::Slider::new(&mut self.config.thumb_size, 64.0..=260.0)
                                    .show_value(false)
                                    .text(""),
                            )
                            .on_hover_text("调整多行模式缩略图尺寸（也可在列表上按住 Ctrl + 滚轮缩放）");
                            ui.label(
                                RichText::new(format!("缩略图 {:.0}px", self.config.thumb_size))
                                    .size(11.5)
                                    .color(pal.text_muted),
                            );
                            if (self.config.thumb_size - prev_sz).abs() > 0.5 {
                                save_config(&self.config);
                            }
                        } else {
                            ui.label(
                                RichText::new("拉高列表可放大缩略图")
                                    .size(11.0)
                                    .color(pal.text_muted),
                            );
                        }

                        ui.separator();

                        // Explicit two-mode selector: 单行模式 (default) vs 多行模式
                        let multi_btn_fill = if is_multi_row { pal.accent } else { pal.card_bg };
                        let multi_btn_fg = if is_multi_row {
                            badge_fg_color(pal.accent)
                        } else {
                            pal.text_primary
                        };
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("多行模式").size(11.5).color(multi_btn_fg),
                                )
                                .fill(multi_btn_fill)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .rounding(Rounding::same(4.0)),
                            )
                            .on_hover_text("文件管理器式多行网格模式（支持 ↑/↓/←/→ 与 Ctrl+滚轮缩放）")
                            .clicked()
                            && !is_multi_row
                        {
                            self.config.album_multi_row = true;
                            save_config(&self.config);
                            self.scroll_to_active = true;
                        }

                        let single_btn_fill = if !is_multi_row { pal.accent } else { pal.card_bg };
                        let single_btn_fg = if !is_multi_row {
                            badge_fg_color(pal.accent)
                        } else {
                            pal.text_primary
                        };
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("单行模式").size(11.5).color(single_btn_fg),
                                )
                                .fill(single_btn_fill)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .rounding(Rounding::same(4.0)),
                            )
                            .on_hover_text("单行横向胶片条模式（始终保持单行，往上拉高自动放大图片，绝不换行）")
                            .clicked()
                            && is_multi_row
                        {
                            self.config.album_multi_row = false;
                            save_config(&self.config);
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
        let max_bottom_h = (screen_h - 140.0).max(220.0);
        let use_grid = self.config.album_multi_row;

        let mut pending_click: Option<(usize, bool, bool)> = None;
        let mut pending_drag_start: Option<usize> = None;
        let mut pending_context_action: Option<(usize, ContextAction)> = None;

        let (panel_id, default_h, min_h) = if use_grid {
            ("album_panel_grid", self.config.grid_panel_height, 150.0)
        } else {
            ("album_panel_single", self.config.bottom_panel_height, 118.0)
        };

        let panel_resp = egui::TopBottomPanel::bottom(panel_id)
            .resizable(true)
            .default_height(default_h)
            .height_range(min_h..=max_bottom_h)
            .frame(
                egui::Frame::none()
                    .fill(pal.bg_panel)
                    .inner_margin(egui::Margin::symmetric(6.0, 6.0))
                    .stroke(Stroke::new(1.0_f32, pal.border)),
            )
            .show(ctx, |ui| {
                if use_grid && ui.rect_contains_pointer(ui.max_rect()) {
                    let (ctrl, scroll_y) = ctx.input(|i| {
                        (i.modifiers.ctrl || i.modifiers.command, i.smooth_scroll_delta.y)
                    });
                    if ctrl && scroll_y.abs() > 0.1 {
                        self.config.thumb_size =
                            (self.config.thumb_size + scroll_y * 0.25).clamp(64.0, 260.0);
                    }
                }

                // Configure a dedicated, ALWAYS-VISIBLE, non-floating, high-contrast scrollbar
                // with its own reserved space so it NEVER floats over or obscures images or filenames!
                {
                    let style = ui.style_mut();
                    style.spacing.scroll.floating = false;
                    style.spacing.scroll.bar_width = 12.0;
                    style.spacing.scroll.handle_min_length = 36.0;
                    style.spacing.scroll.bar_inner_margin = 6.0;
                    style.spacing.scroll.bar_outer_margin = 2.0;
                    style.spacing.scroll.foreground_color = false;
                    style.spacing.scroll.dormant_background_opacity = 1.0;
                    style.spacing.scroll.active_background_opacity = 1.0;
                    style.spacing.scroll.interact_background_opacity = 1.0;
                    style.spacing.scroll.dormant_handle_opacity = 1.0;
                    style.spacing.scroll.active_handle_opacity = 1.0;
                    style.spacing.scroll.interact_handle_opacity = 1.0;

                    if pal.is_dark {
                        style.visuals.extreme_bg_color = Color32::from_rgb(19, 21, 26);
                        style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(104, 120, 148);
                        style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(86, 158, 238);
                        style.visuals.widgets.active.bg_fill = pal.card_active_ring;
                    } else {
                        style.visuals.extreme_bg_color = Color32::from_rgb(202, 208, 218);
                        style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(118, 132, 154);
                        style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(56, 130, 216);
                        style.visuals.widgets.active.bg_fill = pal.card_active_ring;
                    }
                    style.visuals.widgets.inactive.rounding = Rounding::same(6.0);
                    style.visuals.widgets.hovered.rounding = Rounding::same(6.0);
                    style.visuals.widgets.active.rounding = Rounding::same(6.0);
                }

                let bar_reserved = ui.spacing().scroll.allocated_width();
                let gap = 6.0;
                let avail = ui.available_size();
                let view_len = self.view_indices.len();
                let active_pos = self.selection.active_pos;

                if !use_grid {
                    // ---- STRICT SINGLE-ROW MODE ----
                    // Forever 1 row! Pulling the panel taller automatically scales card_h & card_w up,
                    // while `bar_reserved` (20px) is strictly reserved below for the dedicated scrollbar!
                    self.last_grid_cols = 1;
                    let inner_lane_h = (avail.y - bar_reserved).max(62.0);
                    let card_h = (inner_lane_h - 4.0).clamp(60.0, 480.0);
                    let single_thumb_px = ((card_h - 30.0) / 0.78).clamp(44.0, 560.0);
                    let card_w = single_thumb_px + 12.0;
                    let stride = card_w + gap;
                    let total_w = if view_len == 0 {
                        avail.x.max(100.0)
                    } else {
                        ((view_len as f32) * stride + gap).max(avail.x)
                    };

                    let mut wheel_dx = 0.0f32;
                    if view_len > 0 && ui.rect_contains_pointer(ui.max_rect()) {
                        let (ctrl, dy) = ctx.input(|i| {
                            (i.modifiers.ctrl || i.modifiers.command, i.smooth_scroll_delta.y)
                        });
                        if !ctrl && dy.abs() > 0.1 {
                            wheel_dx = -dy * 1.8;
                        }
                    }

                    let mut scroll_area = egui::ScrollArea::horizontal()
                        .id_salt("filmstrip_scroll")
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                        )
                        .drag_to_scroll(false)
                        .auto_shrink([false, false]);

                    if self.scroll_to_active && view_len > 0 {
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
                        let lane_h = viewport.height().max(card_h);
                        if view_len == 0 {
                            let (empty_rect, _) =
                                ui.allocate_exact_size(Vec2::new(total_w, lane_h), Sense::hover());
                            let msg = if self.scanning {
                                "正在高速加载图片列表..."
                            } else if self.current_folder.is_none() {
                                "请点击左上角「打开目录」、点击左侧文件夹，或直接拖入图片文件夹"
                            } else {
                                "当前筛选条件下没有图片"
                            };
                            ui.painter().text(
                                empty_rect.center(),
                                Align2::CENTER_CENTER,
                                msg,
                                FontId::proportional(13.0),
                                pal.text_muted,
                            );
                            return;
                        }

                        if wheel_dx.abs() > 0.1 {
                            ui.scroll_with_delta(Vec2::new(-wheel_dx, 0.0));
                            viewport.min.x = (viewport.min.x + wheel_dx).max(0.0);
                        }
                        self.filmstrip_scroll_x = viewport.min.x;
                        let (full_rect, _) =
                            ui.allocate_exact_size(Vec2::new(total_w, lane_h), Sense::hover());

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

                        let top_y = full_rect.min.y + ((lane_h - card_h) * 0.5).max(0.0);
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
                                &mut pending_drag_start,
                                &mut pending_context_action,
                            );
                        }
                    });
                } else {
                    // ---- STRICT MULTI-ROW (EXPLORER GRID) MODE ----
                    let thumb_px = self.config.thumb_size;
                    let card_w = thumb_px + 12.0;
                    let card_h = thumb_px * 0.78 + 30.0;
                    let stride_x = card_w + gap;
                    let stride_y = card_h + gap;
                    let grid_lane_w = (avail.x - bar_reserved).max(stride_x);
                    let cols = ((grid_lane_w - gap) / stride_x).floor().max(1.0) as usize;
                    self.last_grid_cols = cols;
                    let total_rows = if view_len == 0 {
                        1
                    } else {
                        (view_len + cols - 1) / cols
                    };
                    let total_h = if view_len == 0 {
                        avail.y.max(80.0)
                    } else {
                        ((total_rows as f32) * stride_y + gap).max(avail.y)
                    };

                    let mut scroll_area = egui::ScrollArea::vertical()
                        .id_salt("grid_scroll")
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                        )
                        .drag_to_scroll(false)
                        .auto_shrink([false, false]);

                    if self.scroll_to_active && view_len > 0 {
                        if let Some(apos) = active_pos {
                            let row = apos / cols;
                            let target_y = ((row as f32) * stride_y - avail.y * 0.35)
                                .clamp(0.0, (total_h - avail.y).max(0.0));
                            scroll_area = scroll_area.vertical_scroll_offset(target_y);
                            self.scroll_to_active = false;
                        }
                    }

                    scroll_area.show_viewport(ui, |ui, viewport| {
                        let lane_w = viewport.width().max(stride_x);
                        if view_len == 0 {
                            let (empty_rect, _) =
                                ui.allocate_exact_size(Vec2::new(lane_w, total_h), Sense::hover());
                            let msg = if self.scanning {
                                "正在高速加载图片列表..."
                            } else if self.current_folder.is_none() {
                                "请点击左上角「打开目录」、点击左侧文件夹，或直接拖入图片文件夹"
                            } else {
                                "当前筛选条件下没有图片"
                            };
                            ui.painter().text(
                                empty_rect.center(),
                                Align2::CENTER_CENTER,
                                msg,
                                FontId::proportional(13.0),
                                pal.text_muted,
                            );
                            return;
                        }

                        let (full_rect, _) = ui.allocate_exact_size(
                            Vec2::new(lane_w, total_h),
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
                                &mut pending_drag_start,
                                &mut pending_context_action,
                            );
                        }
                    });
                }
            });

        let new_h = panel_resp.response.rect.height();
        if use_grid {
            if (new_h - self.config.grid_panel_height).abs() > 2.0 {
                self.config.grid_panel_height = new_h;
            }
        } else if (new_h - self.config.bottom_panel_height).abs() > 2.0 {
            self.config.bottom_panel_height = new_h;
        }

        if let Some(drag_pos) = pending_drag_start {
            if self.active_op.is_none() && drag_pos < self.view_indices.len() {
                let item_idx = self.view_indices[drag_pos];
                let clicked_id = self.items[item_idx].id;
                if !self.selection.selected_ids.contains(&clicked_id) {
                    self.selection
                        .select_single(drag_pos, &self.items, &self.view_indices);
                }
                let ids: Vec<u64> = self
                    .selection
                    .selected_item_indices(&self.items, &self.view_indices)
                    .into_iter()
                    .map(|i| self.items[i].id)
                    .collect();
                if !ids.is_empty() {
                    self.dragging_images = Some(DraggingImagesState { ids });
                }
            }
        } else if let Some((pos, ctrl, shift)) = pending_click {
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
                ContextAction::ClassifyByTags => self.open_classify_dialog(),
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
        pending_drag_start: &mut Option<usize>,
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
            Sense::click_and_drag(),
        );

        if resp.drag_started_by(egui::PointerButton::Primary) {
            *pending_drag_start = Some(view_pos);
        } else if resp.clicked() {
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
            let clear_key_disp = format!(
                "{} / {}",
                format_key_cap(&self.config.clear_tag_key),
                format_key_cap(&self.config.clear_tag_key_alt)
            );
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
            if ui.button("快速标签归类...").clicked() {
                *pending_ctx = Some((view_pos, ContextAction::ClassifyByTags));
                ui.close_menu();
            }
            ui.separator();
            if ui.button("重命名 (F2)").clicked() {
                *pending_ctx = Some((view_pos, ContextAction::Rename));
                ui.close_menu();
            }
            if ui.button(format!("清除标签 ({})", clear_key_disp)).clicked() {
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

        // Top-left folder name badge when multiple folders are selected
        let multi_folders = self.loaded_folders.len() > 1;
        if multi_folders {
            let badge_x = if is_cut {
                img_box.min.x + 36.0
            } else {
                img_box.min.x + 3.0
            };
            let max_w = (img_box.max.x - badge_x - 24.0).max(0.0);
            if max_w >= 28.0 {
                let short_dir = truncate_chars(&entry.folder_name, 10);
                let galley = painter.layout_no_wrap(
                    short_dir,
                    FontId::proportional(10.0),
                    Color32::from_rgb(240, 244, 250),
                );
                let bw = (galley.size().x + 8.0).min(max_w);
                let brect = Rect::from_min_size(
                    Pos2::new(badge_x, img_box.min.y + 3.0),
                    Vec2::new(bw, 16.0),
                );
                painter.rect_filled(
                    brect,
                    Rounding::same(3.0),
                    Color32::from_rgba_unmultiplied(24, 28, 36, 195),
                );
                painter.with_clip_rect(brect.shrink2(Vec2::new(2.0, 0.0))).galley(
                    Pos2::new(brect.min.x + 4.0, brect.center().y - galley.size().y * 0.5),
                    galley,
                    Color32::from_rgb(240, 244, 250),
                );
            }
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
            let tip = if multi_folders {
                format!(
                    "{}\n目录: {}\n大小: {}\n标签: {}",
                    entry.file_name,
                    entry.source_dir.display(),
                    format_bytes(entry.file_size),
                    tags_str
                )
            } else {
                format!(
                    "{}\n大小: {}\n标签: {}",
                    entry.file_name,
                    format_bytes(entry.file_size),
                    tags_str
                )
            };
            resp.on_hover_text(tip);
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

        // ---- Confirm / Quick-Tag-Classify / Rename Dialog ----
        let classify_snapshot = if matches!(
            self.confirm_dialog,
            Some(ConfirmDialog::ClassifyByTags { .. })
        ) {
            let mut per_tag = [0usize; 9];
            let mut tagged_total = 0usize;
            for e in &self.items {
                if (e.tags & ALL_TAGS_MASK) != 0 {
                    tagged_total += 1;
                    for t in 0..9 {
                        if (e.tags & (1u16 << t)) != 0 {
                            per_tag[t] += 1;
                        }
                    }
                }
            }
            let untagged_total = self.items.len().saturating_sub(tagged_total);
            Some((per_tag, tagged_total, untagged_total))
        } else {
            None
        };

        let mut dialog_action: Option<Option<(FileOpKind, Vec<FileOpTarget>)>> = None;
        let mut rename_result: Option<Option<(u64, String, String)>> = None;
        let mut trigger_classify_start: Option<(
            bool,
            ClassifyLocationMode,
            Option<PathBuf>,
            bool,
        )> = None;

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
                ConfirmDialog::ClassifyByTags {
                    move_files,
                    loc_mode,
                    custom_dir,
                    prefix_folder_name,
                } => {
                    let (per_tag, tagged_total, untagged_total) =
                        classify_snapshot.unwrap_or(([0; 9], 0, 0));
                    let folder_count = self.loaded_folders.len();
                    let common_parent = true_common_parent_dir(&self.loaded_folders);
                    let pick_seed = common_parent
                        .clone()
                        .or_else(|| self.current_folder.clone());

                    egui::Window::new(format!("快速标签归类（{}）", CLASSIFY_FOLDER_NAME))
                        .collapsible(false)
                        .resizable(false)
                        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                        .show(ctx, |ui| {
                            ui.set_min_width(485.0);
                            ui.set_max_width(545.0);

                            // Source summary
                            let src_summary = if folder_count == 1 {
                                format!("来源目录: {}", self.loaded_folders[0].display())
                            } else {
                                let names: Vec<String> = self
                                    .loaded_folders
                                    .iter()
                                    .take(4)
                                    .map(|p| {
                                        p.file_name()
                                            .map(|s| s.to_string_lossy().to_string())
                                            .unwrap_or_else(|| p.to_string_lossy().to_string())
                                    })
                                    .collect();
                                let suffix = if folder_count > 4 { " 等" } else { "" };
                                format!(
                                    "来源目录: 已多选 {} 个文件夹（{}{}）",
                                    folder_count,
                                    names.join("、"),
                                    suffix
                                )
                            };
                            ui.label(RichText::new(src_summary).size(12.0).color(pal.text_primary));
                            ui.add_space(4.0);

                            // Tagged image breakdown
                            if tagged_total > 0 {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(10.0, 4.0);
                                    for t in 0..9 {
                                        if per_tag[t] == 0 {
                                            continue;
                                        }
                                        let col = TAG_COLORS[t];
                                        let nm = &self.config.tag_names[t];
                                        let lbl = if nm == &(t + 1).to_string() {
                                            format!("标签{}: {}张", t + 1, per_tag[t])
                                        } else {
                                            format!(
                                                "{}:{}: {}张",
                                                t + 1,
                                                truncate_chars(nm, 6),
                                                per_tag[t]
                                            )
                                        };
                                        ui.horizontal(|ui| {
                                            let (dot_r, _) = ui.allocate_exact_size(
                                                Vec2::new(9.0, 9.0),
                                                Sense::hover(),
                                            );
                                            ui.painter().circle_filled(dot_r.center(), 4.0, col);
                                            ui.label(
                                                RichText::new(lbl)
                                                    .size(11.5)
                                                    .color(pal.text_primary),
                                            );
                                        });
                                    }
                                });
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(format!(
                                        "共 {} 张已打标图片将被归类（其余 {} 张未打标图片保持原位不动）。",
                                        tagged_total, untagged_total
                                    ))
                                    .size(11.5)
                                    .color(pal.text_muted),
                                );
                            } else {
                                ui.label(
                                    RichText::new(format!(
                                        "提示：当前暂无已打标图片；点击开始仍会为您创建「{}」空目录。",
                                        CLASSIFY_FOLDER_NAME
                                    ))
                                    .size(11.5)
                                    .color(pal.text_muted),
                                );
                            }

                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(4.0);

                            // Action mode (default: Move)
                            ui.label(
                                RichText::new("归类方式：")
                                    .strong()
                                    .size(12.5)
                                    .color(pal.text_primary),
                            );
                            ui.horizontal(|ui| {
                                ui.radio_value(
                                    move_files,
                                    true,
                                    RichText::new("移动图片（默认，移入分类目录）")
                                        .color(pal.text_primary),
                                );
                                ui.radio_value(
                                    move_files,
                                    false,
                                    RichText::new("复制图片（保留原目录文件）")
                                        .color(pal.text_primary),
                                );
                            });
                            if *move_files {
                                ui.label(
                                    RichText::new(
                                        "多标签图片会复制到其余标签目录，并移动到首个标签目录（标签自动跟随）。",
                                    )
                                    .size(11.0)
                                    .color(pal.text_muted),
                                );
                            }

                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(4.0);

                            // Destination mode: Independent vs Merged (for multi-folder) + Custom Dir
                            ui.label(
                                RichText::new(format!(
                                    "存放模式（无论哪种都会自动新建「{}」）：",
                                    CLASSIFY_FOLDER_NAME
                                ))
                                .strong()
                                .size(12.5)
                                .color(pal.text_primary),
                            );

                            if folder_count <= 1 {
                                ui.radio_value(
                                    loc_mode,
                                    ClassifyLocationMode::IndependentInSource,
                                    RichText::new(format!(
                                        "在本目录下新建「{}」（默认）",
                                        CLASSIFY_FOLDER_NAME
                                    ))
                                    .color(pal.text_primary),
                                );
                                if *loc_mode == ClassifyLocationMode::IndependentInSource {
                                    ui.label(
                                        RichText::new(format!(
                                            "    → {}\\<标签子目录>",
                                            resolve_classify_root(&self.loaded_folders[0]).display()
                                        ))
                                        .size(11.0)
                                        .color(pal.text_muted),
                                    );
                                }

                                ui.add_space(2.0);
                                let custom_changed = ui
                                    .radio_value(
                                        loc_mode,
                                        ClassifyLocationMode::CustomDir,
                                        RichText::new(format!(
                                            "自定义选择目录（自动新建「{}」并放入）",
                                            CLASSIFY_FOLDER_NAME
                                        ))
                                        .color(pal.text_primary),
                                    )
                                    .changed();
                                if custom_changed
                                    && *loc_mode == ClassifyLocationMode::CustomDir
                                    && custom_dir.is_none()
                                {
                                    let mut picker = rfd::FileDialog::new().set_title(format!(
                                        "选择分类存放目录（将自动创建 {}）",
                                        CLASSIFY_FOLDER_NAME
                                    ));
                                    if let Some(seed) = &pick_seed {
                                        picker = picker.set_directory(seed);
                                    }
                                    if let Some(picked) = picker.pick_folder() {
                                        *custom_dir = Some(picked);
                                    }
                                }
                            } else {
                                // Multi-folder: 1) 独立分类  2) 合并分类(上级公共目录)  3) 合并分类(指定目录)
                                ui.radio_value(
                                    loc_mode,
                                    ClassifyLocationMode::IndependentInSource,
                                    RichText::new(format!(
                                        "独立分类：在各选中文件夹下分别新建「{}」",
                                        CLASSIFY_FOLDER_NAME
                                    ))
                                    .color(pal.text_primary),
                                );
                                if *loc_mode == ClassifyLocationMode::IndependentInSource {
                                    ui.label(
                                        RichText::new(format!(
                                            "    → <各选中目录>\\{}\\<标签子目录>（每个文件夹各自分开存放）",
                                            CLASSIFY_FOLDER_NAME
                                        ))
                                        .size(11.0)
                                        .color(pal.text_muted),
                                    );
                                }

                                ui.add_space(3.0);
                                if let Some(ref cp) = common_parent {
                                    ui.radio_value(
                                        loc_mode,
                                        ClassifyLocationMode::MergeToCommonParent,
                                        RichText::new(format!(
                                            "合并分类（上级公共目录）：统一汇总新建「{}」",
                                            CLASSIFY_FOLDER_NAME
                                        ))
                                        .color(pal.text_primary),
                                    );
                                    if *loc_mode == ClassifyLocationMode::MergeToCommonParent {
                                        ui.label(
                                            RichText::new(format!(
                                                "    → {}\\<标签子目录>（所有选中目录合并存放）",
                                                resolve_classify_root(cp).display()
                                            ))
                                            .size(11.0)
                                            .color(pal.toast_text),
                                        );
                                    }
                                } else {
                                    ui.label(
                                        RichText::new("（所选文件夹跨不同盘符，无公共上级目录，请使用下方自选目录合并）")
                                            .size(11.0)
                                            .color(pal.text_muted),
                                    );
                                }

                                ui.add_space(3.0);
                                let custom_changed = ui
                                    .radio_value(
                                        loc_mode,
                                        ClassifyLocationMode::CustomDir,
                                        RichText::new(format!(
                                            "合并分类（自选目录）：汇总到指定目录新建「{}」",
                                            CLASSIFY_FOLDER_NAME
                                        ))
                                        .color(pal.text_primary),
                                    )
                                    .changed();
                                if custom_changed
                                    && *loc_mode == ClassifyLocationMode::CustomDir
                                    && custom_dir.is_none()
                                {
                                    let mut picker = rfd::FileDialog::new().set_title(format!(
                                        "选择合并分类存放目录（将自动创建 {}）",
                                        CLASSIFY_FOLDER_NAME
                                    ));
                                    if let Some(seed) = &pick_seed {
                                        picker = picker.set_directory(seed);
                                    }
                                    if let Some(picked) = picker.pick_folder() {
                                        *custom_dir = Some(picked);
                                    }
                                }
                            }

                            if *loc_mode == ClassifyLocationMode::CustomDir {
                                ui.horizontal(|ui| {
                                    ui.add_space(20.0);
                                    if ui.button("选择目录...").clicked() {
                                        let mut picker = rfd::FileDialog::new().set_title(format!(
                                            "选择分类存放目录（将自动创建 {}）",
                                            CLASSIFY_FOLDER_NAME
                                        ));
                                        if let Some(seed) = custom_dir.as_ref().or(pick_seed.as_ref())
                                        {
                                            picker = picker.set_directory(seed);
                                        }
                                        if let Some(picked) = picker.pick_folder() {
                                            *custom_dir = Some(picked);
                                        }
                                    }
                                    if let Some(base) = custom_dir {
                                        ui.label(
                                            RichText::new(format!(
                                                "→ {}\\<标签子目录>",
                                                resolve_classify_root(base).display()
                                            ))
                                            .size(11.0)
                                            .color(pal.toast_text),
                                        );
                                    } else {
                                        ui.label(
                                            RichText::new("请点击左侧按钮选择目标目录")
                                                .size(11.0)
                                                .color(pal.text_muted),
                                        );
                                    }
                                });
                            }

                            // Optional folder-name prefix when merging multiple folders together
                            if folder_count > 1
                                && matches!(
                                    *loc_mode,
                                    ClassifyLocationMode::MergeToCommonParent
                                        | ClassifyLocationMode::CustomDir
                                )
                            {
                                ui.add_space(6.0);
                                ui.checkbox(
                                    prefix_folder_name,
                                    RichText::new(
                                        "合并时文件名前附加原文件夹名（如 Group_0000_原文件名.jpg，防重名且便于溯源）",
                                    )
                                    .size(11.5)
                                    .color(pal.text_primary),
                                );
                            }

                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                let mode_tag = if folder_count > 1 {
                                    match *loc_mode {
                                        ClassifyLocationMode::IndependentInSource => "独立",
                                        ClassifyLocationMode::MergeToCommonParent
                                        | ClassifyLocationMode::CustomDir => "合并",
                                    }
                                } else {
                                    ""
                                };
                                let verb = if *move_files { "移动" } else { "复制" };
                                let confirm_label = if mode_tag.is_empty() {
                                    format!("开始归类（{}）", verb)
                                } else {
                                    format!("开始{}归类（{}）", mode_tag, verb)
                                };
                                if ui.button(confirm_label).clicked()
                                    || ui.input(|i| i.key_pressed(Key::Enter))
                                {
                                    if *loc_mode == ClassifyLocationMode::CustomDir
                                        && custom_dir.is_none()
                                    {
                                        let mut picker = rfd::FileDialog::new().set_title(format!(
                                            "选择分类存放目录（将自动创建 {}）",
                                            CLASSIFY_FOLDER_NAME
                                        ));
                                        if let Some(seed) = &pick_seed {
                                            picker = picker.set_directory(seed);
                                        }
                                        if let Some(picked) = picker.pick_folder() {
                                            *custom_dir = Some(picked.clone());
                                            trigger_classify_start = Some((
                                                *move_files,
                                                ClassifyLocationMode::CustomDir,
                                                Some(picked),
                                                *prefix_folder_name,
                                            ));
                                        }
                                    } else {
                                        trigger_classify_start = Some((
                                            *move_files,
                                            *loc_mode,
                                            custom_dir.clone(),
                                            *prefix_folder_name,
                                        ));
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
        if let Some((move_files, loc_mode, custom_dir, prefix_folder_name)) = trigger_classify_start
        {
            self.confirm_dialog = None;
            if self.loaded_folders.len() > 1 {
                self.last_multi_classify_mode = loc_mode;
                self.last_classify_prefix_folder = prefix_folder_name;
            }
            self.flush_tags_now();
            let targets: Vec<FileOpTarget> = self
                .items
                .iter()
                .filter(|e| (e.tags & ALL_TAGS_MASK) != 0)
                .map(|e| FileOpTarget {
                    id: e.id,
                    path: e.path.clone(),
                    file_name: e.file_name.clone(),
                    tags: e.tags,
                })
                .collect();

            let use_prefix = self.loaded_folders.len() > 1
                && prefix_folder_name
                && matches!(
                    loc_mode,
                    ClassifyLocationMode::MergeToCommonParent | ClassifyLocationMode::CustomDir
                );

            let (dest_mode, ensure_roots) = match loc_mode {
                ClassifyLocationMode::CustomDir => {
                    if let Some(base) = custom_dir {
                        let root = resolve_classify_root(&base);
                        (
                            ClassifyDestMode::CustomRoot {
                                classify_root: root.clone(),
                            },
                            vec![root],
                        )
                    } else {
                        (ClassifyDestMode::InSourceDir, Vec::new())
                    }
                }
                ClassifyLocationMode::MergeToCommonParent => {
                    if let Some(cp) = true_common_parent_dir(&self.loaded_folders) {
                        let root = resolve_classify_root(&cp);
                        (
                            ClassifyDestMode::CustomRoot {
                                classify_root: root.clone(),
                            },
                            vec![root],
                        )
                    } else {
                        self.set_toast("所选文件夹没有公共上级目录，请使用自选目录合并");
                        (ClassifyDestMode::InSourceDir, Vec::new())
                    }
                }
                ClassifyLocationMode::IndependentInSource => {
                    let mut seen = HashSet::new();
                    let mut roots = Vec::new();
                    if self.loaded_folders.len() == 1 || targets.is_empty() {
                        for f in &self.loaded_folders {
                            let r = resolve_classify_root(f);
                            if seen.insert(normalize_folder_key(&r)) {
                                roots.push(r);
                            }
                        }
                    } else {
                        for e in &self.items {
                            if (e.tags & ALL_TAGS_MASK) != 0 {
                                let r = resolve_classify_root(&e.source_dir);
                                if seen.insert(normalize_folder_key(&r)) {
                                    roots.push(r);
                                }
                            }
                        }
                    }
                    (ClassifyDestMode::InSourceDir, roots)
                }
            };

            if !ensure_roots.is_empty() {
                self.active_op = Some(spawn_file_op(
                    FileOpKind::ClassifyByTags {
                        dest_mode,
                        move_files,
                        prefix_folder_name: use_prefix,
                        tag_names: self.config.tag_names.clone(),
                        ensure_roots,
                    },
                    targets,
                    ctx.clone(),
                ));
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
                    let mut captured_any = false;
                    for ev in &events {
                        let candidate_key: Option<(Key, bool)> = match ev {
                            egui::Event::Key {
                                key,
                                physical_key,
                                pressed: true,
                                repeat: false,
                                modifiers,
                            } => {
                                if *key == Key::Escape {
                                    self.capturing_shortcut = None;
                                    self.shortcut_warning = None;
                                    captured_any = true;
                                    break;
                                }
                                if modifiers.ctrl || modifiers.alt || modifiers.command {
                                    self.shortcut_warning = Some((
                                        "请直接按单个按键（0~9、A~Z 或 ` / ~），不要带 Ctrl / Alt 组合键"
                                            .into(),
                                        Instant::now(),
                                    ));
                                    captured_any = true;
                                    break;
                                }
                                let effective = if *key == Key::Backtick
                                    || *physical_key == Some(Key::Backtick)
                                {
                                    Key::Backtick
                                } else {
                                    *key
                                };
                                Some((effective, true))
                            }
                            egui::Event::Text(s) => {
                                if matches!(s.as_str(), "`" | "~" | "·" | "～") {
                                    Some((Key::Backtick, false))
                                } else {
                                    None
                                }
                            }
                            egui::Event::Ime(egui::ImeEvent::Commit(s)) => {
                                if matches!(s.as_str(), "`" | "~" | "·" | "～") {
                                    Some((Key::Backtick, false))
                                } else {
                                    None
                                }
                            }
                            _ => None,
                        };

                        if let Some((captured_key, warn_if_invalid)) = candidate_key {
                            if let Some(name) = key_to_bind_name(captured_key) {
                                let display_name = format_key_cap(name);
                                // Check duplicate conflicts against all 11 tag/clear slots
                                let mut conflict: Option<String> = None;
                                for (i, existing) in self.config.tag_keys.iter().enumerate() {
                                    if slot != ShortcutSlot::Tag(i)
                                        && bind_name_to_key(existing) == Some(captured_key)
                                    {
                                        conflict = Some(format!(
                                            "按键 [{}] 已被「标签 {}」占用，请先修改该标签或选择其他键",
                                            display_name,
                                            i + 1
                                        ));
                                        break;
                                    }
                                }
                                if conflict.is_none()
                                    && slot != ShortcutSlot::Clear
                                    && bind_name_to_key(&self.config.clear_tag_key)
                                        == Some(captured_key)
                                {
                                    conflict = Some(format!(
                                        "按键 [{}] 已被「清空标签 1」占用，请选择其他键",
                                        display_name
                                    ));
                                }
                                if conflict.is_none()
                                    && slot != ShortcutSlot::ClearAlt
                                    && bind_name_to_key(&self.config.clear_tag_key_alt)
                                        == Some(captured_key)
                                {
                                    conflict = Some(format!(
                                        "按键 [{}] 已被「清空标签 2」占用，请选择其他键",
                                        display_name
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
                                        ShortcutSlot::ClearAlt => {
                                            self.config.clear_tag_key_alt = name.to_string();
                                        }
                                    }
                                    save_config(&self.config);
                                    self.capturing_shortcut = None;
                                    self.shortcut_warning = None;
                                }
                                captured_any = true;
                                break;
                            } else if warn_if_invalid {
                                self.shortcut_warning = Some((
                                    "该键为系统保留操作键，请选择 0~9、A~Z 或 ` / ~ 单键".into(),
                                    Instant::now(),
                                ));
                                captured_any = true;
                                break;
                            }
                        }
                    }
                    let _ = captured_any;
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
                                                if self.loaded_folders.len() > 1 {
                                                    self.set_toast("多选文件夹模式下，请先单选一个文件夹再导入或导出单个标签 JSON");
                                                } else if let Some(cur) = &self.current_folder {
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
                                                if self.loaded_folders.len() > 1 {
                                                    self.set_toast("多选文件夹模式下，请先单选一个文件夹再导入或导出单个标签 JSON");
                                                } else if let Some(src) = rfd::FileDialog::new()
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
                                                            if let Some(cur) =
                                                                self.current_folder.clone()
                                                            {
                                                                self.mark_folder_tags_dirty(&cur);
                                                            }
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
                                            if ui
                                                .button("查看运行与报错日志")
                                                .on_hover_text(format!(
                                                    "日志位置: {}",
                                                    log_file_path().display()
                                                ))
                                                .clicked()
                                            {
                                                open_log_in_explorer();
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
                                                RichText::new("打标快捷键（可自定义 1~9 与清空键）")
                                                    .size(14.5)
                                                    .strong()
                                                    .color(pal.text_primary),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if ui.small_button("恢复默认 (1~9 / 0 / `~)").clicked() {
                                                        self.config.tag_keys = default_tag_keys();
                                                        self.config.clear_tag_key =
                                                            default_clear_tag_key();
                                                        self.config.clear_tag_key_alt =
                                                            default_clear_tag_alt_key();
                                                        self.capturing_shortcut = None;
                                                        self.shortcut_warning = None;
                                                        save_config(&self.config);
                                                    }
                                                },
                                            );
                                        });
                                        ui.label(
                                            RichText::new(
                                                "点击按键框后直接按键盘录入（支持 0~9、A~Z 及 ` / ~ / ·；数字键同时兼容主键盘和小键盘，Esc 取消）。",
                                            )
                                            .size(11.5)
                                            .color(pal.text_muted),
                                        );
                                        ui.add_space(6.0);

                                        // 2-column compact layout: 6 rows x 2 columns = 9 tags + 2 Clear keys
                                        egui::Grid::new("custom_tag_keys_grid")
                                            .num_columns(2)
                                            .spacing([18.0, 6.0])
                                            .show(ui, |ui| {
                                                for row in 0..6 {
                                                    // Left column: Tag 1..=6
                                                    self.draw_shortcut_bind_cell(
                                                        ui,
                                                        ShortcutSlot::Tag(row),
                                                        pal,
                                                    );

                                                    // Right column: Tag 7..=9, Clear 1, Clear 2, hint
                                                    match row {
                                                        0..=2 => {
                                                            self.draw_shortcut_bind_cell(
                                                                ui,
                                                                ShortcutSlot::Tag(row + 6),
                                                                pal,
                                                            );
                                                        }
                                                        3 => {
                                                            self.draw_shortcut_bind_cell(
                                                                ui,
                                                                ShortcutSlot::Clear,
                                                                pal,
                                                            );
                                                        }
                                                        4 => {
                                                            self.draw_shortcut_bind_cell(
                                                                ui,
                                                                ShortcutSlot::ClearAlt,
                                                                pal,
                                                            );
                                                        }
                                                        _ => {
                                                            ui.label(
                                                                RichText::new(
                                                                    "（两个清空键同时生效）",
                                                                )
                                                                .size(11.0)
                                                                .color(pal.text_muted),
                                                            );
                                                        }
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
                                                        ui.label(
                                                            RichText::new("崩溃与报错日志")
                                                                .size(12.5)
                                                                .color(pal.text_muted),
                                                        );
                                                        ui.horizontal(|ui| {
                                                            if ui.small_button("打开日志目录").clicked() {
                                                                open_log_in_explorer();
                                                            }
                                                            ui.label(
                                                                RichText::new(
                                                                    logs_dir()
                                                                        .to_string_lossy()
                                                                        .to_string(),
                                                                )
                                                                .size(11.0)
                                                                .color(pal.text_muted),
                                                            );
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
                "清空标签 1".to_string(),
                None,
                self.config.clear_tag_key.clone(),
            ),
            ShortcutSlot::ClearAlt => (
                "清空标签 2".to_string(),
                None,
                self.config.clear_tag_key_alt.clone(),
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
                    format_key_cap(&current_key)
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
    fn finalize_image_drag(&mut self, ctx: &egui::Context) {
        let Some(drag) = &self.dragging_images else {
            return;
        };
        let pal = self.palette();
        let primary_down = ctx.input(|i| i.pointer.primary_down());

        if primary_down {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(pos) = ctx.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.hover_pos())) {
                let count = drag.ids.len();
                let first_id = drag.ids.first().copied();
                let hover_info: Option<(String, bool)> = self.drag_hover_target.as_ref().map(|dest| {
                    let dest_key = normalize_folder_key(dest);
                    let dest_name = dest
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| dest.to_string_lossy().to_string());
                    let any_movable = drag.ids.iter().any(|id| {
                        self.id_to_index
                            .get(id)
                            .map(|&idx| normalize_folder_key(&self.items[idx].source_dir) != dest_key)
                            .unwrap_or(false)
                    });
                    (dest_name, any_movable)
                });

                egui::Area::new(egui::Id::new("album_drag_ghost_overlay"))
                    .order(egui::Order::Tooltip)
                    .interactable(false)
                    .fixed_pos(pos + Vec2::new(14.0, 14.0))
                    .show(ctx, |ui| {
                        let border_col = match &hover_info {
                            Some((_, true)) => pal.accent,
                            _ => pal.border,
                        };
                        egui::Frame::none()
                            .fill(Color32::from_rgba_unmultiplied(
                                pal.bg_bar.r(),
                                pal.bg_bar.g(),
                                pal.bg_bar.b(),
                                240,
                            ))
                            .stroke(Stroke::new(1.5_f32, border_col))
                            .rounding(Rounding::same(6.0))
                            .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    if let Some(fid) = first_id {
                                        if let Some((tex, _)) = self.thumb_textures.get(&fid) {
                                            let (trect, _) = ui.allocate_exact_size(
                                                Vec2::new(32.0, 26.0),
                                                Sense::hover(),
                                            );
                                            ui.painter()
                                                .rect_filled(trect, Rounding::same(3.0), pal.card_img_bg);
                                            let fitted = fit_rect_keep_aspect(tex.size_vec2(), trect);
                                            ui.painter().image(
                                                tex.id(),
                                                fitted,
                                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                                Color32::WHITE,
                                            );
                                        }
                                    }
                                    match &hover_info {
                                        Some((dest_name, true)) => {
                                            ui.label(
                                                RichText::new(format!(
                                                    "移动 {} 张图片 → {}",
                                                    count, dest_name
                                                ))
                                                .size(12.5)
                                                .strong()
                                                .color(pal.toast_text),
                                            );
                                        }
                                        Some((dest_name, false)) => {
                                            ui.label(
                                                RichText::new(format!(
                                                    "已在「{}」目录中",
                                                    dest_name
                                                ))
                                                .size(12.0)
                                                .color(pal.text_muted),
                                            );
                                        }
                                        None => {
                                            ui.label(
                                                RichText::new(format!(
                                                    "拖动 {} 张图片到左侧文件夹以移动（Esc 取消）",
                                                    count
                                                ))
                                                .size(12.0)
                                                .color(pal.text_primary),
                                            );
                                        }
                                    }
                                });
                            });
                    });
            }
        } else {
            // Mouse released -> complete drop if hovering over a left-tree folder!
            let drag = self.dragging_images.take().unwrap();
            let drop_dest = self.drag_hover_target.take();
            self.drag_expand_hover = None;

            if let Some(dest_dir) = drop_dest {
                let dest_key = normalize_folder_key(&dest_dir);
                let targets: Vec<FileOpTarget> = drag
                    .ids
                    .into_iter()
                    .filter_map(|id| {
                        let &idx = self.id_to_index.get(&id)?;
                        let e = &self.items[idx];
                        if normalize_folder_key(&e.source_dir) == dest_key {
                            None
                        } else {
                            Some(FileOpTarget {
                                id: e.id,
                                path: e.path.clone(),
                                file_name: e.file_name.clone(),
                                tags: e.tags,
                            })
                        }
                    })
                    .collect();

                if targets.is_empty() {
                    self.set_toast("所选图片已在该文件夹中，无需移动");
                } else {
                    self.start_move_to_folder(dest_dir, targets, ctx);
                }
            }
        }
    }
}

struct TreeClickEvent {
    branch: &'static str,
    path: PathBuf,
    ctrl: bool,
    shift: bool,
}

enum TreeContextAction {
    Classify(PathBuf),
    ToggleSelect(&'static str, PathBuf),
    OpenInExplorer(PathBuf),
}

#[derive(Clone, Copy)]
enum ContextAction {
    ClipboardCopy,
    ClipboardCut,
    ClipboardPaste,
    Rename,
    Move,
    Copy,
    ClassifyByTags,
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
        self.finalize_image_drag(ctx);

        self.schedule_decodes(vis_ids, buf_ids);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.flush_tags_now();
        save_config(&self.config);
        log_info("shutdown", "正常退出并保存配置与标签");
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

/// Draw an Explorer-style root section header row (`⭐ 快速访问` / `🖥️ 此电脑`).
fn draw_tree_section_header(
    ui: &mut egui::Ui,
    title: &str,
    icon: TreeNodeIcon,
    expanded: bool,
    pal: ThemePalette,
) -> bool {
    let row_h = 24.0;
    let chevron_w = 16.0;
    let icon_w = 17.0;
    let font_id = FontId::proportional(13.0);
    let galley = ui
        .painter()
        .layout_no_wrap(title.to_string(), font_id, pal.text_primary);
    let content_w = 4.0 + chevron_w + 2.0 + icon_w + 6.0 + galley.size().x + 10.0;
    let row_w = ui.available_width().max(content_w);
    let (row_rect, row_resp) = ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());

    let painter = ui.painter();
    if row_resp.hovered() {
        painter.rect_filled(row_rect, Rounding::same(4.0), pal.tree_hover_bg);
    }

    let chevron_rect = Rect::from_min_size(
        Pos2::new(row_rect.min.x + 2.0, row_rect.min.y),
        Vec2::new(chevron_w, row_h),
    );
    let chev_col = if row_resp.hovered() {
        pal.card_active_ring
    } else {
        pal.text_muted
    };
    paint_chevron(painter, chevron_rect.center(), expanded, chev_col);

    let icon_rect = Rect::from_min_size(
        Pos2::new(chevron_rect.max.x + 2.0, row_rect.center().y - 7.0),
        Vec2::new(15.0, 14.0),
    );
    paint_tree_icon(painter, icon_rect, icon, expanded, false, pal);

    let text_pos = Pos2::new(
        icon_rect.max.x + 6.0,
        row_rect.center().y - galley.size().y * 0.5,
    );
    painter.galley(text_pos, galley, pal.text_primary);

    row_resp.clicked()
}

/// Windows 10/11 Explorer-style crisp stroke chevron (`>` collapsed, `⌄` expanded).
fn paint_chevron(painter: &egui::Painter, center: Pos2, expanded: bool, color: Color32) {
    let stroke = Stroke::new(1.45_f32, color);
    if expanded {
        let p1 = Pos2::new(center.x - 3.6, center.y - 1.6);
        let p2 = Pos2::new(center.x, center.y + 2.2);
        let p3 = Pos2::new(center.x + 3.6, center.y - 1.6);
        painter.line_segment([p1, p2], stroke);
        painter.line_segment([p2, p3], stroke);
    } else {
        let p1 = Pos2::new(center.x - 1.6, center.y - 3.6);
        let p2 = Pos2::new(center.x + 2.2, center.y);
        let p3 = Pos2::new(center.x - 1.6, center.y + 3.6);
        painter.line_segment([p1, p2], stroke);
        painter.line_segment([p2, p3], stroke);
    }
}

/// Crisp vector icons matching Windows File Explorer (`快速访问`, `此电脑`, drives, Quick Access folders, subfolders).
fn paint_tree_icon(
    painter: &egui::Painter,
    rect: Rect,
    icon: TreeNodeIcon,
    expanded: bool,
    selected: bool,
    pal: ThemePalette,
) {
    match icon {
        TreeNodeIcon::QuickAccessStar => {
            // Explorer blue shooting star (`快速访问`)
            let star_blue = Color32::from_rgb(42, 158, 244);
            let streak_col = Color32::from_rgba_unmultiplied(42, 158, 244, 175);
            let cx = rect.center().x + 1.5;
            let cy = rect.center().y;
            let outer_r = 5.6_f32;
            let inner_r = 2.4_f32;
            let mut pts = Vec::with_capacity(10);
            for i in 0..10 {
                let angle = -std::f32::consts::FRAC_PI_2 + (i as f32) * std::f32::consts::PI / 5.0;
                let r = if i % 2 == 0 { outer_r } else { inner_r };
                pts.push(Pos2::new(cx + r * angle.cos(), cy + r * angle.sin()));
            }
            // Speed streaks on the left
            painter.line_segment(
                [Pos2::new(rect.min.x, cy - 1.8), Pos2::new(cx - 3.4, cy - 1.8)],
                Stroke::new(1.2_f32, streak_col),
            );
            painter.line_segment(
                [Pos2::new(rect.min.x + 1.0, cy + 1.8), Pos2::new(cx - 3.2, cy + 1.8)],
                Stroke::new(1.2_f32, streak_col),
            );
            // Draw 5 triangles from center so star is crisp even though non-convex
            let c = Pos2::new(cx, cy);
            for i in 0..10 {
                let next = (i + 1) % 10;
                painter.add(egui::Shape::convex_polygon(
                    vec![c, pts[i], pts[next]],
                    star_blue,
                    Stroke::NONE,
                ));
            }
        }
        TreeNodeIcon::ThisPcMonitor => {
            // Explorer cyan-blue PC monitor (`此电脑`)
            let screen = Rect::from_min_max(
                Pos2::new(rect.min.x + 0.5, rect.min.y + 1.0),
                Pos2::new(rect.max.x - 0.5, rect.max.y - 3.5),
            );
            let bezel = if pal.is_dark {
                Color32::from_rgb(185, 198, 216)
            } else {
                Color32::from_rgb(76, 88, 106)
            };
            let glass = Color32::from_rgb(74, 182, 246);
            painter.rect(screen, Rounding::same(1.5), glass, Stroke::new(1.2_f32, bezel));
            // Subtle screen glare diagonal highlight
            let glare = Color32::from_rgba_unmultiplied(255, 255, 255, 85);
            painter.line_segment(
                [
                    Pos2::new(screen.min.x + 2.0, screen.max.y - 2.0),
                    Pos2::new(screen.min.x + 6.5, screen.min.y + 2.0),
                ],
                Stroke::new(1.3_f32, glare),
            );
            // Monitor neck & stand base
            let cx = rect.center().x;
            painter.line_segment(
                [Pos2::new(cx, screen.max.y), Pos2::new(cx, rect.max.y - 1.0)],
                Stroke::new(1.5_f32, bezel),
            );
            painter.line_segment(
                [
                    Pos2::new(cx - 3.8, rect.max.y - 0.8),
                    Pos2::new(cx + 3.8, rect.max.y - 0.8),
                ],
                Stroke::new(1.4_f32, bezel),
            );
        }
        TreeNodeIcon::Drive { is_network } => {
            // Explorer drive bay icon (`💽`): silver/slate top casing + dark front faceplate + green LED!
            let top_y = rect.min.y + 2.5;
            let bot_y = if is_network {
                rect.max.y - 3.0
            } else {
                rect.max.y - 1.2
            };
            let casing_col = if pal.is_dark {
                Color32::from_rgb(176, 186, 200)
            } else {
                Color32::from_rgb(188, 196, 208)
            };
            let border_col = if pal.is_dark {
                Color32::from_rgb(122, 132, 148)
            } else {
                Color32::from_rgb(112, 122, 138)
            };
            // Angled top plate trapezoid
            let poly = vec![
                Pos2::new(rect.min.x + 2.2, top_y),
                Pos2::new(rect.max.x - 2.2, top_y),
                Pos2::new(rect.max.x - 0.4, bot_y - 3.6),
                Pos2::new(rect.min.x + 0.4, bot_y - 3.6),
            ];
            painter.add(egui::Shape::convex_polygon(
                poly,
                casing_col,
                Stroke::new(0.9_f32, border_col),
            ));
            // Dark front bezel bar
            let face = Rect::from_min_max(
                Pos2::new(rect.min.x + 0.4, bot_y - 4.0),
                Pos2::new(rect.max.x - 0.4, bot_y),
            );
            painter.rect_filled(face, Rounding::same(1.2), Color32::from_rgb(44, 49, 58));
            // Bright emerald-green LED dot on right of faceplate (exact Explorer look!)
            let led_col = Color32::from_rgb(56, 218, 108);
            painter.circle_filled(Pos2::new(face.max.x - 2.6, face.center().y), 1.35, led_col);

            if is_network {
                // Subtle network pipe T-bar underneath for mapped SMB drives
                let pipe_col = Color32::from_rgb(88, 172, 238);
                let cx = rect.center().x;
                let py = rect.max.y - 0.6;
                painter.line_segment(
                    [Pos2::new(cx, bot_y), Pos2::new(cx, py)],
                    Stroke::new(1.2_f32, pipe_col),
                );
                painter.line_segment(
                    [Pos2::new(cx - 4.2, py), Pos2::new(cx + 4.2, py)],
                    Stroke::new(1.3_f32, pipe_col),
                );
            }
        }
        TreeNodeIcon::Desktop => {
            let body = Rect::from_min_max(
                Pos2::new(rect.min.x + 0.6, rect.min.y + 1.5),
                Pos2::new(rect.max.x - 0.6, rect.max.y - 1.5),
            );
            let col = Color32::from_rgb(62, 162, 236);
            painter.rect(
                body,
                Rounding::same(2.0),
                Color32::from_rgba_unmultiplied(62, 162, 236, 55),
                Stroke::new(1.2_f32, col),
            );
            let taskbar = Rect::from_min_max(
                Pos2::new(body.min.x + 1.2, body.max.y - 3.0),
                Pos2::new(body.max.x - 1.2, body.max.y - 1.0),
            );
            painter.rect_filled(taskbar, Rounding::same(0.8), col);
        }
        TreeNodeIcon::Downloads => {
            let col = Color32::from_rgb(38, 184, 154);
            let cx = rect.center().x;
            painter.line_segment(
                [Pos2::new(cx, rect.min.y + 1.5), Pos2::new(cx, rect.max.y - 4.2)],
                Stroke::new(1.8_f32, col),
            );
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(cx - 3.8, rect.max.y - 6.2),
                    Pos2::new(cx + 3.8, rect.max.y - 6.2),
                    Pos2::new(cx, rect.max.y - 2.4),
                ],
                col,
                Stroke::NONE,
            ));
            painter.line_segment(
                [
                    Pos2::new(rect.min.x + 2.0, rect.max.y - 1.2),
                    Pos2::new(rect.max.x - 2.0, rect.max.y - 1.2),
                ],
                Stroke::new(1.5_f32, col),
            );
        }
        TreeNodeIcon::Documents => {
            let page = Rect::from_min_max(
                Pos2::new(rect.min.x + 2.0, rect.min.y + 1.0),
                Pos2::new(rect.max.x - 2.0, rect.max.y - 1.0),
            );
            let col = if pal.is_dark {
                Color32::from_rgb(186, 202, 226)
            } else {
                Color32::from_rgb(92, 112, 140)
            };
            painter.rect(
                page,
                Rounding::same(1.5),
                Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 36),
                Stroke::new(1.2_f32, col),
            );
            for dy in [4.2_f32, 7.0, 9.8] {
                painter.line_segment(
                    [
                        Pos2::new(page.min.x + 2.4, page.min.y + dy),
                        Pos2::new(page.max.x - 2.4, page.min.y + dy),
                    ],
                    Stroke::new(1.0_f32, col),
                );
            }
        }
        TreeNodeIcon::Pictures => {
            let frame = Rect::from_min_max(
                Pos2::new(rect.min.x + 0.8, rect.min.y + 1.5),
                Pos2::new(rect.max.x - 0.8, rect.max.y - 1.5),
            );
            let col = Color32::from_rgb(66, 168, 240);
            painter.rect(
                frame,
                Rounding::same(1.8),
                Color32::from_rgba_unmultiplied(66, 168, 240, 40),
                Stroke::new(1.2_f32, col),
            );
            painter.circle_filled(
                Pos2::new(frame.min.x + 3.6, frame.min.y + 3.5),
                1.3,
                Color32::from_rgb(246, 198, 68),
            );
            let mtn = vec![
                Pos2::new(frame.min.x + 1.5, frame.max.y - 1.2),
                Pos2::new(frame.center().x - 0.5, frame.min.y + 4.8),
                Pos2::new(frame.max.x - 1.5, frame.max.y - 1.2),
            ];
            painter.add(egui::Shape::convex_polygon(mtn, col, Stroke::NONE));
        }
        TreeNodeIcon::Folder => {
            let color = if selected {
                Color32::from_rgb(245, 202, 92)
            } else if pal.is_dark {
                Color32::from_rgb(226, 182, 78)
            } else {
                Color32::from_rgb(216, 164, 52)
            };
            let frect = Rect::from_min_size(
                Pos2::new(rect.min.x + 0.5, rect.min.y + 1.2),
                Vec2::new(14.0, 11.6),
            );
            let tab = Rect::from_min_max(
                Pos2::new(frect.min.x, frect.min.y),
                Pos2::new(frect.min.x + frect.width() * 0.44, frect.min.y + 3.4),
            );
            let body = Rect::from_min_max(
                Pos2::new(frect.min.x, frect.min.y + 2.4),
                Pos2::new(frect.max.x, frect.max.y),
            );
            let fill = if expanded {
                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 95)
            } else {
                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 55)
            };
            painter.rect_filled(tab, Rounding::same(1.4), color);
            painter.rect(body, Rounding::same(1.8), fill, Stroke::new(1.15_f32, color));
        }
    }
}

fn split_filename_ext(name: &str) -> (String, String) {
    if let Some(dot) = name.rfind('.') {
        if dot > 0 && dot + 1 < name.len() {
            return (name[..dot].to_string(), name[dot..].to_string());
        }
    }
    (name.to_string(), String::new())
}

fn select_all_text_edit(ctx: &egui::Context, id: egui::Id, text: &str) {
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let char_len = text.chars().count();
    state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
        egui::text::CCursor::new(0),
        egui::text::CCursor::new(char_len),
    )));
    state.store(ctx, id);
}

fn open_log_in_explorer() {
    let dir = logs_dir();
    let _ = fs::create_dir_all(&dir);
    let file = log_file_path();
    if file.exists() {
        let _ = Command::new("explorer.exe")
            .arg(format!("/select,{}", file.to_string_lossy()))
            .spawn();
    } else {
        let _ = Command::new("explorer.exe")
            .arg(dir.to_string_lossy().to_string())
            .spawn();
    }
}

/// Compute the deepest true shared parent directory across 2 or more selected folders
/// (used for Merged Tag Classification `<公共父目录>\！标签分类`).
/// Returns `None` when folders span different drives (e.g. `D:\...` and `E:\...`).
fn true_common_parent_dir(dirs: &[PathBuf]) -> Option<PathBuf> {
    if dirs.is_empty() {
        return None;
    }
    let clean_dirs: Vec<PathBuf> = dirs.iter().map(|d| canonicalize_display_path(d)).collect();
    if clean_dirs.len() == 1 {
        return clean_dirs[0].parent().map(|p| canonicalize_display_path(p));
    }
    let norm_keys: Vec<String> = clean_dirs.iter().map(|d| normalize_folder_key(d)).collect();

    // Start from `clean_dirs[0]`'s ancestors: if `clean_dirs[0]` itself is an ancestor of all
    // other selected dirs (e.g. `[D:\Proj, D:\Proj\Sub]`), `D:\Proj` matches; if siblings
    // `[D:\Proj\Group_0, D:\Proj\Group_1]`, `D:\Proj` matches!
    for anc in clean_dirs[0].ancestors() {
        if anc.as_os_str().is_empty() {
            break;
        }
        let anc_clean = canonicalize_display_path(anc);
        let anc_key = normalize_folder_key(&anc_clean);
        if anc_key.is_empty() {
            break;
        }
        let prefix_with_sep = format!("{}\\", anc_key);
        let all_under = norm_keys
            .iter()
            .all(|k| k == &anc_key || k.starts_with(&prefix_with_sep));
        if all_under {
            return Some(anc_clean);
        }
    }
    None
}

fn format_key_cap(bind: &str) -> String {
    if bind_name_to_key(bind) == Some(Key::Backtick) {
        "` / ~".to_string()
    } else {
        bind.to_string()
    }
}

fn key_event_matches_bind(bind: &str, key: Key, physical_key: Option<Key>) -> bool {
    let Some(target) = bind_name_to_key(bind) else {
        return false;
    };
    if target == Key::Backtick {
        key == Key::Backtick || physical_key == Some(Key::Backtick)
    } else {
        key == target
    }
}

fn key_to_bind_name(key: Key) -> Option<&'static str> {
    match key {
        Key::Backtick => Some("`"),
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
        "`" | "~" | "·" | "～" | "` / ~" | "BACKTICK" | "GRAVE" => Some(Key::Backtick),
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
        for k in [
            Key::Backtick,
            Key::Num0,
            Key::Num1,
            Key::Num9,
            Key::Q,
            Key::W,
            Key::Z,
        ] {
            let name = key_to_bind_name(k).expect("bindable");
            assert_eq!(bind_name_to_key(name), Some(k));
        }
        assert_eq!(bind_name_to_key("`"), Some(Key::Backtick));
        assert_eq!(bind_name_to_key("~"), Some(Key::Backtick));
        assert_eq!(bind_name_to_key("·"), Some(Key::Backtick));
        assert_eq!(bind_name_to_key("～"), Some(Key::Backtick));
        assert_eq!(format_key_cap("`"), "` / ~");
        assert!(key_event_matches_bind("`", Key::Backtick, None));
        assert!(key_event_matches_bind("`", Key::Questionmark, Some(Key::Backtick)));
        assert!(!key_event_matches_bind("0", Key::Backtick, Some(Key::Backtick)));
        assert_eq!(key_to_bind_name(Key::Delete), None);
        assert_eq!(key_to_bind_name(Key::ArrowRight), None);
        assert_eq!(key_to_bind_name(Key::F2), None);
        assert_eq!(key_to_bind_name(Key::Space), None);
        assert_eq!(bind_name_to_key("q"), Some(Key::Q));
    }

    #[test]
    fn test_true_common_parent_dir() {
        let siblings = vec![
            PathBuf::from(r"D:\Proj\！分类文件夹\Group_0000"),
            PathBuf::from(r"D:\Proj\！分类文件夹\Group_0001"),
            PathBuf::from(r"D:\Proj\！分类文件夹\Group_0002"),
        ];
        assert_eq!(
            true_common_parent_dir(&siblings),
            Some(PathBuf::from(r"D:\Proj\！分类文件夹"))
        );

        let nested_cousins = vec![
            PathBuf::from(r"D:\Proj\BatchA\Sub1"),
            PathBuf::from(r"D:\Proj\BatchB\Sub2"),
        ];
        assert_eq!(
            true_common_parent_dir(&nested_cousins),
            Some(PathBuf::from(r"D:\Proj"))
        );

        let parent_and_child = vec![
            PathBuf::from(r"D:\Proj\Root"),
            PathBuf::from(r"D:\Proj\Root\Group_0000"),
        ];
        assert_eq!(
            true_common_parent_dir(&parent_and_child),
            Some(PathBuf::from(r"D:\Proj\Root"))
        );

        let cross_drives = vec![
            PathBuf::from(r"D:\Proj\A"),
            PathBuf::from(r"E:\Proj\B"),
        ];
        assert_eq!(true_common_parent_dir(&cross_drives), None);
    }
}
