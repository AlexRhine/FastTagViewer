use egui::Color32;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// 9-bit tag mask: bit (n-1) represents tag n (1..=9).
pub type TagMask = u16;

pub const ALL_TAGS_MASK: TagMask = 0x01FF; // bits 0..=8

pub const TAG_COLORS: [Color32; 9] = [
    Color32::from_rgb(46, 204, 113),  // 1: Emerald Green
    Color32::from_rgb(241, 196, 15),  // 2: Amber Gold
    Color32::from_rgb(231, 76, 60),   // 3: Coral Red
    Color32::from_rgb(52, 152, 219),  // 4: Sky Blue
    Color32::from_rgb(155, 89, 182),  // 5: Amethyst Purple
    Color32::from_rgb(26, 188, 156),  // 6: Turquoise Cyan
    Color32::from_rgb(230, 126, 34),  // 7: Tangerine Orange
    Color32::from_rgb(232, 67, 147),  // 8: Rose Pink
    Color32::from_rgb(163, 203, 56),  // 9: Lime Green
];

pub fn tag_bit(tag_num: u8) -> TagMask {
    if (1..=9).contains(&tag_num) {
        1u16 << (tag_num - 1)
    } else {
        0
    }
}

pub fn mask_to_vec(mask: TagMask) -> Vec<u8> {
    let mut out = Vec::new();
    for t in 1u8..=9 {
        if (mask & tag_bit(t)) != 0 {
            out.push(t);
        }
    }
    out
}

pub fn vec_to_mask(tags: &[u8]) -> TagMask {
    let mut mask = 0u16;
    for &t in tags {
        mask |= tag_bit(t);
    }
    mask
}

#[derive(Debug, Clone)]
pub struct ImageEntry {
    pub id: u64,
    pub path: PathBuf,
    pub source_dir: PathBuf,
    pub folder_name: String,
    pub folder_order: usize,
    pub file_name: String,
    pub file_name_lower: String,
    pub file_size: u64,
    pub modified_secs: u64,
    pub tags: TagMask,
    pub dims: Option<(u32, u32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortBy {
    NameAsc,
    NameDesc,
    ModifiedDesc,
    ModifiedAsc,
    SizeDesc,
}

impl SortBy {
    pub fn label(self) -> &'static str {
        match self {
            SortBy::NameAsc => "文件名 ↑",
            SortBy::NameDesc => "文件名 ↓",
            SortBy::ModifiedDesc => "修改时间 ↓",
            SortBy::ModifiedAsc => "修改时间 ↑",
            SortBy::SizeDesc => "文件大小 ↓",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterMode {
    All,
    Untagged,
    Tags { mask: TagMask, match_all: bool },
}

#[derive(Debug, Clone)]
pub struct FilterState {
    pub mode: FilterMode,
    pub search_query: String,
    pub sort_by: SortBy,
}

impl Default for FilterState {
    fn default() -> Self {
        Self {
            mode: FilterMode::All,
            search_query: String::new(),
            sort_by: SortBy::NameAsc,
        }
    }
}

impl FilterState {
    pub fn matches(&self, entry: &ImageEntry) -> bool {
        if !self.search_query.is_empty() {
            let q = self.search_query.to_lowercase();
            if !entry.file_name_lower.contains(&q) {
                return false;
            }
        }
        match self.mode {
            FilterMode::All => true,
            FilterMode::Untagged => (entry.tags & ALL_TAGS_MASK) == 0,
            FilterMode::Tags { mask, match_all } => {
                if mask == 0 {
                    true
                } else if match_all {
                    (entry.tags & mask) == mask
                } else {
                    (entry.tags & mask) != 0
                }
            }
        }
    }
}

/// Normalize characters for Windows-like sorting (fullwidth ASCII punctuation such as `！`
/// maps to halfwidth `!` so `！标签分类` sorts at the very top of directory trees).
fn normalize_sort_char(c: char) -> char {
    match c {
        '\u{FF01}'..='\u{FF0F}'
        | '\u{FF1A}'..='\u{FF20}'
        | '\u{FF3B}'..='\u{FF40}'
        | '\u{FF5B}'..='\u{FF5E}' => char::from_u32((c as u32) - 0xFEE0).unwrap_or(c),
        _ => c.to_ascii_lowercase(),
    }
}

/// Natural filename comparison: "img_2.jpg" < "img_10.jpg" (case-insensitive).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ia = a.chars().peekable();
    let mut ib = b.chars().peekable();

    loop {
        match (ia.peek(), ib.peek()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(&ca), Some(&cb)) => {
                if ca.is_ascii_digit() && cb.is_ascii_digit() {
                    let mut sa = String::new();
                    while let Some(&c) = ia.peek() {
                        if c.is_ascii_digit() {
                            sa.push(c);
                            ia.next();
                        } else {
                            break;
                        }
                    }
                    let mut sb = String::new();
                    while let Some(&c) = ib.peek() {
                        if c.is_ascii_digit() {
                            sb.push(c);
                            ib.next();
                        } else {
                            break;
                        }
                    }
                    let ta = sa.trim_start_matches('0');
                    let tb = sb.trim_start_matches('0');
                    let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                    let len_ord = sa.len().cmp(&sb.len());
                    if len_ord != Ordering::Equal {
                        return len_ord;
                    }
                } else {
                    let na = normalize_sort_char(ca);
                    let nb = normalize_sort_char(cb);
                    let ord = na.cmp(&nb);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                    let la = ca.to_ascii_lowercase();
                    let lb = cb.to_ascii_lowercase();
                    if la != lb {
                        return la.cmp(&lb);
                    }
                    ia.next();
                    ib.next();
                }
            }
        }
    }
}

/// One undoable batch tag edit.
#[derive(Debug, Clone)]
pub struct TagUndoStep {
    pub changes: Vec<(u64, TagMask)>, // (entry_id, previous_mask)
}

#[derive(Debug, Default)]
pub struct SelectionState {
    pub selected_ids: HashSet<u64>,
    pub active_pos: Option<usize>,
    pub anchor_pos: Option<usize>,
}

impl SelectionState {
    pub fn clear(&mut self) {
        self.selected_ids.clear();
        self.active_pos = None;
        self.anchor_pos = None;
    }

    /// Select a single item by view index (resets anchor).
    pub fn select_single(&mut self, view_pos: usize, items: &[ImageEntry], view: &[usize]) {
        self.selected_ids.clear();
        if let Some(&idx) = view.get(view_pos) {
            self.selected_ids.insert(items[idx].id);
            self.active_pos = Some(view_pos);
            self.anchor_pos = Some(view_pos);
        } else {
            self.active_pos = None;
            self.anchor_pos = None;
        }
    }

    /// Handle Left Click with Ctrl / Shift modifiers.
    pub fn click_item(
        &mut self,
        view_pos: usize,
        ctrl: bool,
        shift: bool,
        items: &[ImageEntry],
        view: &[usize],
    ) {
        if view_pos >= view.len() {
            return;
        }
        let clicked_id = items[view[view_pos]].id;

        if shift {
            let anchor = self.anchor_pos.unwrap_or(view_pos).min(view.len() - 1);
            if !ctrl {
                self.selected_ids.clear();
            }
            let (lo, hi) = if anchor <= view_pos {
                (anchor, view_pos)
            } else {
                (view_pos, anchor)
            };
            for &idx in &view[lo..=hi] {
                self.selected_ids.insert(items[idx].id);
            }
            self.active_pos = Some(view_pos);
            self.anchor_pos = Some(anchor);
        } else if ctrl {
            if self.selected_ids.contains(&clicked_id) {
                self.selected_ids.remove(&clicked_id);
            } else {
                self.selected_ids.insert(clicked_id);
            }
            self.active_pos = Some(view_pos);
            self.anchor_pos = Some(view_pos);
        } else {
            self.select_single(view_pos, items, view);
        }
    }

    /// Keyboard navigation: Left/Right (delta = -1/+1) or Home/End with optional Shift range select.
    /// When Shift is held continuously with Right Arrow, anchor stays fixed while active_pos sweeps
    /// forward and every image in [anchor..=active] is selected; Shift+Left smoothly shrinks it back.
    pub fn move_to(
        &mut self,
        target_pos: usize,
        shift: bool,
        items: &[ImageEntry],
        view: &[usize],
    ) -> bool {
        if view.is_empty() {
            self.clear();
            return false;
        }
        let clamped = target_pos.min(view.len() - 1);
        let prev_active = self.active_pos;

        if shift {
            let anchor = self
                .anchor_pos
                .or(self.active_pos)
                .unwrap_or(0)
                .min(view.len() - 1);
            self.anchor_pos = Some(anchor);
            self.active_pos = Some(clamped);
            self.selected_ids.clear();
            let (lo, hi) = if anchor <= clamped {
                (anchor, clamped)
            } else {
                (clamped, anchor)
            };
            for &idx in &view[lo..=hi] {
                self.selected_ids.insert(items[idx].id);
            }
        } else {
            self.select_single(clamped, items, view);
        }

        prev_active != self.active_pos || shift
    }

    pub fn move_by(
        &mut self,
        delta: isize,
        shift: bool,
        items: &[ImageEntry],
        view: &[usize],
    ) -> bool {
        if view.is_empty() {
            self.clear();
            return false;
        }
        let cur = self.active_pos.unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, (view.len() as isize) - 1) as usize;
        self.move_to(next, shift, items, view)
    }

    pub fn select_all(&mut self, items: &[ImageEntry], view: &[usize]) {
        self.selected_ids.clear();
        for &idx in view {
            self.selected_ids.insert(items[idx].id);
        }
        if !view.is_empty() && self.active_pos.is_none() {
            self.active_pos = Some(0);
            self.anchor_pos = Some(0);
        }
    }

    /// Re-sync active_pos/anchor_pos after view_indices changes (e.g. filter or deletion).
    pub fn reconcile(&mut self, items: &[ImageEntry], view: &[usize], preferred_id: Option<u64>) {
        let valid_view_ids: HashSet<u64> = view.iter().map(|&idx| items[idx].id).collect();
        self.selected_ids.retain(|id| valid_view_ids.contains(id));

        if view.is_empty() {
            self.active_pos = None;
            self.anchor_pos = None;
            return;
        }

        if let Some(pid) = preferred_id {
            if let Some(pos) = view.iter().position(|&idx| items[idx].id == pid) {
                self.active_pos = Some(pos);
                self.anchor_pos = self.anchor_pos.map(|a| a.min(view.len() - 1)).or(Some(pos));
                if self.selected_ids.is_empty() {
                    self.selected_ids.insert(pid);
                }
                return;
            }
        }

        let fallback = self.active_pos.unwrap_or(0).min(view.len() - 1);
        self.active_pos = Some(fallback);
        self.anchor_pos = Some(fallback);
        if self.selected_ids.is_empty() {
            self.selected_ids.insert(items[view[fallback]].id);
        }
    }

    pub fn active_entry_index(&self, view: &[usize]) -> Option<usize> {
        self.active_pos.and_then(|p| view.get(p).copied())
    }

    /// Collect indices into `items` for all currently selected items (ordered by `view`).
    pub fn selected_item_indices(&self, items: &[ImageEntry], view: &[usize]) -> Vec<usize> {
        let mut out: Vec<usize> = view
            .iter()
            .copied()
            .filter(|&idx| self.selected_ids.contains(&items[idx].id))
            .collect();
        if out.is_empty() {
            if let Some(idx) = self.active_entry_index(view) {
                out.push(idx);
            }
        }
        out
    }
}

/// Apply multi-tag smart toggle for key `tag_num` (1..=9) across `target_indices`.
/// Rule: If ANY selected item lacks `tag_num`, ADD `tag_num` to ALL selected items.
/// Only if ALL selected items already have `tag_num`, REMOVE `tag_num` from all selected.
/// Returns `Some(TagUndoStep)` if anything changed.
pub fn apply_tag_smart(
    items: &mut [ImageEntry],
    target_indices: &[usize],
    tag_num: u8,
) -> Option<TagUndoStep> {
    let bit = tag_bit(tag_num);
    if bit == 0 || target_indices.is_empty() {
        return None;
    }
    let all_have = target_indices.iter().all(|&i| (items[i].tags & bit) != 0);
    let mut changes = Vec::with_capacity(target_indices.len());
    for &i in target_indices {
        let old = items[i].tags;
        let new = if all_have { old & !bit } else { old | bit };
        if new != old {
            changes.push((items[i].id, old));
            items[i].tags = new;
        }
    }
    if changes.is_empty() {
        None
    } else {
        Some(TagUndoStep { changes })
    }
}

/// Apply unique/exclusive single-tag mode for key `tag_num` (1..=9) across `target_indices`.
/// Rule: If ALL selected items ALREADY have exclusively `tag_num` (and no other tags),
/// clear their tags to 0 (toggle off). Otherwise replace all selected items' tags with ONLY `tag_num`.
pub fn apply_tag_exclusive(
    items: &mut [ImageEntry],
    target_indices: &[usize],
    tag_num: u8,
) -> Option<TagUndoStep> {
    let bit = tag_bit(tag_num);
    if bit == 0 || target_indices.is_empty() {
        return None;
    }
    let all_exact = target_indices.iter().all(|&i| items[i].tags == bit);
    let target_mask = if all_exact { 0 } else { bit };
    let mut changes = Vec::with_capacity(target_indices.len());
    for &i in target_indices {
        let old = items[i].tags;
        if old != target_mask {
            changes.push((items[i].id, old));
            items[i].tags = target_mask;
        }
    }
    if changes.is_empty() {
        None
    } else {
        Some(TagUndoStep { changes })
    }
}

/// Clear all tags (key `0`) across `target_indices`.
pub fn clear_tags(items: &mut [ImageEntry], target_indices: &[usize]) -> Option<TagUndoStep> {
    let mut changes = Vec::new();
    for &i in target_indices {
        let old = items[i].tags;
        if old != 0 {
            changes.push((items[i].id, old));
            items[i].tags = 0;
        }
    }
    if changes.is_empty() {
        None
    } else {
        Some(TagUndoStep { changes })
    }
}

/// Apply an undo step back onto `items`.
pub fn apply_undo(items: &mut [ImageEntry], step: TagUndoStep) -> usize {
    let id_to_idx: HashMap<u64, usize> = items
        .iter()
        .enumerate()
        .map(|(idx, e)| (e.id, idx))
        .collect();
    let mut count = 0;
    for (id, prev_mask) in step.changes {
        if let Some(&idx) = id_to_idx.get(&id) {
            items[idx].tags = prev_mask;
            count += 1;
        }
    }
    count
}

pub fn sort_view(items: &[ImageEntry], view: &mut [usize], sort_by: SortBy) {
    view.sort_by(|&a, &b| {
        let ea = &items[a];
        let eb = &items[b];
        match sort_by {
            SortBy::NameAsc => ea
                .folder_order
                .cmp(&eb.folder_order)
                .then_with(|| natural_cmp(&ea.file_name, &eb.file_name)),
            SortBy::NameDesc => eb
                .folder_order
                .cmp(&ea.folder_order)
                .then_with(|| natural_cmp(&eb.file_name, &ea.file_name)),
            SortBy::ModifiedDesc => eb
                .modified_secs
                .cmp(&ea.modified_secs)
                .then_with(|| natural_cmp(&ea.file_name, &eb.file_name))
                .then_with(|| ea.folder_order.cmp(&eb.folder_order)),
            SortBy::ModifiedAsc => ea
                .modified_secs
                .cmp(&eb.modified_secs)
                .then_with(|| natural_cmp(&ea.file_name, &eb.file_name))
                .then_with(|| ea.folder_order.cmp(&eb.folder_order)),
            SortBy::SizeDesc => eb
                .file_size
                .cmp(&ea.file_size)
                .then_with(|| natural_cmp(&ea.file_name, &eb.file_name))
                .then_with(|| ea.folder_order.cmp(&eb.folder_order)),
        }
    });
}

pub fn is_supported_image_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "bmp" | "gif" | "tif" | "tiff"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_items(n: usize) -> Vec<ImageEntry> {
        (0..n)
            .map(|i| ImageEntry {
                id: (i + 1) as u64,
                path: PathBuf::from(format!("img_{}.jpg", i + 1)),
                source_dir: PathBuf::from("."),
                folder_name: "dir".to_string(),
                folder_order: 0,
                file_name: format!("img_{}.jpg", i + 1),
                file_name_lower: format!("img_{}.jpg", i + 1),
                file_size: 1000,
                modified_secs: 1000,
                tags: 0,
                dims: None,
            })
            .collect()
    }

    #[test]
    fn test_shift_right_sweep_and_shrink_and_multi_tag() {
        let mut items = mk_items(10);
        let view: Vec<usize> = (0..10).collect();
        let mut sel = SelectionState::default();
        sel.select_single(2, &items, &view); // start at index 2

        // Hold Shift + Right 4 times -> selects 2,3,4,5,6
        for _ in 0..4 {
            sel.move_by(1, true, &items, &view);
        }
        assert_eq!(sel.active_pos, Some(6));
        assert_eq!(sel.anchor_pos, Some(2));
        assert_eq!(sel.selected_item_indices(&items, &view), vec![2, 3, 4, 5, 6]);

        // Overshot! Hold Shift + Left once -> shrinks back to 2,3,4,5
        sel.move_by(-1, true, &items, &view);
        assert_eq!(sel.active_pos, Some(5));
        assert_eq!(sel.selected_item_indices(&items, &view), vec![2, 3, 4, 5]);

        // Pre-tag item 2 with tag 1; then press 1 on [2,3,4,5] -> ALL 4 get tag 1 (NOT toggling 2 off!)
        items[2].tags = tag_bit(1);
        let target = sel.selected_item_indices(&items, &view);
        let step1 = apply_tag_smart(&mut items, &target, 1).unwrap();
        for i in 2..=5 {
            assert_eq!(items[i].tags, tag_bit(1));
        }

        // Press 2 -> multi-tag [1, 2] on all 4
        apply_tag_smart(&mut items, &target, 2).unwrap();
        for i in 2..=5 {
            assert_eq!(items[i].tags, tag_bit(1) | tag_bit(2));
        }

        // Press 1 again (now ALL have 1) -> removes 1, keeps 2
        apply_tag_smart(&mut items, &target, 1).unwrap();
        for i in 2..=5 {
            assert_eq!(items[i].tags, tag_bit(2));
        }

        // Undo step1 restores initial state of 3,4,5
        apply_undo(&mut items, step1);
        assert_eq!(items[3].tags, 0);
    }

    #[test]
    fn test_unique_tag_mode() {
        let mut items = mk_items(4);
        items[0].tags = tag_bit(1) | tag_bit(3);

        // Replace [1, 3] with sole [2]
        let step = apply_tag_exclusive(&mut items, &[0], 2).unwrap();
        assert_eq!(items[0].tags, tag_bit(2));

        // Pressing 2 again clears it
        apply_tag_exclusive(&mut items, &[0], 2).unwrap();
        assert_eq!(items[0].tags, 0);

        // Multi-select batch replace overwrites mixed tags to sole [1]
        items[0].tags = tag_bit(1);
        items[1].tags = tag_bit(2);
        items[2].tags = tag_bit(1) | tag_bit(4);
        apply_tag_exclusive(&mut items, &[0, 1, 2], 1).unwrap();
        assert_eq!(items[0].tags, tag_bit(1));
        assert_eq!(items[1].tags, tag_bit(1));
        assert_eq!(items[2].tags, tag_bit(1));

        // Undo restores original multi-tag [1, 3] on item 0
        apply_undo(&mut items, step);
        assert_eq!(items[0].tags, tag_bit(1) | tag_bit(3));
    }

    #[test]
    fn test_natural_sort() {
        let mut names = vec!["img_10.jpg", "img_2.jpg", "img_1.jpg", "img_20.jpg"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, vec!["img_1.jpg", "img_2.jpg", "img_10.jpg", "img_20.jpg"]);
    }

    #[test]
    fn test_natural_sort_fullwidth_classify_folder_first() {
        let mut names = vec!["测试文件夹", "abc", "01", "！标签分类"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, vec!["！标签分类", "01", "abc", "测试文件夹"]);
    }

    #[test]
    fn test_multi_folder_sort_view() {
        let mut items = mk_items(4);
        items[0].folder_order = 1;
        items[0].file_name = "a.jpg".into();
        items[0].file_size = 500;
        items[1].folder_order = 0;
        items[1].file_name = "z.jpg".into();
        items[1].file_size = 100;
        items[2].folder_order = 1;
        items[2].file_name = "b.jpg".into();
        items[2].file_size = 900;
        items[3].folder_order = 0;
        items[3].file_name = "a.jpg".into();
        items[3].file_size = 300;

        let mut view = vec![0, 1, 2, 3];
        sort_view(&items, &mut view, SortBy::NameAsc);
        assert_eq!(view, vec![3, 1, 0, 2]);

        sort_view(&items, &mut view, SortBy::SizeDesc);
        assert_eq!(view, vec![2, 0, 3, 1]);
    }
}
