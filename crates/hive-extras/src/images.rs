//! Smaller copies of pictures, made the first time someone asks for one.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use hive_admin::{Ctx, Job, Plugin, PluginInfo, Screen, Setting};
use hive_core::{HttpError, Method, Response, header, request};
use hive_static::{find_file, send_file};
use image::codecs::{jpeg::JpegDecoder, png::PngDecoder};
use image::{DynamicImage, ImageDecoder, Limits, imageops::FilterType};
use moxcms::{ColorProfile, Layout, TransformOptions};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

/// The widths there are. With every number possible, someone could fill the disk.
const WIDTHS: &[u32] = &[320, 480, 640, 800, 1200, 1600, 2000, 2800];
/// Larger ones than this are left alone.
const MOST_BYTES: u64 = 60 * 1024 * 1024;
const MOST_PIXELS: u32 = 16_000;
/// Copies are made again if someone still asks for them.
const KEEP: Duration = Duration::from_secs(90 * 24 * 60 * 60);
/// How long a visitor waits for their turn before getting the original.
const PATIENCE: Duration = Duration::from_secs(10);

/// Sends smaller copies of the JPEG and PNG pictures in the folders you name: as WebP, not wider than
/// needed, and without what the camera wrote in them, such as the place.
///
/// ```ignore
/// // The folder for the copies, which can be thrown away at any time.
/// Admin::new().plugin(Images::new("data/images").folder("/uploads", "data/uploads"))
/// ```
///
/// The addresses stay the same. For a smaller one, add a width: `/uploads/fern.jpg?w=640`. The originals
/// are never changed. Only name folders that every visitor may see: these pictures are sent before your
/// app is asked.
pub struct Images {
    copies: PathBuf,
    folders: Vec<(String, PathBuf)>,
    /// Making one takes a processor and memory.
    turns: Arc<Semaphore>,
}

impl Images {
    /// The folder for the copies.
    pub fn new(copies: impl Into<PathBuf>) -> Self {
        Self {
            copies: copies.into(),
            folders: Vec::new(),
            turns: Arc::new(Semaphore::new(2)),
        }
    }

    /// Pictures at this address come from this folder: `.folder("/uploads", "data/uploads")`.
    pub fn folder(mut self, address: &str, folder: impl Into<PathBuf>) -> Self {
        let address = format!("/{}/", address.trim_matches('/')).replace("//", "/");
        self.folders.push((address, folder.into()));
        self
    }

    /// The picture at this address, if it is in one of the folders.
    async fn original(&self, path: &str) -> Option<PathBuf> {
        let path = percent_encoding::percent_decode_str(path)
            .decode_utf8()
            .ok()?;
        kind(Path::new(&*path))?;
        for (address, folder) in &self.folders {
            if let Some(name) = path.strip_prefix(address.as_str())
                && let Ok(file) = find_file(folder, name).await
            {
                return Some(file);
            }
        }
        None
    }

    /// The copy to send. `None`: the original is better.
    async fn copy(&self, file: PathBuf, width: u32, quality: f32) -> io::Result<Option<PathBuf>> {
        let about = tokio::fs::metadata(&file).await?;
        if about.len() > MOST_BYTES || !about.is_file() {
            return Ok(None);
        }
        let changed = about.modified()?.duration_since(SystemTime::UNIX_EPOCH);
        let changed = changed.map_or(0, |d| d.as_nanos());
        let mut hash = Sha256::new();
        hash.update(file.as_os_str().as_encoded_bytes());
        hash.update(format!("\0{} {changed} {width} {quality}", about.len()));
        let hash: String = hash.finalize()[..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let copy = self.copies.join(format!("{hash}-{}.webp", about.len()));
        let none = copy.with_extension("none");
        let exists = |path: PathBuf| async move { tokio::fs::try_exists(path).await };
        if exists(copy.clone()).await? {
            return Ok(Some(copy));
        }
        if exists(none.clone()).await? {
            return Ok(None);
        }

        let turn = Arc::clone(&self.turns).acquire_owned();
        let Ok(Ok(turn)) = tokio::time::timeout(PATIENCE, turn).await else {
            return Ok(None);
        };
        let work = move || -> io::Result<Option<PathBuf>> {
            // Goes on when the visitor leaves, and only then lets the next one in.
            let _turn = turn;
            if copy.exists() {
                return Ok(Some(copy));
            }
            let made = smaller(&file, width, quality).unwrap_or_else(|why| {
                tracing::warn!("no smaller copy of {}: {why}", file.display());
                None
            });
            let made = made.filter(|webp| (webp.len() as u64) < about.len());
            std::fs::create_dir_all(copy.parent().unwrap_or(Path::new(".")))?;
            let Some(webp) = made else {
                std::fs::write(none, "")?;
                return Ok(None);
            };
            let new = copy.with_extension("new");
            std::fs::write(&new, webp)?;
            std::fs::rename(&new, &copy)?;
            Ok(Some(copy))
        };
        let made = tokio::task::spawn_blocking(work).await;
        made.map_err(io::Error::other)?
    }

    /// The copies: how many, their size, and that of their originals.
    fn count(&self) -> (usize, u64, u64) {
        let (mut many, mut size, mut before) = (0, 0, 0);
        for entry in std::fs::read_dir(&self.copies)
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            let original = name
                .strip_suffix(".webp")
                .and_then(|n| n.split_once('-'))
                .and_then(|(_, size)| size.parse::<u64>().ok());
            if let (Some(original), Ok(about)) = (original, entry.metadata()) {
                (many, size, before) = (many + 1, size + about.len(), before + original);
            }
        }
        (many, size, before)
    }
}

enum Kind {
    Jpeg,
    Png,
}

fn kind(path: &Path) -> Option<Kind> {
    let end = path.extension()?.to_str()?.to_ascii_lowercase();
    match end.as_str() {
        "jpg" | "jpeg" => Some(Kind::Jpeg),
        "png" => Some(Kind::Png),
        _ => None,
    }
}

/// The width to make for what the page asks: the first that is wide enough.
fn width_for(asked: Option<u32>, most: u32) -> u32 {
    let asked = asked.unwrap_or(most).min(most);
    let fits = WIDTHS.iter().copied().find(|width| *width >= asked);
    fits.unwrap_or(most).min(most)
}

/// Read a picture, turned the right way up, in the colours that every screen understands.
fn read(file: &Path) -> Result<Option<DynamicImage>, Box<dyn std::error::Error>> {
    let bytes = std::fs::File::open(file).map(io::BufReader::new)?;
    let mut decoder: Box<dyn ImageDecoder> = match kind(file) {
        Some(Kind::Jpeg) => Box::new(JpegDecoder::new(bytes)?),
        Some(Kind::Png) => {
            let png = PngDecoder::new(bytes)?;
            if png.is_apng()? {
                return Ok(None); // it moves
            }
            Box::new(png)
        }
        None => return Ok(None),
    };
    let mut limits = Limits::default();
    limits.max_image_width = Some(MOST_PIXELS);
    limits.max_image_height = Some(MOST_PIXELS);
    limits.max_alloc = Some(400 * 1024 * 1024);
    decoder.set_limits(limits)?;
    let turned = decoder.orientation()?;
    let profile = decoder.icc_profile()?;
    let mut picture = DynamicImage::from_decoder(decoder)?;
    if let Some(profile) = profile {
        picture = in_srgb(picture, &profile);
    }
    picture.apply_orientation(turned);
    Ok(Some(picture))
}

/// Phones write their own colours, which look dull without the profile that goes with them.
fn in_srgb(picture: DynamicImage, profile: &[u8]) -> DynamicImage {
    let Ok(from) = ColorProfile::new_from_slice(profile) else {
        return picture;
    };
    let same = |picture: &DynamicImage| -> Option<DynamicImage> {
        let before = picture.to_rgba8();
        let to = ColorProfile::new_srgb();
        let options = TransformOptions::default();
        let change = from
            .create_transform_8bit(Layout::Rgba, &to, Layout::Rgba, options)
            .ok()?;
        let mut after = before.clone();
        change.transform(before.as_raw(), &mut after).ok()?;
        Some(match picture.color().has_alpha() {
            true => DynamicImage::ImageRgba8(after),
            false => DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(after).to_rgb8()),
        })
    };
    // A profile for grey or for print doesn't fit; those stay as they are.
    same(&picture).unwrap_or(picture)
}

fn smaller(
    file: &Path,
    width: u32,
    quality: f32,
) -> Result<Option<Vec<u8>>, Box<dyn std::error::Error>> {
    let Some(mut picture) = read(file)? else {
        return Ok(None);
    };
    if picture.width() > width {
        let height = u64::from(picture.height()) * u64::from(width);
        let height = (height / u64::from(picture.width())).max(1) as u32;
        picture = picture.resize_exact(width, height, FilterType::Lanczos3);
    }
    // The format can't be larger.
    if picture.width().max(picture.height()) > 16_383 {
        return Ok(None);
    }
    let picture = match picture.color().has_alpha() {
        true => DynamicImage::ImageRgba8(picture.to_rgba8()),
        false => DynamicImage::ImageRgb8(picture.to_rgb8()),
    };
    let webp = webp::Encoder::from_image(&picture)?.encode(quality);
    Ok(Some(webp.to_vec()))
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

impl Plugin for Images {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("images", "Smaller pictures")
            .about("Sends pictures in a size that loads fast. The originals stay as they are.")
            .group("Site")
            .icon("image")
            .screen("Pictures")
            .setting(
                Setting::number("quality", "Quality")
                    .min(40.0)
                    .max(100.0)
                    .default("80")
                    .help("Lower is smaller. Below 70 you start to see it."),
            )
            .setting(
                Setting::number("widest", "Widest picture, in pixels")
                    .min(320.0)
                    .max(2800.0)
                    .default("2000"),
            )
    }

    fn missing(&self) -> Option<String> {
        let empty = self.folders.is_empty();
        empty.then(|| "The app doesn't say yet which folders have pictures.".to_string())
    }

    async fn on_request(&self, ctx: &Ctx) -> Result<Option<Response>, HttpError> {
        let req = request();
        let takes_webp = req.header("accept").unwrap_or_default();
        if !matches!(req.method, Method::GET | Method::HEAD) || !takes_webp.contains("image/webp") {
            return Ok(None);
        }
        let Some(file) = self.original(req.path()).await else {
            return Ok(None);
        };
        let widest = ctx.number("widest").unwrap_or(2000.0) as u32;
        let width = width_for(req.arg("w").and_then(|w| w.parse().ok()), widest);
        let quality = ctx.number("quality").unwrap_or(80.0) as f32;
        let sent = match self.copy(file, width, quality).await {
            Ok(Some(copy)) => send_file(copy).await?,
            Ok(None) => return Ok(None),
            Err(why) => {
                tracing::error!("smaller pictures: {why}");
                return Ok(None);
            }
        };
        Ok(Some(sent.header(header::VARY, "Accept")))
    }

    fn jobs(&self) -> Vec<Job> {
        let day = Duration::from_secs(24 * 60 * 60);
        vec![Job::every(day, "old", "Throw away old copies")]
    }

    async fn run_job(&self, _ctx: &Ctx, _key: &str) -> Result<String, HttpError> {
        let folder = self.copies.clone();
        let work = move || {
            let mut gone = 0;
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let ours = entry
                    .path()
                    .extension()
                    .is_some_and(|end| ["webp", "none", "new"].iter().any(|known| end == *known));
                let age = entry.metadata().and_then(|m| m.modified()).ok();
                let age = age.and_then(|at| at.elapsed().ok());
                if ours && age.is_some_and(|age| age > KEEP) {
                    gone += usize::from(std::fs::remove_file(entry.path()).is_ok());
                }
            }
            gone
        };
        let gone = tokio::task::spawn_blocking(work).await;
        let gone = gone.map_err(|e| HttpError::internal(e.to_string()))?;
        Ok(format!("{gone} old copies thrown away"))
    }

    async fn screen(&self, _ctx: &Ctx) -> Result<Screen, HttpError> {
        let (many, size, before) = self.count();
        let said = match many {
            0 => "No picture was asked for yet.".to_string(),
            _ => format!(
                "{many} copies, together {} in place of {}.",
                megabytes(size),
                megabytes(before)
            ),
        };
        let rows = self.folders.iter();
        let rows = rows.map(|(at, folder)| vec![at.clone(), folder.display().to_string()]);
        Ok(Screen::new()
            .text(said)
            .table(["Address", "Folder"], rows.collect(), "No folders.")
            .text(
                "For a smaller one, a page adds a width to the address: ?w=640. A copy is made the \
                 first time someone asks for it.",
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths() {
        assert_eq!(width_for(None, 2000), 2000);
        assert_eq!(width_for(Some(1), 2000), 320);
        assert_eq!(width_for(Some(640), 2000), 640);
        assert_eq!(width_for(Some(641), 2000), 800);
        assert_eq!(width_for(Some(9999), 2000), 2000);
        assert_eq!(width_for(Some(900), 1000), 1000);
    }
}
