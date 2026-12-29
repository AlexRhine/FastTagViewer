use crate::model::{mask_to_vec, vec_to_mask, SortBy, TagMask};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static LOG_MUTEX: Mutex<()> = Mutex::new(());
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024; // 2 MB auto-rotation

#[repr(C)]
#[derive(Default)]
struct Win32SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[cfg(target_os = "windows")]
extern "system" {
    fn GetLocalTime(lp_system_time: *mut Win32SystemTime);
}

fn local_timestamp_string() -> String {
    #[cfg(target_os = "windows")]
    unsafe {
        let mut st = Win32SystemTime::default();
        GetLocalTime(&mut st);
        return format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            st.year, st.month, st.day, st.hour, st.minute, st.second, st.milliseconds
        );
    }
    #[cfg(not(target_os = "windows"))]
    {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("unix:{secs}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    FollowSystem,
    Dark,
    Light,
}

impl Default for ThemeMode {
    fn default() -> Self {
        ThemeMode::Dark
    }
}

impl ThemeMode {
    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::FollowSystem => "跟随系统",
            ThemeMode::Dark => "深色（护眼炭灰）",
            ThemeMode::Light => "浅色（护眼柔灰白）",
        }
    }
}

/// Stable 64-bit FNV-1a hash (fast, zero extra deps, deterministic across runs).
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub fn app_data_dir() -> PathBuf {
    let base = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("FastTagViewer")
}

pub fn tags_store_dir() -> PathBuf {
    app_data_dir().join("tags")
}

pub fn thumb_cache_dir() -> PathBuf {
    app_data_dir().join("thumb_cache")
}

pub fn logs_dir() -> PathBuf {
    app_data_dir().join("logs")
}

pub fn log_file_path() -> PathBuf {
    logs_dir().join("fast_tag_viewer.log")
}

pub fn write_log(level: &str, category: &str, message: &str) {
    let Ok(_guard) = LOG_MUTEX.lock() else {
        return;
    };
    let dir = logs_dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = log_file_path();
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() >= MAX_LOG_BYTES {
            let old = dir.join("fast_tag_viewer.old.log");
            let _ = fs::remove_file(&old);
            let _ = fs::rename(&path, &old);
        }
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let ts = local_timestamp_string();
        let clean_msg = message.replace('\r', " ").replace('\n', " | ");
        let _ = writeln!(file, "[{}] [{}] [{}] {}", ts, level, category, clean_msg);
        let _ = file.flush();
    }
}

pub fn log_info(category: &str, msg: impl AsRef<str>) {
    write_log("INFO", category, msg.as_ref());
}

pub fn log_warn(category: &str, msg: impl AsRef<str>) {
    write_log("WARN", category, msg.as_ref());
}

pub fn log_error(category: &str, msg: impl AsRef<str>) {
    write_log("ERROR", category, msg.as_ref());
}

/// Install a global panic hook that records any crash location, message, thread, and backtrace
/// into `%LOCALAPPDATA%\FastTagViewer\logs\fast_tag_viewer.log`.
pub fn install_panic_logger(app_version: &'static str) {
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread_name = thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Box<dyn Any>".to_string()
        };
        let bt = std::backtrace::Backtrace::force_capture();
        if let Ok(_guard) = LOG_MUTEX.lock() {
            let dir = logs_dir();
            let _ = fs::create_dir_all(&dir);
            let path = log_file_path();
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
                let ts = local_timestamp_string();
                let _ = writeln!(
                    file,
                    "\r\n==================== CRASH / PANIC (v{}) ====================",
                    app_version
                );
                let _ = writeln!(file, "Time    : {}", ts);
                let _ = writeln!(file, "Thread  : {}", thread_name);
                let _ = writeln!(file, "Location: {}", location);
                let _ = writeln!(file, "Message : {}", payload);
                let _ = writeln!(file, "Backtrace:\r\n{}", bt);
                let _ = writeln!(
                    file,
                    "===============================================================\r\n"
                );
                let _ = file.flush();
            }
        }
        prev_hook(info);
    }));
}

/// Write `bytes` atomically to `dest_path` using a unique temp file + brief retry loop
/// so Windows Defender / corporate EDR filter drivers (`ztsmtray` etc.) briefly scanning
/// `.json` files never trigger transient sharing-violation or access-denied errors.
fn write_file_atomic_with_retry(dest_path: &Path, bytes: &[u8]) -> Result<(), String> {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp = dest_path.with_extension(format!("json.{}.{}.tmp", pid, seq));
    fs::write(&tmp, bytes).map_err(|e| format!("写入临时文件失败: {e}"))?;

    let mut last_err = String::new();
    for attempt in 0..5 {
        if fs::rename(&tmp, dest_path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(dest_path);
        match fs::rename(&tmp, dest_path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = e.to_string();
                if attempt < 4 {
                    thread::sleep(Duration::from_millis(15 * (attempt + 1)));
                }
            }
        }
    }
    let _ = fs::remove_file(&tmp);
    Err(format!("替换文件失败: {last_err}"))
}

/// Canonical case-insensitive Windows path key: `X:\foo\bar\` -> `x:\foo\bar`, `X:\` -> `x:`
pub fn normalize_folder_key(folder: &Path) -> String {
    let s = folder.to_string_lossy().replace('/', "\\");
    s.trim_end_matches('\\').to_ascii_lowercase()
}

/// Clean display path for Windows (normalizes `/` -> `\`, uppercase drive letter, preserves `X:\`).
pub fn canonicalize_display_path(folder: &Path) -> PathBuf {
    let mut s = folder.to_string_lossy().replace('/', "\\");
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_lowercase() {
        let up = (bytes[0] as char).to_ascii_uppercase();
        s.replace_range(0..1, &up.to_string());
    }
    // Strip trailing backslashes except root like `X:\`
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    if s.len() == 2 && s.ends_with(':') {
        s.push('\\');
    }
    PathBuf::from(s)
}

pub fn folder_tag_file(folder: &Path) -> PathBuf {
    let norm = normalize_folder_key(folder);
    let h = fnv1a_64(norm.as_bytes());
    tags_store_dir().join(format!("{:016x}.json", h))
}

pub fn thumb_cache_path(path: &Path, file_size: u64, modified_secs: u64) -> PathBuf {
    let key = format!(
        "{}|{}|{}|v1",
        normalize_folder_key(path),
        file_size,
        modified_secs
    );
    let h = fnv1a_64(key.as_bytes());
    let shard = format!("{:02x}", (h & 0xFF) as u8);
    thumb_cache_dir().join(shard).join(format!("{:016x}.jpg", h))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderTagRecord {
    pub folder: String,
    pub updated_at: u64,
    pub tags: HashMap<String, Vec<u8>>,
}

/// Mode B: Load tag mappings for `folder` from `%LOCALAPPDATA%\FastTagViewer\tags\<hash>.json`.
/// Never creates or touches any file inside the user's image directory.
pub fn load_folder_tags(folder: &Path) -> HashMap<String, TagMask> {
    let path = folder_tag_file(folder);
    let Ok(text) = fs::read_to_string(&path) else {
        return HashMap::new();
    };
    let Ok(record) = serde_json::from_str::<FolderTagRecord>(&text) else {
        return HashMap::new();
    };
    let mut map = HashMap::with_capacity(record.tags.len());
    for (fname, vec_tags) in record.tags {
        let mask = vec_to_mask(&vec_tags);
        if mask != 0 {
            map.insert(fname, mask);
        }
    }
    map
}

/// Atomically persist tag mappings for `folder` into `%LOCALAPPDATA%\FastTagViewer\tags\`.
pub fn save_folder_tags(
    folder: &Path,
    entries_tags: &HashMap<String, TagMask>,
) -> Result<(), String> {
    let dir = tags_store_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建标签目录失败: {e}"))?;
    let path = folder_tag_file(folder);

    let mut clean: HashMap<String, Vec<u8>> = HashMap::new();
    for (name, &mask) in entries_tags {
        if mask != 0 {
            clean.insert(name.clone(), mask_to_vec(mask));
        }
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let record = FolderTagRecord {
        folder: folder.to_string_lossy().to_string(),
        updated_at: now,
        tags: clean,
    };

    let json = serde_json::to_string_pretty(&record).map_err(|e| format!("序列化失败: {e}"))?;
    if let Err(e) = write_file_atomic_with_retry(&path, json.as_bytes()) {
        log_error(
            "storage",
            format!("save_folder_tags 失败 ({}): {}", folder.display(), e),
        );
        return Err(e);
    }
    Ok(())
}

/// Merge new `(file_name, tag_mask)` pairs into a destination folder's Mode B tag store.
/// Used for automatic tag following when moving/copying/pasting/exporting files!
pub fn merge_folder_tags(dest_folder: &Path, additions: &[(String, TagMask)]) -> Result<(), String> {
    let non_empty: Vec<&(String, TagMask)> = additions.iter().filter(|(_, m)| *m != 0).collect();
    if non_empty.is_empty() {
        return Ok(());
    }
    let mut existing = load_folder_tags(dest_folder);
    for (fname, mask) in non_empty {
        existing.insert(fname.clone(), *mask);
    }
    save_folder_tags(dest_folder, &existing)
}

/// Remove filenames from a source folder's Mode B tag store (e.g. when moved out via Cut+Paste).
pub fn remove_folder_tags(src_folder: &Path, removed_names: &[String]) {
    if removed_names.is_empty() {
        return;
    }
    let mut existing = load_folder_tags(src_folder);
    let mut changed = false;
    for name in removed_names {
        if existing.remove(name).is_some() {
            changed = true;
        }
    }
    if changed {
        let _ = save_folder_tags(src_folder, &existing);
    }
}

pub fn export_tags_to_file(
    folder: &Path,
    dest_file: &Path,
    entries_tags: &HashMap<String, TagMask>,
) -> Result<usize, String> {
    let mut clean: HashMap<String, Vec<u8>> = HashMap::new();
    for (name, &mask) in entries_tags {
        if mask != 0 {
            clean.insert(name.clone(), mask_to_vec(mask));
        }
    }
    let count = clean.len();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let record = FolderTagRecord {
        folder: folder.to_string_lossy().to_string(),
        updated_at: now,
        tags: clean,
    };
    let json = serde_json::to_string_pretty(&record).map_err(|e| format!("序列化失败: {e}"))?;
    fs::write(dest_file, json.as_bytes()).map_err(|e| format!("导出失败: {e}"))?;
    Ok(count)
}

pub fn import_tags_from_file(src_file: &Path) -> Result<HashMap<String, TagMask>, String> {
    let text = fs::read_to_string(src_file).map_err(|e| format!("读取文件失败: {e}"))?;
    let record: FolderTagRecord =
        serde_json::from_str(&text).map_err(|e| format!("JSON 格式不正确: {e}"))?;
    let mut map = HashMap::with_capacity(record.tags.len());
    for (fname, vec_tags) in record.tags {
        let mask = vec_to_mask(&vec_tags);
        if mask != 0 {
            map.insert(fname, mask);
        }
    }
    Ok(map)
}

pub fn default_tag_keys() -> [String; 9] {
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

pub fn default_clear_tag_key() -> String {
    "0".into()
}

pub fn default_clear_tag_alt_key() -> String {
    "`".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub last_folder: Option<String>,
    pub thumb_size: f32,
    pub bottom_panel_height: f32,
    pub grid_panel_height: f32,
    pub album_multi_row: bool,
    pub left_panel_width: f32,
    pub show_left_panel: bool,
    pub auto_next_on_tag: bool,
    pub unique_tag_mode: bool,
    pub use_disk_thumb_cache: bool,
    pub sort_by: SortBy,
    pub theme_mode: ThemeMode,
    pub tag_names: [String; 9],
    pub tag_keys: [String; 9],
    pub clear_tag_key: String,
    pub clear_tag_key_alt: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            last_folder: None,
            thumb_size: 112.0,
            bottom_panel_height: 176.0,
            grid_panel_height: 350.0,
            album_multi_row: false,
            left_panel_width: 245.0,
            show_left_panel: true,
            auto_next_on_tag: false,
            unique_tag_mode: false,
            use_disk_thumb_cache: true,
            sort_by: SortBy::NameAsc,
            theme_mode: ThemeMode::FollowSystem,
            tag_names: [
                "1".into(),
                "2".into(),
                "3".into(),
                "4".into(),
                "5".into(),
                "6".into(),
                "7".into(),
                "8".into(),
                "9".into(),
            ],
            tag_keys: default_tag_keys(),
            clear_tag_key: default_clear_tag_key(),
            clear_tag_key_alt: default_clear_tag_alt_key(),
        }
    }
}

pub fn load_config() -> AppConfig {
    let path = app_data_dir().join("config.json");
    let Ok(text) = fs::read_to_string(&path) else {
        return AppConfig::default();
    };
    match serde_json::from_str(&text) {
        Ok(cfg) => cfg,
        Err(e) => {
            log_warn("config", format!("解析 config.json 失败，已使用默认配置: {e}"));
            AppConfig::default()
        }
    }
}

pub fn save_config(cfg: &AppConfig) {
    let dir = app_data_dir();
    if let Err(e) = fs::create_dir_all(&dir) {
        log_error("config", format!("创建配置目录失败: {e}"));
        return;
    }
    let path = dir.join("config.json");
    if let Ok(json) = serde_json::to_string_pretty(cfg) {
        if let Err(e) = write_file_atomic_with_retry(&path, json.as_bytes()) {
            log_error("config", format!("保存 config.json 失败: {e}"));
        }
    }
}

/// Periodically prune local SSD thumbnail cache if it grows beyond `max_bytes` (default 500 MB).
pub fn prune_thumb_cache_async(max_bytes: u64) {
    std::thread::spawn(move || {
        let root = thumb_cache_dir();
        if !root.exists() {
            return;
        }
        let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
        let mut total: u64 = 0;
        if let Ok(shards) = fs::read_dir(&root) {
            for shard in shards.flatten() {
                if let Ok(entries) = fs::read_dir(shard.path()) {
                    for entry in entries.flatten() {
                        if let Ok(meta) = entry.metadata() {
                            if meta.is_file() {
                                let len = meta.len();
                                let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
                                total += len;
                                files.push((entry.path(), len, mtime));
                            }
                        }
                    }
                }
            }
        }
        if total <= max_bytes {
            return;
        }
        files.sort_by_key(|x| x.2);
        let target = (max_bytes * 3) / 4;
        for (p, len, _) in files {
            if total <= target {
                break;
            }
            if fs::remove_file(&p).is_ok() {
                total = total.saturating_sub(len);
            }
        }
    });
}
