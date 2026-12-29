use crate::storage::{log_warn, thumb_cache_path};
use crossbeam_channel::{unbounded, Receiver, Sender};
use egui::ColorImage;
use fast_image_resize::images::Image as FirImage;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

/// Fixed high-quality thumbnail decode target (longest edge).
/// Because thumbnails are decoded at 256px and GPU-scaled, resizing the album slider
/// from 64px to 260px is 100% instant (0ms) with zero re-decoding!
pub const THUMB_DECODE_MAX: u32 = 256;

/// Cap full-res preview textures at 4096px so OpenGL never hits GL_MAX_TEXTURE_SIZE.
pub const FULL_DECODE_MAX: u32 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeKind {
    Thumb,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    BufferThumb = 1,
    VisibleThumb = 2,
    FullPrefetch = 3,
    FullCurrent = 4,
}

#[derive(Debug, Clone)]
struct DecodeJob {
    priority: Priority,
    seq: u64,
    gen: u64,
    id: u64,
    kind: DecodeKind,
    path: PathBuf,
    file_size: u64,
    modified_secs: u64,
}

impl PartialEq for DecodeJob {
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority && self.seq == other.seq
    }
}
impl Eq for DecodeJob {}

impl PartialOrd for DecodeJob {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for DecodeJob {
    fn cmp(&self, other: &Self) -> Ordering {
        // Higher priority first; within same priority, newer request first (LIFO keeps viewport snappy!)
        self.priority
            .cmp(&other.priority)
            .then_with(|| self.seq.cmp(&other.seq))
    }
}

#[derive(Default)]
pub struct ViewportState {
    pub gen: u64,
    pub active_id: Option<u64>,
    pub prefetch_ids: HashSet<u64>,
    pub visible_thumb_ids: HashSet<u64>,
    pub buffer_thumb_ids: HashSet<u64>,
    pub use_disk_cache: bool,
}

pub struct DecodedResult {
    pub gen: u64,
    pub id: u64,
    pub kind: DecodeKind,
    pub image: Result<(ColorImage, (u32, u32)), String>,
}

struct QueueInner {
    heap: BinaryHeap<DecodeJob>,
    in_flight: HashSet<(u64, u8)>, // (id, kind_u8)
    seq_counter: u64,
    shutdown: bool,
}

pub struct DecodeEngine {
    queue: Arc<(Mutex<QueueInner>, Condvar)>,
    viewport: Arc<RwLock<ViewportState>>,
    rx: Receiver<DecodedResult>,
    shutdown_flag: Arc<AtomicBool>,
}

impl DecodeEngine {
    pub fn new(ctx: egui::Context) -> Self {
        let queue = Arc::new((
            Mutex::new(QueueInner {
                heap: BinaryHeap::new(),
                in_flight: HashSet::new(),
                seq_counter: 0,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let viewport = Arc::new(RwLock::new(ViewportState {
            use_disk_cache: true,
            ..Default::default()
        }));
        let (tx, rx): (Sender<DecodedResult>, Receiver<DecodedResult>) = unbounded();
        let shutdown_flag = Arc::new(AtomicBool::new(false));

        // 4..=6 workers: saturates local SSD and Gigabit SMB share without thrashing NAS random IOPS
        let cpus = thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        let worker_count = cpus.clamp(2, 6);

        for _ in 0..worker_count {
            let q = queue.clone();
            let vp = viewport.clone();
            let tx_w = tx.clone();
            let ctx_w = ctx.clone();
            let sd = shutdown_flag.clone();
            thread::spawn(move || worker_loop(q, vp, tx_w, ctx_w, sd));
        }

        Self {
            queue,
            viewport,
            rx,
            shutdown_flag,
        }
    }

    pub fn update_viewport(
        &self,
        gen: u64,
        active_id: Option<u64>,
        prefetch_ids: HashSet<u64>,
        visible_thumb_ids: HashSet<u64>,
        buffer_thumb_ids: HashSet<u64>,
        use_disk_cache: bool,
    ) {
        if let Ok(mut vp) = self.viewport.write() {
            let gen_changed = vp.gen != gen;
            vp.gen = gen;
            vp.active_id = active_id;
            vp.prefetch_ids = prefetch_ids;
            vp.visible_thumb_ids = visible_thumb_ids;
            vp.buffer_thumb_ids = buffer_thumb_ids;
            vp.use_disk_cache = use_disk_cache;

            if gen_changed {
                if let Ok(mut inner) = self.queue.0.lock() {
                    inner.heap.clear();
                    inner.in_flight.clear();
                }
            }
        }
    }

    pub fn request(
        &self,
        gen: u64,
        id: u64,
        kind: DecodeKind,
        priority: Priority,
        path: PathBuf,
        file_size: u64,
        modified_secs: u64,
    ) {
        let key = (id, kind_to_u8(kind));
        let (lock, cvar) = &*self.queue;
        if let Ok(mut inner) = lock.lock() {
            if inner.in_flight.contains(&key) {
                return;
            }
            inner.in_flight.insert(key);
            inner.seq_counter = inner.seq_counter.wrapping_add(1);
            let seq = inner.seq_counter;
            inner.heap.push(DecodeJob {
                priority,
                seq,
                gen,
                id,
                kind,
                path,
                file_size,
                modified_secs,
            });
            // Keep heap bounded if user scrolls insanely fast across 50,000 items
            if inner.heap.len() > 600 {
                let mut kept = BinaryHeap::with_capacity(300);
                for _ in 0..250 {
                    if let Some(j) = inner.heap.pop() {
                        kept.push(j);
                    }
                }
                while let Some(dropped) = inner.heap.pop() {
                    inner.in_flight.remove(&(dropped.id, kind_to_u8(dropped.kind)));
                }
                inner.heap = kept;
            }
            cvar.notify_one();
        }
    }

    pub fn try_recv(&self) -> Option<DecodedResult> {
        self.rx.try_recv().ok()
    }
}

impl Drop for DecodeEngine {
    fn drop(&mut self) {
        self.shutdown_flag.store(true, AtomicOrdering::Relaxed);
        let (lock, cvar) = &*self.queue;
        if let Ok(mut inner) = lock.lock() {
            inner.shutdown = true;
        }
        cvar.notify_all();
    }
}

fn kind_to_u8(k: DecodeKind) -> u8 {
    match k {
        DecodeKind::Thumb => 0,
        DecodeKind::Full => 1,
    }
}

fn is_job_still_relevant(job: &DecodeJob, vp: &ViewportState) -> bool {
    if job.gen != vp.gen {
        return false;
    }
    match job.kind {
        DecodeKind::Full => {
            vp.active_id == Some(job.id) || vp.prefetch_ids.contains(&job.id)
        }
        DecodeKind::Thumb => {
            vp.active_id == Some(job.id)
                || vp.visible_thumb_ids.contains(&job.id)
                || vp.buffer_thumb_ids.contains(&job.id)
        }
    }
}

fn worker_loop(
    queue: Arc<(Mutex<QueueInner>, Condvar)>,
    viewport: Arc<RwLock<ViewportState>>,
    tx: Sender<DecodedResult>,
    ctx: egui::Context,
    shutdown: Arc<AtomicBool>,
) {
    let mut resizer = Resizer::new();

    loop {
        let job = {
            let (lock, cvar) = &*queue;
            let mut inner = match lock.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            while inner.heap.is_empty() && !inner.shutdown {
                inner = match cvar.wait(inner) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            if inner.shutdown || shutdown.load(AtomicOrdering::Relaxed) {
                return;
            }
            inner.heap.pop()
        };

        let Some(job) = job else { continue };
        let key = (job.id, kind_to_u8(job.kind));

        // Preemption check BEFORE touching disk / SMB share X:\
        let (relevant, use_disk_cache) = match viewport.read() {
            Ok(vp) => (is_job_still_relevant(&job, &vp), vp.use_disk_cache),
            Err(_) => (false, false),
        };
        if !relevant {
            if let Ok(mut inner) = queue.0.lock() {
                inner.in_flight.remove(&key);
            }
            continue;
        }

        let res = match job.kind {
            DecodeKind::Thumb => decode_thumbnail(
                &job.path,
                job.file_size,
                job.modified_secs,
                use_disk_cache,
                &mut resizer,
            ),
            DecodeKind::Full => {
                let r = decode_full(&job.path, &mut resizer);
                if let Err(ref e) = r {
                    log_warn("decoder", format!("大图解码失败 ({}): {}", job.path.display(), e));
                }
                r
            }
        };

        if let Ok(mut inner) = queue.0.lock() {
            inner.in_flight.remove(&key);
        }

        // Discard result if folder changed while decoding
        let same_gen = viewport.read().map(|vp| vp.gen == job.gen).unwrap_or(false);
        if same_gen {
            let _ = tx.send(DecodedResult {
                gen: job.gen,
                id: job.id,
                kind: job.kind,
                image: res,
            });
            ctx.request_repaint();
        }
    }
}

fn is_jpeg_path(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|s| matches!(s.to_ascii_lowercase().as_str(), "jpg" | "jpeg"))
        .unwrap_or(false)
}

/// Fast SIMD RGBA decoding: uses zune-jpeg directly for JPEGs, falls back to `image` crate.
fn decode_rgba_bytes(path: &Path, raw: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    if is_jpeg_path(path) {
        let opts = DecoderOptions::new_fast().jpeg_set_out_colorspace(ColorSpace::RGBA);
        let mut decoder = JpegDecoder::new_with_options(raw, opts);
        if let Ok(pixels) = decoder.decode() {
            if let Some(info) = decoder.info() {
                let w = info.width as u32;
                let h = info.height as u32;
                if w > 0 && h > 0 && pixels.len() == (w as usize) * (h as usize) * 4 {
                    return Ok((pixels, w, h));
                }
            }
        }
    }

    let dyn_img = image::load_from_memory(raw).map_err(|e| format!("解码失败: {e}"))?;
    let rgba = dyn_img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((rgba.into_raw(), w, h))
}

fn resize_rgba_simd(
    rgba: Vec<u8>,
    src_w: u32,
    src_h: u32,
    max_edge: u32,
    resizer: &mut Resizer,
) -> Result<(Vec<u8>, u32, u32), String> {
    let longest = src_w.max(src_h);
    if longest <= max_edge {
        return Ok((rgba, src_w, src_h));
    }
    let scale = (max_edge as f32) / (longest as f32);
    let dst_w = ((src_w as f32) * scale).round().max(1.0) as u32;
    let dst_h = ((src_h as f32) * scale).round().max(1.0) as u32;

    let src_img = FirImage::from_vec_u8(src_w, src_h, rgba, PixelType::U8x4)
        .map_err(|e| format!("图像缓冲构建失败: {e}"))?;
    let mut dst_img = FirImage::new(dst_w, dst_h, PixelType::U8x4);
    let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
    resizer
        .resize(&src_img, &mut dst_img, &opts)
        .map_err(|e| format!("SIMD 缩放失败: {e}"))?;
    Ok((dst_img.into_vec(), dst_w, dst_h))
}

fn decode_thumbnail(
    path: &Path,
    file_size: u64,
    modified_secs: u64,
    use_disk_cache: bool,
    resizer: &mut Resizer,
) -> Result<(ColorImage, (u32, u32)), String> {
    // 1. Check local SSD thumbnail cache first (~0.3ms instead of SMB read + decode!)
    let cache_path = thumb_cache_path(path, file_size, modified_secs);
    if use_disk_cache {
        if let Ok(cached_bytes) = fs::read(&cache_path) {
            let opts = DecoderOptions::new_fast().jpeg_set_out_colorspace(ColorSpace::RGBA);
            let mut dec = JpegDecoder::new_with_options(&cached_bytes, opts);
            if let Ok(pixels) = dec.decode() {
                if let Some(info) = dec.info() {
                    let w = info.width as usize;
                    let h = info.height as usize;
                    if w > 0 && h > 0 && pixels.len() == w * h * 4 {
                        let color = ColorImage::from_rgba_unmultiplied([w, h], &pixels);
                        // Return (0,0) as dims sentinel so caller knows original full dims aren't from cache
                        return Ok((color, (0, 0)));
                    }
                }
            }
        }
    }

    // 2. Cache miss -> read file once, SIMD decode, SIMD resize to 256px max edge
    let raw = fs::read(path).map_err(|e| format!("读取失败: {e}"))?;
    let (rgba, orig_w, orig_h) = decode_rgba_bytes(path, &raw)?;
    let (thumb_rgba, tw, th) = resize_rgba_simd(rgba, orig_w, orig_h, THUMB_DECODE_MAX, resizer)?;

    // 3. Persist compact ~6KB JPEG thumbnail to local SSD cache (never touches X:\)
    if use_disk_cache {
        if let Some(parent) = cache_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        // Convert RGBA -> RGB for JPEG cache write
        let mut rgb = Vec::with_capacity((tw as usize) * (th as usize) * 3);
        for chunk in thumb_rgba.chunks_exact(4) {
            rgb.push(chunk[0]);
            rgb.push(chunk[1]);
            rgb.push(chunk[2]);
        }
        if let Some(img_buf) = image::RgbImage::from_raw(tw, th, rgb) {
            let mut out_buf = Vec::with_capacity(8192);
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out_buf, 82);
            if enc.encode_image(&img_buf).is_ok() {
                let _ = fs::write(&cache_path, &out_buf);
            }
        }
    }

    let color = ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], &thumb_rgba);
    Ok((color, (orig_w, orig_h)))
}

fn decode_full(path: &Path, resizer: &mut Resizer) -> Result<(ColorImage, (u32, u32)), String> {
    let raw = fs::read(path).map_err(|e| format!("读取失败: {e}"))?;
    let (rgba, orig_w, orig_h) = decode_rgba_bytes(path, &raw)?;
    let (final_rgba, fw, fh) = resize_rgba_simd(rgba, orig_w, orig_h, FULL_DECODE_MAX, resizer)?;
    let color = ColorImage::from_rgba_unmultiplied([fw as usize, fh as usize], &final_rgba);
    Ok((color, (orig_w, orig_h)))
}
