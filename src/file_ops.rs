use crate::model::{is_supported_image_ext, mask_to_vec, TagMask};
use crate::storage::{
    canonicalize_display_path, load_folder_tags, log_error, merge_folder_tags,
    normalize_folder_key, remove_folder_tags,
};
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

pub const CLASSIFY_FOLDER_NAME: &str = "！标签分类";

/// Resolve `<base_dir>\！标签分类` (avoids double-nesting if `base_dir` is already named `！标签分类` or `!标签分类`).
pub fn resolve_classify_root(base_dir: &Path) -> PathBuf {
    let clean = canonicalize_display_path(base_dir);
    let already_classify = clean
        .file_name()
        .map(|n| {
            let s = n.to_string_lossy();
            s == CLASSIFY_FOLDER_NAME || s == "!标签分类"
        })
        .unwrap_or(false);
    if already_classify {
        clean
    } else {
        clean.join(CLASSIFY_FOLDER_NAME)
    }
}

fn same_dir(a: Option<&Path>, b: &Path) -> bool {
    a.map(|p| normalize_folder_key(p) == normalize_folder_key(b))
        .unwrap_or(false)
}

#[derive(Debug, Clone)]
pub struct FileOpTarget {
    pub id: u64,
    pub path: PathBuf,
    pub file_name: String,
    pub tags: TagMask,
}

#[derive(Debug, Clone)]
pub enum ClassifyDestMode {
    /// Create `！标签分类` inside each file's own source directory (`<src_dir>\！标签分类\<tag_dir>`)
    InSourceDir,
    /// Create `！标签分类` inside a user-picked directory (`<classify_root>\<tag_dir>`)
    CustomRoot { classify_root: PathBuf },
}

#[derive(Debug, Clone)]
pub enum FileOpKind {
    MoveTo { dest_dir: PathBuf },
    CopyTo { dest_dir: PathBuf },
    PasteInto { dest_dir: PathBuf, is_cut: bool },
    ClassifyByTags {
        dest_mode: ClassifyDestMode,
        move_files: bool,
        prefix_folder_name: bool,
        tag_names: [String; 9],
        ensure_roots: Vec<PathBuf>,
    },
    Trash,
    PermanentDelete,
}

impl FileOpKind {
    pub fn title(&self) -> &'static str {
        match self {
            FileOpKind::MoveTo { .. } => "批量移动",
            FileOpKind::CopyTo { .. } => "批量复制",
            FileOpKind::PasteInto { is_cut: true, .. } => "粘贴（剪切移动）",
            FileOpKind::PasteInto { is_cut: false, .. } => "粘贴（复制）",
            FileOpKind::ClassifyByTags { move_files: true, .. } => "快速标签归类（移动）",
            FileOpKind::ClassifyByTags { move_files: false, .. } => "快速标签归类（复制）",
            FileOpKind::Trash => "删除到回收站",
            FileOpKind::PermanentDelete => "彻底删除",
        }
    }
}

#[derive(Debug, Clone)]
pub enum FileOpUpdate {
    Progress { done: usize, total: usize, current: String },
    Finished {
        title: String,
        succeeded: usize,
        failed: usize,
        removed_ids: Vec<u64>,
        pasted_into_current: bool,
        refresh_tree_dirs: Vec<PathBuf>,
        errors: Vec<String>,
        cancelled: bool,
    },
}

pub struct ActiveFileOp {
    pub title: String,
    pub done: usize,
    pub total: usize,
    pub current: String,
    pub cancel: Arc<AtomicBool>,
    pub rx: Receiver<FileOpUpdate>,
}

fn sanitize_folder_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        "tag".to_string()
    } else {
        trimmed.to_string()
    }
}

fn unique_dest_path(dest_dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dest_dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let p = Path::new(file_name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(file_name);
    let ext = p.extension().and_then(|s| s.to_str());
    for i in 1..100_000 {
        let new_name = match ext {
            Some(e) => format!("{}_{}.{}", stem, i, e),
            None => format!("{}_{}", stem, i),
        };
        let next = dest_dir.join(new_name);
        if !next.exists() {
            return next;
        }
    }
    candidate
}

fn copy_file_safe(src: &Path, dest_dir: &Path, file_name: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(dest_dir).map_err(|e| format!("创建目录失败: {e}"))?;
    let dest = unique_dest_path(dest_dir, file_name);
    fs::copy(src, &dest).map_err(|e| format!("复制失败: {e}"))?;
    Ok(dest)
}

fn move_file_safe(src: &Path, dest_dir: &Path, file_name: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(dest_dir).map_err(|e| format!("创建目录失败: {e}"))?;
    if src.parent() == Some(dest_dir) {
        return Ok(src.to_path_buf());
    }
    let dest = unique_dest_path(dest_dir, file_name);
    if fs::rename(src, &dest).is_ok() {
        return Ok(dest);
    }
    let src_len = fs::metadata(src).map(|m| m.len()).unwrap_or(0);
    let copied = fs::copy(src, &dest).map_err(|e| format!("跨盘复制失败: {e}"))?;
    if src_len > 0 && copied != src_len {
        let _ = fs::remove_file(&dest);
        return Err("跨盘复制后文件大小不一致，已保留源文件".to_string());
    }
    fs::remove_file(src).map_err(|e| format!("复制成功但删除源文件失败: {e}"))?;
    Ok(dest)
}

/// Spawn a background file operation. Automatically follows/transfers Mode B tags
/// whenever images are moved, copied, pasted, or exported by tags!
pub fn spawn_file_op(
    kind: FileOpKind,
    targets: Vec<FileOpTarget>,
    ctx: egui::Context,
) -> ActiveFileOp {
    let title = kind.title().to_string();
    let total = targets.len();
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx): (Sender<FileOpUpdate>, Receiver<FileOpUpdate>) = unbounded();

    let cancel_bg = cancel.clone();
    let title_bg = title.clone();

    thread::spawn(move || {
        let mut succeeded = 0usize;
        let mut failed = 0usize;
        let mut removed_ids = Vec::new();
        let mut errors = Vec::new();
        let mut cancelled = false;
        let pasted_into_current = matches!(kind, FileOpKind::PasteInto { .. });

        // Track (dest_folder -> Vec<(dest_filename, tag_mask)>) for automatic tag following!
        let mut dest_tag_additions: HashMap<PathBuf, Vec<(String, TagMask)>> = HashMap::new();
        // Track (src_folder -> Vec<src_filename>) to clean old tag store on move/cut/delete
        let mut src_tag_removals: HashMap<PathBuf, Vec<String>> = HashMap::new();
        // Cache loaded tag stores of external source folders when pasting from clipboard
        let mut src_folder_tag_cache: HashMap<PathBuf, HashMap<String, TagMask>> = HashMap::new();
        // Track directories whose children changed (so left directory tree refreshes immediately)
        let mut refresh_tree_dirs: Vec<PathBuf> = Vec::new();
        let mut refresh_tree_keys: HashSet<String> = HashSet::new();
        let mut record_refresh_dir = |dir: &Path| {
            let clean = canonicalize_display_path(dir);
            let key = normalize_folder_key(&clean);
            if refresh_tree_keys.insert(key) {
                refresh_tree_dirs.push(clean);
            }
        };

        // Always create `！标签分类` directories upfront even when 0 tagged images are present
        if let FileOpKind::ClassifyByTags { ensure_roots, .. } = &kind {
            for root in ensure_roots {
                match fs::create_dir_all(root) {
                    Ok(()) => {
                        if let Some(parent) = root.parent() {
                            record_refresh_dir(parent);
                        }
                        record_refresh_dir(root);
                    }
                    Err(e) => {
                        failed += 1;
                        let msg = format!("{}: 创建目录失败: {e}", root.display());
                        log_error("file_ops", &msg);
                        if errors.len() < 15 {
                            errors.push(msg);
                        }
                    }
                }
            }
        }

        if matches!(kind, FileOpKind::Trash) {
            let chunk_size = 64usize;
            let mut done = 0usize;
            for chunk in targets.chunks(chunk_size) {
                if cancel_bg.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                let paths: Vec<&Path> = chunk.iter().map(|t| t.path.as_path()).collect();
                let label = chunk
                    .first()
                    .map(|t| t.file_name.clone())
                    .unwrap_or_default();
                let _ = tx.send(FileOpUpdate::Progress {
                    done,
                    total,
                    current: label,
                });
                ctx.request_repaint();

                match trash::delete_all(&paths) {
                    Ok(()) => {
                        succeeded += chunk.len();
                        for t in chunk {
                            removed_ids.push(t.id);
                            if let Some(src_dir) = t.path.parent() {
                                src_tag_removals
                                    .entry(src_dir.to_path_buf())
                                    .or_default()
                                    .push(t.file_name.clone());
                            }
                        }
                    }
                    Err(_) => {
                        for t in chunk {
                            if cancel_bg.load(Ordering::Relaxed) {
                                cancelled = true;
                                break;
                            }
                            match trash::delete(&t.path) {
                                Ok(()) => {
                                    succeeded += 1;
                                    removed_ids.push(t.id);
                                    if let Some(src_dir) = t.path.parent() {
                                        src_tag_removals
                                            .entry(src_dir.to_path_buf())
                                            .or_default()
                                            .push(t.file_name.clone());
                                    }
                                }
                                Err(e) => {
                                    failed += 1;
                                    let msg = format!("{} -> 回收站失败: {}", t.path.display(), e);
                                    log_error("file_ops", &msg);
                                    if errors.len() < 15 {
                                        errors.push(format!("{}: {}", t.file_name, e));
                                    }
                                }
                            }
                        }
                    }
                }
                done += chunk.len();
            }
        } else {
            for (idx, t) in targets.iter().enumerate() {
                if cancel_bg.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                if idx % 4 == 0 || idx + 1 == total {
                    let _ = tx.send(FileOpUpdate::Progress {
                        done: idx,
                        total,
                        current: t.file_name.clone(),
                    });
                    ctx.request_repaint();
                }

                // Resolve effective tags (if PasteInto from clipboard, look up source folder's Mode B tags!)
                let effective_tags = if t.tags != 0 {
                    t.tags
                } else if matches!(kind, FileOpKind::PasteInto { .. }) {
                    if let Some(src_dir) = t.path.parent() {
                        let map = src_folder_tag_cache
                            .entry(src_dir.to_path_buf())
                            .or_insert_with(|| load_folder_tags(src_dir));
                        map.get(&t.file_name).copied().unwrap_or(0)
                    } else {
                        0
                    }
                } else {
                    0
                };

                let res: Result<bool, String> = match &kind {
                    FileOpKind::MoveTo { dest_dir } => {
                        move_file_safe(&t.path, dest_dir, &t.file_name).map(|dest_path| {
                            if let Some(parent) = dest_dir.parent() {
                                record_refresh_dir(parent);
                            }
                            record_refresh_dir(dest_dir);
                            let moved = !same_dir(t.path.parent(), dest_dir);
                            if effective_tags != 0 {
                                if let Some(fname) = dest_path.file_name().map(|s| s.to_string_lossy().to_string()) {
                                    dest_tag_additions
                                        .entry(dest_dir.clone())
                                        .or_default()
                                        .push((fname, effective_tags));
                                }
                            }
                            if moved {
                                if let Some(src_dir) = t.path.parent() {
                                    src_tag_removals
                                        .entry(src_dir.to_path_buf())
                                        .or_default()
                                        .push(t.file_name.clone());
                                }
                            }
                            moved
                        })
                    }
                    FileOpKind::CopyTo { dest_dir } => {
                        copy_file_safe(&t.path, dest_dir, &t.file_name).map(|dest_path| {
                            if let Some(parent) = dest_dir.parent() {
                                record_refresh_dir(parent);
                            }
                            record_refresh_dir(dest_dir);
                            if effective_tags != 0 {
                                if let Some(fname) = dest_path.file_name().map(|s| s.to_string_lossy().to_string()) {
                                    dest_tag_additions
                                        .entry(dest_dir.clone())
                                        .or_default()
                                        .push((fname, effective_tags));
                                }
                            }
                            false
                        })
                    }
                    FileOpKind::PasteInto { dest_dir, is_cut } => {
                        if !t.path.is_file() {
                            Err("源文件不存在或不是文件".to_string())
                        } else {
                            let ext = t.path.extension().and_then(|s| s.to_str()).unwrap_or("");
                            if !is_supported_image_ext(ext) {
                                Err("跳过非图片文件".to_string())
                            } else if *is_cut {
                                move_file_safe(&t.path, dest_dir, &t.file_name).map(|dest_path| {
                                    if effective_tags != 0 {
                                        if let Some(fname) = dest_path.file_name().map(|s| s.to_string_lossy().to_string()) {
                                            dest_tag_additions
                                                .entry(dest_dir.clone())
                                                .or_default()
                                                .push((fname, effective_tags));
                                        }
                                    }
                                    if let Some(src_dir) = t.path.parent() {
                                        if !same_dir(Some(src_dir), dest_dir) {
                                            src_tag_removals
                                                .entry(src_dir.to_path_buf())
                                                .or_default()
                                                .push(t.file_name.clone());
                                        }
                                    }
                                    false
                                })
                            } else {
                                copy_file_safe(&t.path, dest_dir, &t.file_name).map(|dest_path| {
                                    if effective_tags != 0 {
                                        if let Some(fname) = dest_path.file_name().map(|s| s.to_string_lossy().to_string()) {
                                            dest_tag_additions
                                                .entry(dest_dir.clone())
                                                .or_default()
                                                .push((fname, effective_tags));
                                        }
                                    }
                                    false
                                })
                            }
                        }
                    }
                    FileOpKind::PermanentDelete => fs::remove_file(&t.path)
                        .map(|_| {
                            if let Some(src_dir) = t.path.parent() {
                                src_tag_removals
                                    .entry(src_dir.to_path_buf())
                                    .or_default()
                                    .push(t.file_name.clone());
                            }
                            true
                        })
                        .map_err(|e| format!("永久删除失败: {e}")),
                    FileOpKind::ClassifyByTags {
                        dest_mode,
                        move_files,
                        prefix_folder_name,
                        tag_names,
                        ..
                    } => {
                        let tags = mask_to_vec(effective_tags);
                        if tags.is_empty() {
                            // Never classify untagged images into any folder!
                            Ok(false)
                        } else {
                            let classify_root_res: Result<PathBuf, String> = match dest_mode {
                                ClassifyDestMode::InSourceDir => match t.path.parent() {
                                    Some(src_dir) => Ok(resolve_classify_root(src_dir)),
                                    None => Err("无法获取源文件所在目录".to_string()),
                                },
                                ClassifyDestMode::CustomRoot { classify_root } => {
                                    Ok(classify_root.clone())
                                }
                            };

                            let dest_file_name = if *prefix_folder_name {
                                let folder_prefix = t
                                    .path
                                    .parent()
                                    .and_then(|p| p.file_name())
                                    .map(|s| sanitize_folder_name(&s.to_string_lossy()))
                                    .unwrap_or_default();
                                if folder_prefix.is_empty() {
                                    t.file_name.clone()
                                } else {
                                    format!("{}_{}", folder_prefix, t.file_name)
                                }
                            } else {
                                t.file_name.clone()
                            };

                            classify_root_res.and_then(|classify_root| {
                                fs::create_dir_all(&classify_root)
                                    .map_err(|e| format!("创建分类目录失败: {e}"))?;
                                if let Some(parent) = classify_root.parent() {
                                    record_refresh_dir(parent);
                                }
                                record_refresh_dir(&classify_root);

                                let dirs: Vec<PathBuf> = tags
                                    .into_iter()
                                    .map(|num| {
                                        let custom = &tag_names[(num - 1) as usize];
                                        let folder = if custom.trim() == num.to_string() {
                                            format!("标签_{}", num)
                                        } else {
                                            format!("{}_{}", num, sanitize_folder_name(custom))
                                        };
                                        classify_root.join(folder)
                                    })
                                    .collect();

                                if *move_files {
                                    let mut ok = Ok(false);
                                    for extra_dir in dirs.iter().skip(1) {
                                        if same_dir(t.path.parent(), extra_dir) {
                                            continue;
                                        }
                                        match copy_file_safe(&t.path, extra_dir, &dest_file_name) {
                                            Ok(dp) => {
                                                if let Some(fnm) = dp.file_name().map(|s| s.to_string_lossy().to_string()) {
                                                    dest_tag_additions
                                                        .entry(extra_dir.clone())
                                                        .or_default()
                                                        .push((fnm, effective_tags));
                                                }
                                            }
                                            Err(e) => {
                                                ok = Err(e);
                                                break;
                                            }
                                        }
                                    }
                                    if ok.is_ok() {
                                        if same_dir(t.path.parent(), &dirs[0]) {
                                            ok = Ok(false);
                                        } else {
                                            ok = move_file_safe(&t.path, &dirs[0], &dest_file_name).map(|dp| {
                                                if let Some(fnm) = dp.file_name().map(|s| s.to_string_lossy().to_string()) {
                                                    dest_tag_additions
                                                        .entry(dirs[0].clone())
                                                        .or_default()
                                                        .push((fnm, effective_tags));
                                                }
                                                if let Some(src_dir) = t.path.parent() {
                                                    src_tag_removals
                                                        .entry(src_dir.to_path_buf())
                                                        .or_default()
                                                        .push(t.file_name.clone());
                                                }
                                                true
                                            });
                                        }
                                    }
                                    ok
                                } else {
                                    let mut ok = Ok(false);
                                    for d in &dirs {
                                        if same_dir(t.path.parent(), d) {
                                            continue;
                                        }
                                        match copy_file_safe(&t.path, d, &dest_file_name) {
                                            Ok(dp) => {
                                                if let Some(fnm) = dp.file_name().map(|s| s.to_string_lossy().to_string()) {
                                                    dest_tag_additions
                                                        .entry(d.clone())
                                                        .or_default()
                                                        .push((fnm, effective_tags));
                                                }
                                            }
                                            Err(e) => {
                                                ok = Err(e);
                                                break;
                                            }
                                        }
                                    }
                                    ok
                                }
                            })
                        }
                    }
                    FileOpKind::Trash => unreachable!(),
                };

                match res {
                    Ok(removed_from_src) => {
                        succeeded += 1;
                        if removed_from_src {
                            removed_ids.push(t.id);
                        }
                    }
                    Err(e) => {
                        failed += 1;
                        log_error(
                            "file_ops",
                            format!("{} ({}): {}", title_bg, t.path.display(), e),
                        );
                        if errors.len() < 15 {
                            errors.push(format!("{}: {}", t.file_name, e));
                        }
                    }
                }
            }
        }

        // Persist automatic tag-following records to Mode B local store
        for (dest_dir, additions) in &dest_tag_additions {
            if let Err(e) = merge_folder_tags(dest_dir, additions) {
                log_error(
                    "file_ops",
                    format!("同步目标目录标签失败 ({}): {}", dest_dir.display(), e),
                );
            }
        }
        for (src_dir, removed_names) in &src_tag_removals {
            remove_folder_tags(src_dir, removed_names);
        }

        let _ = tx.send(FileOpUpdate::Finished {
            title: title_bg,
            succeeded,
            failed,
            removed_ids,
            pasted_into_current,
            refresh_tree_dirs,
            errors,
            cancelled,
        });
        ctx.request_repaint();
    });

    ActiveFileOp {
        title,
        done: 0,
        total,
        current: String::new(),
        cancel,
        rx,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::tag_bit;
    use crate::storage::folder_tag_file;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ftv_test_{}_{}", label, nanos));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn default_names() -> [String; 9] {
        [
            "1".into(),
            "2".into(),
            "3".into(),
            "4".into(),
            "5".into(),
            "6".into(),
            "7".into(),
            "8".into(),
            "9".into(),
        ]
    }

    #[test]
    fn test_resolve_classify_root() {
        let base = PathBuf::from(r"D:\Photos\BatchA");
        assert_eq!(
            resolve_classify_root(&base),
            PathBuf::from(r"D:\Photos\BatchA\！标签分类")
        );
        let already_fw = PathBuf::from(r"D:\Photos\BatchA\！标签分类");
        assert_eq!(resolve_classify_root(&already_fw), already_fw);
        let already_hw = PathBuf::from(r"D:\Photos\BatchA\!标签分类");
        assert_eq!(resolve_classify_root(&already_hw), already_hw);
    }

    #[test]
    fn test_classify_in_source_dir_and_custom_root() {
        let root = make_temp_dir("classify");
        let dir_a = root.join("folder_a");
        let dir_b = root.join("folder_b");
        let custom_out = root.join("picked_out");
        fs::create_dir_all(&dir_a).unwrap();
        fs::create_dir_all(&dir_b).unwrap();
        fs::create_dir_all(&custom_out).unwrap();

        let a_tag1 = dir_a.join("same.jpg");
        let a_untagged = dir_a.join("keep_me.jpg");
        let b_tag1 = dir_b.join("same.jpg");
        fs::write(&a_tag1, b"aaa").unwrap();
        fs::write(&a_untagged, b"unt").unwrap();
        fs::write(&b_tag1, b"bbb").unwrap();

        // 1. Copy to custom root across 2 folders with duplicate filenames
        let targets_copy = vec![
            FileOpTarget {
                id: 1,
                path: a_tag1.clone(),
                file_name: "same.jpg".into(),
                tags: tag_bit(1),
            },
            FileOpTarget {
                id: 2,
                path: a_untagged.clone(),
                file_name: "keep_me.jpg".into(),
                tags: 0,
            },
            FileOpTarget {
                id: 3,
                path: b_tag1.clone(),
                file_name: "same.jpg".into(),
                tags: tag_bit(1),
            },
        ];
        let custom_root = resolve_classify_root(&custom_out);
        let op1 = spawn_file_op(
            FileOpKind::ClassifyByTags {
                dest_mode: ClassifyDestMode::CustomRoot {
                    classify_root: custom_root.clone(),
                },
                move_files: false,
                prefix_folder_name: false,
                tag_names: default_names(),
                ensure_roots: vec![custom_root.clone()],
            },
            targets_copy,
            egui::Context::default(),
        );
        let mut finished1 = None;
        for msg in op1.rx {
            if let FileOpUpdate::Finished { removed_ids, failed, .. } = msg {
                finished1 = Some((removed_ids, failed));
            }
        }
        let (removed1, failed1) = finished1.unwrap();
        assert_eq!(failed1, 0);
        assert!(removed1.is_empty());
        assert!(a_tag1.exists());
        assert!(b_tag1.exists());
        assert!(a_untagged.exists());
        let tag1_dir = custom_root.join("标签_1");
        assert!(tag1_dir.join("same.jpg").exists());
        assert!(tag1_dir.join("same_1.jpg").exists());
        assert!(!custom_root.join("未打标").exists());
        let saved_custom = load_folder_tags(&tag1_dir);
        assert_eq!(saved_custom.get("same.jpg").copied(), Some(tag_bit(1)));
        assert_eq!(saved_custom.get("same_1.jpg").copied(), Some(tag_bit(1)));

        // 2. Move in source dirs (each source dir gets its own `！标签分类`, untagged stays untouched)
        let root_a = resolve_classify_root(&dir_a);
        let root_b = resolve_classify_root(&dir_b);
        let targets_move = vec![
            FileOpTarget {
                id: 1,
                path: a_tag1.clone(),
                file_name: "same.jpg".into(),
                tags: tag_bit(1),
            },
            FileOpTarget {
                id: 2,
                path: a_untagged.clone(),
                file_name: "keep_me.jpg".into(),
                tags: 0,
            },
            FileOpTarget {
                id: 3,
                path: b_tag1.clone(),
                file_name: "same.jpg".into(),
                tags: tag_bit(1),
            },
        ];
        let op2 = spawn_file_op(
            FileOpKind::ClassifyByTags {
                dest_mode: ClassifyDestMode::InSourceDir,
                move_files: true,
                prefix_folder_name: false,
                tag_names: default_names(),
                ensure_roots: vec![root_a.clone(), root_b.clone()],
            },
            targets_move,
            egui::Context::default(),
        );
        let mut finished2 = None;
        for msg in op2.rx {
            if let FileOpUpdate::Finished { removed_ids, failed, .. } = msg {
                finished2 = Some((removed_ids, failed));
            }
        }
        let (mut removed2, failed2) = finished2.unwrap();
        removed2.sort();
        assert_eq!(failed2, 0);
        assert_eq!(removed2, vec![1, 3]);
        assert!(!a_tag1.exists());
        assert!(!b_tag1.exists());
        assert!(a_untagged.exists());
        assert!(root_a.join("标签_1").join("same.jpg").exists());
        assert!(root_b.join("标签_1").join("same.jpg").exists());

        // 3. Ensure `！标签分类` is still created even with zero targets
        let empty_dir = root.join("empty_src");
        fs::create_dir_all(&empty_dir).unwrap();
        let empty_classify = resolve_classify_root(&empty_dir);
        let op3 = spawn_file_op(
            FileOpKind::ClassifyByTags {
                dest_mode: ClassifyDestMode::InSourceDir,
                move_files: true,
                prefix_folder_name: false,
                tag_names: default_names(),
                ensure_roots: vec![empty_classify.clone()],
            },
            vec![],
            egui::Context::default(),
        );
        for _ in op3.rx {}
        assert!(empty_classify.is_dir());

        // 4. Merged classification with folder-name prefix enabled
        let merged_prefixed_out = root.join("merged_prefixed");
        let merged_prefixed_root = resolve_classify_root(&merged_prefixed_out);
        let op4 = spawn_file_op(
            FileOpKind::ClassifyByTags {
                dest_mode: ClassifyDestMode::CustomRoot {
                    classify_root: merged_prefixed_root.clone(),
                },
                move_files: false,
                prefix_folder_name: true,
                tag_names: default_names(),
                ensure_roots: vec![merged_prefixed_root.clone()],
            },
            vec![
                FileOpTarget {
                    id: 10,
                    path: root_a.join("标签_1").join("same.jpg"),
                    file_name: "same.jpg".into(),
                    tags: tag_bit(1),
                },
            ],
            egui::Context::default(),
        );
        for _ in op4.rx {}
        assert!(merged_prefixed_root
            .join("标签_1")
            .join("标签_1_same.jpg")
            .exists());
        let _ = fs::remove_file(folder_tag_file(&merged_prefixed_root.join("标签_1")));

        // Cleanup temp dirs and test tag JSON files
        for p in [
            &dir_a,
            &dir_b,
            &root_a.join("标签_1"),
            &root_b.join("标签_1"),
            &tag1_dir,
        ] {
            let _ = fs::remove_file(folder_tag_file(p));
        }
        let _ = fs::remove_dir_all(&root);
    }
}
