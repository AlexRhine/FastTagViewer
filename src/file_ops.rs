use crate::model::{is_supported_image_ext, mask_to_vec, TagMask};
use crate::storage::{load_folder_tags, merge_folder_tags, remove_folder_tags};
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

#[derive(Debug, Clone)]
pub struct FileOpTarget {
    pub id: u64,
    pub path: PathBuf,
    pub file_name: String,
    pub tags: TagMask,
}

#[derive(Debug, Clone)]
pub enum FileOpKind {
    MoveTo { dest_dir: PathBuf },
    CopyTo { dest_dir: PathBuf },
    PasteInto { dest_dir: PathBuf, is_cut: bool },
    ExportByTags { dest_root: PathBuf, move_files: bool, tag_names: [String; 9] },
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
            FileOpKind::ExportByTags { move_files: true, .. } => "按标签分目录移动",
            FileOpKind::ExportByTags { move_files: false, .. } => "按标签分目录复制",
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
        // Track (src_folder -> Vec<src_filename>) to clean old tag store on Cut+Paste from another folder
        let mut src_tag_removals: HashMap<PathBuf, Vec<String>> = HashMap::new();
        // Cache loaded tag stores of external source folders when pasting from clipboard
        let mut src_folder_tag_cache: HashMap<PathBuf, HashMap<String, TagMask>> = HashMap::new();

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
                                }
                                Err(e) => {
                                    failed += 1;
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
                            if effective_tags != 0 {
                                if let Some(fname) = dest_path.file_name().map(|s| s.to_string_lossy().to_string()) {
                                    dest_tag_additions
                                        .entry(dest_dir.clone())
                                        .or_default()
                                        .push((fname, effective_tags));
                                }
                            }
                            t.path.parent() != Some(dest_dir.as_path())
                        })
                    }
                    FileOpKind::CopyTo { dest_dir } => {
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
                                        if src_dir != dest_dir.as_path() {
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
                        .map(|_| true)
                        .map_err(|e| format!("永久删除失败: {e}")),
                    FileOpKind::ExportByTags {
                        dest_root,
                        move_files,
                        tag_names,
                    } => {
                        let tags = mask_to_vec(effective_tags);
                        let dirs: Vec<PathBuf> = if tags.is_empty() {
                            vec![dest_root.join("未打标")]
                        } else {
                            tags.into_iter()
                                .map(|num| {
                                    let custom = &tag_names[(num - 1) as usize];
                                    let folder = if custom.trim() == num.to_string() {
                                        format!("标签_{}", num)
                                    } else {
                                        format!("{}_{}", num, sanitize_folder_name(custom))
                                    };
                                    dest_root.join(folder)
                                })
                                .collect()
                        };

                        if *move_files {
                            let mut ok = Ok(true);
                            for extra_dir in dirs.iter().skip(1) {
                                match copy_file_safe(&t.path, extra_dir, &t.file_name) {
                                    Ok(dp) => {
                                        if effective_tags != 0 {
                                            if let Some(fnm) = dp.file_name().map(|s| s.to_string_lossy().to_string()) {
                                                dest_tag_additions
                                                    .entry(extra_dir.clone())
                                                    .or_default()
                                                    .push((fnm, effective_tags));
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        ok = Err(e);
                                        break;
                                    }
                                }
                            }
                            if ok.is_ok() {
                                ok = move_file_safe(&t.path, &dirs[0], &t.file_name).map(|dp| {
                                    if effective_tags != 0 {
                                        if let Some(fnm) = dp.file_name().map(|s| s.to_string_lossy().to_string()) {
                                            dest_tag_additions
                                                .entry(dirs[0].clone())
                                                .or_default()
                                                .push((fnm, effective_tags));
                                        }
                                    }
                                    t.path.parent() != Some(dirs[0].as_path())
                                });
                            }
                            ok
                        } else {
                            let mut ok = Ok(false);
                            for d in &dirs {
                                match copy_file_safe(&t.path, d, &t.file_name) {
                                    Ok(dp) => {
                                        if effective_tags != 0 {
                                            if let Some(fnm) = dp.file_name().map(|s| s.to_string_lossy().to_string()) {
                                                dest_tag_additions
                                                    .entry(d.clone())
                                                    .or_default()
                                                    .push((fnm, effective_tags));
                                            }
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
                        if errors.len() < 15 {
                            errors.push(format!("{}: {}", t.file_name, e));
                        }
                    }
                }
            }
        }

        // Persist automatic tag-following records to Mode B local store
        for (dest_dir, additions) in &dest_tag_additions {
            let _ = merge_folder_tags(dest_dir, additions);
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
