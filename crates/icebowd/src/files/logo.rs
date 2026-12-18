//! A project's logo: the picture its own files give it (an app's icon for macOS, iOS, Android,
//! Windows or Linux, a cross-platform app's icon, a site's favicon, or a logo kept in the
//! repository), made small enough to travel with the project to every device.

use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    time::SystemTime,
};

use icebow_proto::Bytes;
use image::{DynamicImage, ImageFormat, RgbaImage, imageops::FilterType};

/// How many pixels across a logo travels: sharp on a tile of 22 points at 3x.
const SIDE: u32 = 64;
/// How deep a logo is looked for: an Android app's icon lies six folders in.
const DEEPEST: usize = 6;
/// How many folders are opened in looking, so that a huge tree costs no more than a small one.
const FOLDERS: usize = 1500;
/// The largest file read as a logo.
const LARGEST: u64 = 4 << 20;

/// Folders that hold what was built, fetched or kept for tools, never a project's own logo.
const PASSED: &[&str] = &[
    "node_modules",
    "target",
    "pods",
    "deriveddata",
    "dist",
    "out",
    "vendor",
    "venv",
    "__pycache__",
    "bower_components",
    "coverage",
    "tmp",
    "test",
    "tests",
    "fixtures",
    "examples",
    "third_party",
    "worktrees",
];

/// The logos found before, by the file each was made from, so that one unchanged is not made again.
#[derive(Default)]
pub(crate) struct Logos(HashMap<PathBuf, (SystemTime, Option<String>)>);

impl Logos {
    /// The logo of the project in `folder`, as a `data:` URL of a PNG, `None` when it has none
    /// that can be read.
    pub(crate) fn of(&mut self, folder: &Path) -> Option<String> {
        let file = find(folder)?;
        let changed = fs::metadata(&file).and_then(|meta| meta.modified()).ok()?;
        if let Some((seen, made)) = self.0.get(&file)
            && *seen == changed
        {
            return made.clone();
        }
        let made = make(&file);
        self.0.insert(file, (changed, made.clone()));
        made
    }
}

/// How fitting a file is as a project's logo, the lower the better: an app's own icon first, made
/// for being seen small, then a logo, then a site's icon. `None` for a file that is none of those.
fn rank(folder: &str, file: &str, depth: usize) -> Option<u8> {
    let (stem, kind) = file.rsplit_once('.')?;
    let picture = matches!(kind, "png" | "svg" | "webp" | "jpg" | "jpeg" | "ico");
    if !picture {
        return None;
    }
    let raster = kind != "svg";
    // macOS and iOS: an asset catalog's app icon.
    if folder.ends_with(".appiconset") && folder.starts_with("appicon") && raster {
        return Some(0);
    }
    // Android: a launcher icon drawn as a picture, rather than as an adaptive icon's layers.
    if folder.starts_with("mipmap-") && matches!(stem, "ic_launcher" | "ic_launcher_round") && raster {
        return Some(if folder.contains("xxxhdpi") { 0 } else { 1 });
    }
    // Tauri, Electron and Linux: an app's icon kept beside its sources, or in its icon theme.
    if (folder == "icons" || folder == "apps") && matches!(stem, "icon" | "128x128@2x" | "256x256" | "512x512") {
        return Some(0);
    }
    if matches!(folder, "build" | "resources" | "assets") && stem == "icon" {
        return Some(1);
    }
    // Windows: an app package's tile, or the icon a program's resources carry.
    if stem.starts_with("square150x150logo") || stem.starts_with("square44x44logo") || stem.starts_with("storelogo") {
        return Some(1);
    }
    if kind == "ico" && matches!(stem, "app_icon" | "app" | "icon" | "logo") {
        return Some(1);
    }
    // A logo the project keeps, near its top.
    if depth <= 2 && matches!(stem, "logo" | "icon" | "logo-icon" | "logo_icon" | "logomark" | "mark") {
        return Some(2);
    }
    // A site's icons, the largest first.
    if matches!(stem, "apple-touch-icon" | "android-chrome-512x512" | "logo512" | "icon-512" | "pwa-512x512") {
        return Some(3);
    }
    if matches!(stem, "android-chrome-192x192" | "logo192" | "icon-192" | "pwa-192x192") {
        return Some(4);
    }
    if stem == "favicon" {
        return Some(if kind == "ico" { 6 } else { 5 });
    }
    None
}

/// The file in `folder` most fitting as its logo: the best ranked, then the shallowest, then the
/// largest, as the one of the most pixels.
fn find(folder: &Path) -> Option<PathBuf> {
    let mut best: Option<(u8, usize, std::cmp::Reverse<u64>, PathBuf)> = None;
    let mut waiting = VecDeque::from([(folder.to_path_buf(), 0_usize)]);
    let mut opened = 0;
    while let Some((at, depth)) = waiting.pop_front() {
        opened += 1;
        if opened > FOLDERS {
            break;
        }
        let Ok(entries) = fs::read_dir(&at) else { continue };
        let here = at.file_name().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                let hidden = name.starts_with('.') && name != ".github";
                if depth < DEEPEST && !hidden && !PASSED.contains(&name.as_str()) {
                    waiting.push_back((entry.path(), depth + 1));
                }
                continue;
            }
            let Some(rank) = rank(&here, &name, depth) else { continue };
            let Ok(meta) = entry.metadata() else { continue };
            if meta.len() == 0 || meta.len() > LARGEST {
                continue;
            }
            let this = (rank, depth, std::cmp::Reverse(meta.len()), entry.path());
            if best.as_ref().is_none_or(|best| this < *best) {
                best = Some(this);
            }
        }
    }
    best.map(|(.., path)| path)
}

/// The picture in `file`, its empty margins cut away, made [`SIDE`] across and written as a PNG.
fn make(file: &Path) -> Option<String> {
    let bytes = fs::read(file).ok()?;
    let svg = file.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("svg"));
    let picture = if svg { drawn(&bytes)? } else { image::load_from_memory(&bytes).ok()?.to_rgba8() };
    let picture = fitted(&trimmed(picture));
    let mut png = Vec::new();
    picture.write_to(&mut Cursor::new(&mut png), ImageFormat::Png).ok()?;
    Some(format!("data:image/png;base64,{}", Bytes(png).base64()))
}

/// An SVG drawn with its longest side four times [`SIDE`], so that its margins can be cut away.
fn drawn(bytes: &[u8]) -> Option<RgbaImage> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default()).ok()?;
    let size = tree.size();
    let scale = (SIDE * 4) as f32 / size.width().max(size.height());
    let (width, height) = ((size.width() * scale).ceil() as u32, (size.height() * scale).ceil() as u32);
    let mut pixmap = tiny_skia::Pixmap::new(width.max(1), height.max(1))?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    let pixels = pixmap.pixels().iter().flat_map(|pixel| {
        let color = pixel.demultiply();
        [color.red(), color.green(), color.blue(), color.alpha()]
    });
    RgbaImage::from_raw(pixmap.width(), pixmap.height(), pixels.collect())
}

/// `picture` without the fully clear rows and columns round it, as an app's icon leaves for its
/// shadow.
fn trimmed(picture: RgbaImage) -> RgbaImage {
    let seen = |x: u32, y: u32| picture.get_pixel(x, y)[3] > 8;
    let (width, height) = picture.dimensions();
    let columns: Vec<u32> = (0..width).filter(|&x| (0..height).any(|y| seen(x, y))).collect();
    let rows: Vec<u32> = (0..height).filter(|&y| (0..width).any(|x| seen(x, y))).collect();
    let (Some(&left), Some(&right), Some(&top), Some(&bottom)) =
        (columns.first(), columns.last(), rows.first(), rows.last())
    else {
        return picture;
    };
    image::imageops::crop_imm(&picture, left, top, right - left + 1, bottom - top + 1).to_image()
}

/// `picture` at most [`SIDE`] across, in the middle of a clear square [`SIDE`] across.
fn fitted(picture: &RgbaImage) -> RgbaImage {
    let small = DynamicImage::ImageRgba8(picture.clone()).resize(SIDE, SIDE, FilterType::Lanczos3).to_rgba8();
    let mut square = RgbaImage::new(SIDE, SIDE);
    let (x, y) = ((SIDE - small.width()) / 2, (SIDE - small.height()) / 2);
    image::imageops::overlay(&mut square, &small, i64::from(x), i64::from(y));
    square
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own in the temporary folder, removed when dropped.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A folder holding `files`, each a picture of one lit pixel in a clear square.
    fn folder(files: &[&str]) -> Scratch {
        let mut name = [0_u8; 8];
        getrandom::fill(&mut name).unwrap();
        let kept = Scratch(std::env::temp_dir().join(format!("icebow-logo-{:x}", u64::from_le_bytes(name))));
        for file in files {
            let path = kept.0.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut picture = RgbaImage::new(8, 8);
            picture.put_pixel(3, 3, image::Rgba([200, 30, 30, 255]));
            picture.save_with_format(&path, ImageFormat::Png).unwrap();
        }
        kept
    }

    #[test]
    fn an_apps_own_icon_comes_before_a_sites_and_a_logo() {
        let kept =
            folder(&["public/favicon.png", "logo.png", "android/app/src/main/res/mipmap-xxxhdpi/ic_launcher.png"]);
        let found = find(&kept.0).unwrap();
        assert!(found.ends_with("mipmap-xxxhdpi/ic_launcher.png"), "{found:?}");
    }

    #[test]
    fn an_asset_catalogs_app_icon_is_found() {
        let kept = folder(&["Tide/Assets.xcassets/AppIcon.appiconset/icon_512.png", "web/favicon.png"]);
        assert!(find(&kept.0).unwrap().ends_with("AppIcon.appiconset/icon_512.png"));
    }

    #[test]
    fn what_was_built_or_fetched_is_passed_by() {
        let kept = folder(&["node_modules/some/logo.png", "target/icons/icon.png"]);
        assert_eq!(find(&kept.0), None);
    }

    #[test]
    fn a_logo_is_made_a_small_png_without_its_clear_margins() {
        let kept = folder(&["logo.png"]);
        let made = Logos::default().of(&kept.0).unwrap();
        let png = Bytes::from_base64(made.strip_prefix("data:image/png;base64,").unwrap()).unwrap();
        let picture = image::load_from_memory(&png.0).unwrap().to_rgba8();
        assert_eq!(picture.dimensions(), (SIDE, SIDE));
        assert_eq!(picture.get_pixel(SIDE / 2, SIDE / 2)[3], 255, "the one lit pixel fills the square");
    }
}
