//! Thumbnail generation on background threads, with an on-disk cache.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader};
use ratatui::layout::Size;
use ratatui_image::picker::Picker;
use ratatui_image::protocol::Protocol;
use ratatui_image::Resize;

use crate::app::AppMsg;
use crate::icons::{self, Icon};

pub const THUMB_PX: u32 = 512;
const TOOL_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Icon only.
    Icon,
    /// Directly decodable image.
    Image,
    /// Video frame via ffmpeg.
    Video,
    /// Other formats ImageMagick can rasterize (PDF…).
    Magick,
}

/// Identifies one specific version of a file: (mtime, size).
pub type Key = (i128, u64);

pub struct Job {
    pub path: PathBuf,
    pub key: Key,
    pub generation: u64,
    pub source: Source,
    pub icon: Icon,
    pub cols: u16,
    pub rows: u16,
    /// Longest side, in pixels, of the image to produce.
    pub px: u32,
    /// Non-zero for a large preview; echoed back in [`Done`].
    pub tag: u64,
}

pub struct Done {
    pub path: PathBuf,
    pub key: Key,
    pub generation: u64,
    pub proto: Option<Protocol>,
    pub tag: u64,
}

struct Shared {
    queue: Mutex<Vec<Job>>,
    cv: Condvar,
    generation: AtomicU64,
    picker: RwLock<Picker>,
    bg: Option<[u8; 3]>,
    cache_dir: Option<PathBuf>,
}

pub struct Thumbs {
    shared: Arc<Shared>,
}

impl Thumbs {
    pub fn new(picker: Picker, bg: Option<[u8; 3]>, tx: Sender<AppMsg>) -> Self {
        let cache_dir = dirs::cache_dir().map(|d| d.join("clils").join("thumbs"));
        if let Some(d) = &cache_dir {
            let _ = std::fs::create_dir_all(d);
        }
        let shared = Arc::new(Shared {
            queue: Mutex::new(Vec::new()),
            cv: Condvar::new(),
            generation: AtomicU64::new(0),
            picker: RwLock::new(picker),
            bg,
            cache_dir,
        });
        let n = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(1, 4);
        for _ in 0..n {
            let shared = shared.clone();
            let tx = tx.clone();
            std::thread::spawn(move || worker(shared, tx));
        }
        Thumbs { shared }
    }

    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Relaxed)
    }

    /// Invalidates everything pending (folder, zoom or protocol change).
    pub fn bump(&self) -> u64 {
        self.shared.queue.lock().unwrap().clear();
        self.shared.generation.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn set_picker(&self, picker: Picker) {
        *self.shared.picker.write().unwrap() = picker;
    }

    /// Queues jobs; the first job of the most recent batch is served first.
    pub fn request(&self, mut jobs: Vec<Job>) {
        if jobs.is_empty() {
            return;
        }
        jobs.reverse();
        self.shared.queue.lock().unwrap().extend(jobs);
        self.shared.cv.notify_all();
    }
}

fn worker(shared: Arc<Shared>, tx: Sender<AppMsg>) {
    loop {
        let job = {
            let mut q = shared.queue.lock().unwrap();
            loop {
                if let Some(j) = q.pop() {
                    break j;
                }
                q = shared.cv.wait(q).unwrap();
            }
        };
        if job.generation != shared.generation.load(Ordering::Relaxed) {
            continue;
        }
        let proto = build(&shared, &job);
        let done = Done {
            path: job.path,
            key: job.key,
            generation: job.generation,
            proto,
            tag: job.tag,
        };
        if tx.send(AppMsg::Thumb(done)).is_err() {
            return;
        }
    }
}

fn build(shared: &Shared, job: &Job) -> Option<Protocol> {
    let picker = shared.picker.read().unwrap().clone();
    let fs = picker.font_size();
    let box_w = job.cols as u32 * fs.width as u32;
    let box_h = job.rows as u32 * fs.height as u32;

    let thumb = match job.source {
        Source::Icon => None,
        src => thumbnail(shared, &job.path, job.key, src, job.px),
    };
    let mut img = match thumb {
        Some(mut img) => {
            if job.source == Source::Video {
                let mut rgba = img.into_rgba8();
                icons::play_badge(&mut rgba);
                img = DynamicImage::ImageRgba8(rgba);
            }
            img
        }
        None if job.tag != 0 => return None, // a preview never falls back to an icon
        None => icons::draw(job.icon, box_w.min(box_h)),
    };
    if let Some(bg) = shared.bg {
        img = icons::flatten(img, bg);
    }
    picker
        .new_protocol(
            img,
            Size::new(job.cols, job.rows),
            // Thumbnails never grow past their real size; a preview fills the pane.
            if job.tag != 0 {
                Resize::Scale(Some(FilterType::Triangle))
            } else {
                Resize::Fit(Some(FilterType::Triangle))
            },
        )
        .ok()
}

fn cache_path(shared: &Shared, path: &Path, key: Key, px: u32) -> Option<PathBuf> {
    let dir = shared.cache_dir.as_ref()?;
    if path.starts_with(dir) {
        return None;
    }
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    key.hash(&mut h);
    if px != THUMB_PX {
        px.hash(&mut h);
    }
    Some(dir.join(format!("{:016x}.png", h.finish())))
}

fn thumbnail(
    shared: &Shared,
    path: &Path,
    key: Key,
    source: Source,
    px: u32,
) -> Option<DynamicImage> {
    let cache = cache_path(shared, path, key, px);
    if let Some(c) = &cache {
        if let Ok(img) = image::open(c) {
            return Some(img);
        }
    }
    // External tools write to a temp file that is then renamed, so another
    // thread never reads a half-written thumbnail.
    let tmp = cache.as_ref().map(|c| {
        c.with_extension(format!("{:?}.tmp.png", std::thread::current().id()).replace(['(', ')'], ""))
    });
    let via_tool = |tool: fn(&Path, &Path, u32) -> bool| -> Option<DynamicImage> {
        let (tmp, cache) = (tmp.as_ref()?, cache.as_ref()?);
        let ok = tool(path, tmp, px);
        let img = if ok { image::open(tmp).ok() } else { None };
        if img.is_some() {
            let _ = std::fs::rename(tmp, cache);
        } else {
            let _ = std::fs::remove_file(tmp);
        }
        img
    };
    match source {
        Source::Icon => None,
        Source::Video => via_tool(ffmpeg_frame),
        Source::Magick => via_tool(magick_render),
        Source::Image => match decode(path) {
            Some(img) => {
                if img.width() <= px && img.height() <= px {
                    return Some(img);
                }
                let small = img.thumbnail(px, px);
                if let (Some(tmp), Some(cache)) = (&tmp, &cache) {
                    if small.save(tmp).is_ok() {
                        let _ = std::fs::rename(tmp, cache);
                    }
                }
                Some(small)
            }
            // SVG, HEIC, etc.: let ImageMagick try.
            None => via_tool(magick_render),
        },
    }
}

/// Decodes honoring the EXIF orientation.
fn decode(path: &Path) -> Option<DynamicImage> {
    let reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    Some(img)
}

fn run(mut cmd: Command) -> bool {
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return false };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if start.elapsed() > TOOL_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(_) => return false,
        }
    }
}

fn ffmpeg_frame(src: &Path, out: &Path, px: u32) -> bool {
    let scale = format!("scale={px}:{px}:force_original_aspect_ratio=decrease");
    let attempt = |seek: Option<&str>| {
        let mut c = Command::new("ffmpeg");
        c.args(["-nostdin", "-v", "error", "-y"]);
        if let Some(s) = seek {
            c.args(["-ss", s]);
        }
        c.arg("-i").arg(src);
        c.args(["-frames:v", "1", "-vf", &scale, "-f", "image2", "-c:v", "png"]);
        c.arg(out);
        run(c) && out.metadata().map(|m| m.len() > 0).unwrap_or(false)
    };
    // A few seconds in usually avoids the initial fade from black; if the
    // video is shorter, take the first frame.
    attempt(Some("3")) || attempt(None)
}

fn magick_render(src: &Path, out: &Path, px: u32) -> bool {
    let mut input = src.as_os_str().to_owned();
    input.push("[0]");
    let mut c = Command::new("magick");
    c.arg("-density")
        .arg(if px > THUMB_PX { "150" } else { "96" })
        .arg(input);
    c.args(["-thumbnail", &format!("{px}x{px}"), "-background", "none"]);
    let mut dest = std::ffi::OsString::from("png:");
    dest.push(out);
    c.arg(dest);
    run(c) && out.metadata().map(|m| m.len() > 0).unwrap_or(false)
}
