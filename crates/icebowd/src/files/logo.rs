//! A project's logo: the picture its own files give it (an app's icon for macOS, iOS, Android,
//! Windows or Linux, a cross-platform app's icon, a site's favicon, or a logo kept in the
//! repository), made small enough to travel with the project to every device.

use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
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

/// How long a discovered logo path is reused before re-walking the project tree (its mtime is
/// still checked on every refresh).
const REDISCOVER_FOUND: Duration = Duration::from_secs(30 * 60);
/// Shorter re-discovery interval when a project currently has no logo, so a newly added logo
/// surfaces within a few minutes without scanning 1,500 folders every minute.
const REDISCOVER_MISSING: Duration = Duration::from_secs(5 * 60);

/// The logos found before, by the file each was made from, plus per-folder path discovery cache so
/// periodic refreshes only `stat` the known logo file instead of walking up to 1,500 folders.
#[derive(Default)]
pub(crate) struct Logos {
    rendered: HashMap<PathBuf, (SystemTime, Option<String>)>,
    discovered: HashMap<PathBuf, (Option<PathBuf>, Instant)>,
}

impl Logos {
    /// The logo of the project in `folder`, as a `data:` URL of a PNG, `None` when it has none
    /// that can be read.
    pub(crate) fn of(&mut self, folder: &Path) -> Option<String> {
        let now = Instant::now();
        let file = match self.discovered.get(folder) {
            Some((Some(cached), at)) if now.duration_since(*at) < REDISCOVER_FOUND && cached.is_file() => {
                cached.clone()
            }
            Some((None, at)) if now.duration_since(*at) < REDISCOVER_MISSING => return None,
            _ => {
                let found = find(folder);
                self.discovered.insert(folder.to_path_buf(), (found.clone(), now));
                found?
            }
        };
        let changed = fs::metadata(&file).and_then(|meta| meta.modified()).ok()?;
        if let Some((seen, made)) = self.rendered.get(&file)
            && *seen == changed
        {
            return made.clone();
        }
        let made = make(&file);
        self.rendered.insert(file, (changed, made.clone()));
        made
    }

    pub(crate) fn retain_folders(&mut self, folders: &[String]) {
        self.discovered.retain(|k, _| folders.iter().any(|f| Path::new(f) == k.as_path()));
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
    // Tauri, Electron, MyGo, NSGo, Wails and Linux: an app's icon kept beside its sources, or in its icon theme.
    if (folder == "icons" || folder == "apps")
        && matches!(stem, "icon" | "appicon" | "app-icon" | "app_icon" | "128x128@2x" | "256x256" | "512x512")
    {
        return Some(0);
    }
    if matches!(folder, "build" | "resources" | "assets")
        && matches!(stem, "icon" | "appicon" | "app-icon" | "app_icon")
    {
        return Some(1);
    }
    // Flutter projects often keep a branded source image in assets/app_icon.
    if matches!(folder, "app_icon" | "app-icon" | "appicon") && depth <= 2 {
        return Some(1);
    }
    // Windows: an app package's tile, or the icon a program's resources carry.
    if stem.starts_with("square150x150logo") || stem.starts_with("square44x44logo") || stem.starts_with("storelogo") {
        return Some(1);
    }
    if kind == "ico" && matches!(stem, "app_icon" | "appicon" | "app" | "icon" | "logo") {
        return Some(1);
    }
    // A logo the project keeps, near its top.
    if depth <= 2
        && matches!(
            stem,
            "logo" | "icon" | "appicon" | "app-icon" | "app_icon" | "logo-icon" | "logo_icon" | "logomark" | "mark"
        )
    {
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

/// The largest manifest read when looking for a declared icon path.
const MANIFEST_MAX: u64 = 256 << 10;

fn read_manifest(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MANIFEST_MAX {
        return None;
    }
    fs::read_to_string(path).ok()
}

fn is_supported_picture(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else { return false };
    matches!(ext.to_ascii_lowercase().as_str(), "png" | "svg" | "webp" | "jpg" | "jpeg" | "ico")
}

/// Validates a relative icon path from a manifest against `base`.
/// If `strip_leading_slash` is true (for web manifests), a leading `/` is treated as relative to `base`.
/// When the path has no extension or ends in `.icns`, sibling raster/SVG files are also tried.
fn resolve_icon(base: &Path, raw: &str, strip_leading_slash: bool) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    if trimmed.is_empty() || trimmed.contains("://") || trimmed.starts_with("data:") || trimmed.starts_with('~') {
        return None;
    }
    let rel = if strip_leading_slash { trimmed.trim_start_matches('/') } else { trimmed };
    let rel = rel.strip_prefix("./").unwrap_or(rel);
    if rel.is_empty() {
        return None;
    }
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() || rel_path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return None;
    }

    let check = |candidate: PathBuf| -> Option<PathBuf> {
        if !is_supported_picture(&candidate) {
            return None;
        }
        let meta = fs::metadata(&candidate).ok()?;
        (meta.is_file() && meta.len() > 0 && meta.len() <= LARGEST).then_some(candidate)
    };

    let direct = base.join(rel_path);
    if let Some(found) = check(direct.clone()) {
        return Some(found);
    }
    let ext = direct.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    if ext.is_none() || ext.as_deref() == Some("icns") {
        for fallback in ["png", "svg", "webp", "ico"] {
            if let Some(found) = check(direct.with_extension(fallback)) {
                return Some(found);
            }
        }
    }
    None
}

/// Picks the best icon among valid candidates: raster over SVG over ICO, then largest file size.
fn best_candidate(candidates: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    candidates
        .into_iter()
        .filter_map(|path| {
            let len = fs::metadata(&path).ok()?.len();
            let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
            let kind_rank: u8 = match ext.as_str() {
                "png" | "webp" | "jpg" | "jpeg" => 0,
                "svg" => 1,
                "ico" => 2,
                _ => return None,
            };
            Some(((kind_rank, std::cmp::Reverse(len)), path))
        })
        .min_by_key(|(score, _)| *score)
        .map(|(_, path)| path)
}

fn json_strings(value: &serde_json::Value) -> Vec<&str> {
    match value {
        serde_json::Value::String(s) => vec![s.as_str()],
        serde_json::Value::Array(items) => items.iter().filter_map(|v| v.as_str()).collect(),
        _ => Vec::new(),
    }
}

/// Extracts simple scalar `key: value` / `key = "value"` values from YAML, TOML, or JS/TS config text.
fn extract_config_values(text: &str, keys: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
            continue;
        }
        // Handle both line-oriented YAML/TOML and single-line JS/TS object literals (`{ icon: '...' }`).
        for segment in trimmed.split(&['{', '}'][..]) {
            let Some((lhs, rhs)) = segment.split_once(':').or_else(|| segment.split_once('=')) else {
                continue;
            };
            let key = lhs.rsplit(',').next().unwrap_or(lhs).trim().trim_matches(|c| c == '"' || c == '\'');
            if !keys.contains(&key) {
                continue;
            }
            let rhs = rhs.trim();
            if rhs.is_empty() || rhs.starts_with('{') || rhs.starts_with('[') {
                continue;
            }
            let val = if let Some(rest) = rhs.strip_prefix('"') {
                rest.split_once('"').map(|(v, _)| v).unwrap_or("")
            } else if let Some(rest) = rhs.strip_prefix('\'') {
                rest.split_once('\'').map(|(v, _)| v).unwrap_or("")
            } else {
                rhs.split(&['#', ',', ';'][..]).next().unwrap_or("").trim()
            };
            if !val.is_empty() {
                out.push(val.to_owned());
            }
        }
    }
    out
}

/// The icon declared by a framework manifest in `folder`, if present and pointing to a valid image.
/// Supports NSH, Tauri, Electron, NSGo, MyGo, Rune, Wails, Expo/React Native, and Web/PWA manifests.
fn manifest_icon(folder: &Path) -> Option<PathBuf> {
    // 1. NSH (`nsh.json`: `"icon"`)
    if let Some(text) = read_manifest(&folder.join("nsh.json"))
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
        && let Some(raw) = v.get("icon").and_then(|v| v.as_str())
        && let Some(path) = resolve_icon(folder, raw, false)
    {
        return Some(path);
    }

    // 2. Tauri (`src-tauri/tauri.conf.json` or `tauri.conf.json`: `bundle.icon` / `tauri.bundle.icon`)
    for rel_manifest in ["src-tauri/tauri.conf.json", "tauri.conf.json"] {
        let manifest_path = folder.join(rel_manifest);
        let Some(text) = read_manifest(&manifest_path) else { continue };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        let base = manifest_path.parent().unwrap_or(folder);
        let paths =
            v.pointer("/bundle/icon").or_else(|| v.pointer("/tauri/bundle/icon")).map(json_strings).unwrap_or_default();
        if let Some(best) = best_candidate(paths.into_iter().filter_map(|p| resolve_icon(base, p, false))) {
            return Some(best);
        }
    }

    // 3. Electron (`electron-builder.json`, `package.json` `"build"`, `electron-builder.yml/.yaml`)
    for (rel_manifest, prefix) in [("electron-builder.json", ""), ("package.json", "/build")] {
        let Some(text) = read_manifest(&folder.join(rel_manifest)) else { continue };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        let mut found = Vec::new();
        for ptr in ["/icon", "/mac/icon", "/linux/icon", "/win/icon"] {
            let full = format!("{prefix}{ptr}");
            if let Some(val) = v.pointer(&full) {
                for raw in json_strings(val) {
                    if let Some(path) = resolve_icon(folder, raw, false) {
                        found.push(path);
                    }
                }
            }
        }
        if let Some(best) = best_candidate(found) {
            return Some(best);
        }
    }
    for rel_manifest in ["electron-builder.yml", "electron-builder.yaml"] {
        let Some(text) = read_manifest(&folder.join(rel_manifest)) else { continue };
        let found: Vec<_> = extract_config_values(&text, &["icon"])
            .into_iter()
            .filter_map(|p| resolve_icon(folder, &p, false))
            .collect();
        if let Some(best) = best_candidate(found) {
            return Some(best);
        }
    }

    // 4. NSGo (`nsgo.yaml` / `nsgo.yml`: `icon.png` or `icon`)
    for rel_manifest in ["nsgo.yaml", "nsgo.yml"] {
        let Some(text) = read_manifest(&folder.join(rel_manifest)) else { continue };
        let found: Vec<_> = extract_config_values(&text, &["png", "icon"])
            .into_iter()
            .filter_map(|p| resolve_icon(folder, &p, false))
            .collect();
        if let Some(best) = best_candidate(found) {
            return Some(best);
        }
    }

    // 5. MyGo (`mygo.json`, `mygo.config.ts` / `mygo.config.js`)
    if let Some(text) = read_manifest(&folder.join("mygo.json"))
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
    {
        let mut found = Vec::new();
        for ptr in ["/icon", "/mac/icon", "/linux/icon", "/windows/icon"] {
            if let Some(raw) = v.pointer(ptr).and_then(|v| v.as_str())
                && let Some(path) = resolve_icon(folder, raw, false)
            {
                found.push(path);
            }
        }
        if let Some(best) = best_candidate(found) {
            return Some(best);
        }
    }
    for rel_manifest in ["mygo.config.ts", "mygo.config.js"] {
        let Some(text) = read_manifest(&folder.join(rel_manifest)) else { continue };
        let found: Vec<_> = extract_config_values(&text, &["icon"])
            .into_iter()
            .filter_map(|p| resolve_icon(folder, &p, false))
            .collect();
        if let Some(best) = best_candidate(found) {
            return Some(best);
        }
    }

    // 6. Rune (`rune.toml`, `config.yaml` / `config.yml`: `gui.app_icon` / `app_icon` / `icon`)
    for rel_manifest in ["rune.toml", "config.yaml", "config.yml"] {
        let Some(text) = read_manifest(&folder.join(rel_manifest)) else { continue };
        let found: Vec<_> = extract_config_values(&text, &["app_icon", "icon"])
            .into_iter()
            .filter_map(|p| resolve_icon(folder, &p, false))
            .collect();
        if let Some(best) = best_candidate(found) {
            return Some(best);
        }
    }

    // 7. Wails (`wails.json`: `"iconName"`, resolved in `build/` or root)
    if let Some(text) = read_manifest(&folder.join("wails.json"))
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
        && let Some(raw) = v.get("iconName").and_then(|v| v.as_str())
        && let Some(path) = resolve_icon(&folder.join("build"), raw, false).or_else(|| resolve_icon(folder, raw, false))
    {
        return Some(path);
    }

    // 8. Expo / React Native (`app.json`)
    if let Some(text) = read_manifest(&folder.join("app.json"))
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
    {
        let mut found = Vec::new();
        for ptr in [
            "/expo/icon",
            "/icon",
            "/expo/ios/icon",
            "/expo/android/icon",
            "/expo/android/adaptiveIcon/foregroundImage",
        ] {
            if let Some(raw) = v.pointer(ptr).and_then(|v| v.as_str())
                && let Some(path) = resolve_icon(folder, raw, false)
            {
                found.push(path);
            }
        }
        if let Some(best) = best_candidate(found) {
            return Some(best);
        }
    }

    // 9. Web / PWA manifest (`manifest.json`, `site.webmanifest`)
    for rel_manifest in
        ["public/manifest.json", "public/site.webmanifest", "static/manifest.json", "manifest.json", "site.webmanifest"]
    {
        let manifest_path = folder.join(rel_manifest);
        let Some(text) = read_manifest(&manifest_path) else { continue };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        let base = manifest_path.parent().unwrap_or(folder);
        let Some(icons) = v.get("icons").and_then(|v| v.as_array()) else { continue };
        let found: Vec<_> = icons
            .iter()
            .filter_map(|item| item.get("src").and_then(|s| s.as_str()))
            .filter_map(|src| resolve_icon(base, src, true))
            .collect();
        if let Some(best) = best_candidate(found) {
            return Some(best);
        }
    }

    None
}

/// The file in `folder` most fitting as its logo: a manifest-declared icon first, then the best
/// ranked, then the shallowest, then the largest, as the one of the most pixels.
fn find(folder: &Path) -> Option<PathBuf> {
    if let Some(declared) = manifest_icon(folder) {
        return Some(declared);
    }
    let mut best: Option<(u8, usize, std::cmp::Reverse<u64>, PathBuf)> = None;
    let mut waiting = VecDeque::from([(folder.to_path_buf(), 0_usize)]);
    let mut opened = 0;
    while let Some((at, depth)) = waiting.pop_front() {
        // Folders come the shallowest first, and nothing is before the best there is, higher up.
        if best.as_ref().is_some_and(|(rank, found_at, ..)| *rank == 0 && *found_at < depth) {
            break;
        }
        opened += 1;
        if opened > FOLDERS {
            break;
        }
        let Ok(entries) = fs::read_dir(&at) else { continue };
        let here = at.file_name().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default();
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name();
            if !kind.is_dir() && !is_supported_picture(Path::new(&name)) {
                continue;
            }
            let name = name.to_string_lossy().to_lowercase();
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

/// `picture` without the clear margins and soft drop-shadow halo round it, as an app's icon leaves
/// for its shadow.
fn trimmed(picture: RgbaImage) -> RgbaImage {
    let bounds = |threshold: u8| {
        let seen = |x: u32, y: u32| picture.get_pixel(x, y)[3] > threshold;
        let (width, height) = picture.dimensions();
        let columns: Vec<u32> = (0..width).filter(|&x| (0..height).any(|y| seen(x, y))).collect();
        let rows: Vec<u32> = (0..height).filter(|&y| (0..width).any(|x| seen(x, y))).collect();
        Some((*columns.first()?, *columns.last()?, *rows.first()?, *rows.last()?))
    };
    let Some((left, right, top, bottom)) = bounds(127).or_else(|| bounds(8)) else {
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
    fn branded_app_icon_in_assets_beats_a_favicon() {
        let icon = "assets/app_icon/bridgesense_icon_1024.png";
        let kept = folder(&[icon, "web/favicon.png"]);
        assert!(find(&kept.0).unwrap().ends_with(icon));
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

    #[test]
    fn nsh_manifest_icon_is_found_even_outside_conventional_names() {
        let kept = folder(&["src/presence/app_icon/midnight-square.png", "public/favicon.png"]);
        fs::write(kept.0.join("nsh.json"), r#"{"name":"Icebow","icon":"src/presence/app_icon/midnight-square.png"}"#)
            .unwrap();
        let found = find(&kept.0).unwrap();
        assert!(found.ends_with("src/presence/app_icon/midnight-square.png"), "{found:?}");
    }

    #[test]
    fn nsh_manifest_rejects_parent_traversal() {
        let kept = folder(&["logo.png"]);
        fs::write(kept.0.join("nsh.json"), r#"{"icon":"../outside.png"}"#).unwrap();
        let found = find(&kept.0).unwrap();
        assert!(found.ends_with("logo.png"), "{found:?}");
    }

    #[test]
    fn soft_drop_shadow_around_an_icon_is_trimmed_away() {
        let mut picture = RgbaImage::new(10, 10);
        // Faint shadow ring around a solid 4x4 core at (3..7, 3..7).
        for y in 1..9 {
            for x in 1..9 {
                picture.put_pixel(x, y, image::Rgba([0, 0, 0, 40]));
            }
        }
        for y in 3..7 {
            for x in 3..7 {
                picture.put_pixel(x, y, image::Rgba([40, 120, 220, 255]));
            }
        }
        let cut = trimmed(picture);
        assert_eq!(cut.dimensions(), (4, 4));
    }

    #[test]
    fn tauri_manifest_icon_picks_largest_raster() {
        let kept = folder(&["src-tauri/art/small.png", "src-tauri/art/big.png"]);
        // Make big.png larger on disk than small.png.
        let mut big = RgbaImage::new(32, 32);
        for y in 0..32 {
            for x in 0..32 {
                big.put_pixel(x, y, image::Rgba([x as u8 * 7, y as u8 * 7, 120, 255]));
            }
        }
        big.save_with_format(kept.0.join("src-tauri/art/big.png"), ImageFormat::Png).unwrap();
        fs::write(kept.0.join("src-tauri/tauri.conf.json"), r#"{"bundle":{"icon":["art/small.png","art/big.png"]}}"#)
            .unwrap();
        let found = find(&kept.0).unwrap();
        assert!(found.ends_with("src-tauri/art/big.png"), "{found:?}");
    }

    #[test]
    fn electron_package_json_and_icns_sibling_are_found() {
        let kept = folder(&["packaging/brand.png"]);
        fs::write(kept.0.join("package.json"), r#"{"name":"app","build":{"mac":{"icon":"packaging/brand.icns"}}}"#)
            .unwrap();
        let found = find(&kept.0).unwrap();
        assert!(found.ends_with("packaging/brand.png"), "{found:?}");
    }

    #[test]
    fn nsgo_yaml_mygo_config_rune_toml_wails_and_expo_manifests_are_found() {
        // NSGo
        let nsgo = folder(&["brand/Mark.png"]);
        fs::write(nsgo.0.join("nsgo.yaml"), "icon:\n  png: brand/Mark.png\n").unwrap();
        assert!(find(&nsgo.0).unwrap().ends_with("brand/Mark.png"));

        // MyGo
        let mygo = folder(&["art/desktop.png"]);
        fs::write(mygo.0.join("mygo.config.ts"), "export default { icon: 'art/desktop.png' }\n").unwrap();
        assert!(find(&mygo.0).unwrap().ends_with("art/desktop.png"));

        // Rune
        let rune = folder(&["art/rune-mark.png"]);
        fs::write(rune.0.join("rune.toml"), "[gui]\napp_icon = \"art/rune-mark.png\"\n").unwrap();
        assert!(find(&rune.0).unwrap().ends_with("art/rune-mark.png"));

        // Wails (both default build/appicon.png and custom iconName)
        let wails_default = folder(&["build/appicon.png"]);
        assert!(find(&wails_default.0).unwrap().ends_with("build/appicon.png"));
        let wails_custom = folder(&["build/custom.png"]);
        fs::write(wails_custom.0.join("wails.json"), r#"{"iconName":"custom"}"#).unwrap();
        assert!(find(&wails_custom.0).unwrap().ends_with("build/custom.png"));

        // Expo
        let expo = folder(&["img/splash-icon.png"]);
        fs::write(expo.0.join("app.json"), r#"{"expo":{"icon":"./img/splash-icon.png"}}"#).unwrap();
        assert!(find(&expo.0).unwrap().ends_with("img/splash-icon.png"));

        // PWA manifest
        let pwa = folder(&["public/brand/pwa-mark.png"]);
        fs::write(pwa.0.join("public/manifest.json"), r#"{"icons":[{"src":"/brand/pwa-mark.png","sizes":"512x512"}]}"#)
            .unwrap();
        assert!(find(&pwa.0).unwrap().ends_with("public/brand/pwa-mark.png"));
    }
}
