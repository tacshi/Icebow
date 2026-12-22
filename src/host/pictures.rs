use super::*;

pub(super) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = text.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

pub(super) fn linked_file_name(raw: &str) -> String {
    let without_frag = raw.split_once('#').map_or(raw, |(path, _)| path);
    let without_query = without_frag.split_once('?').map_or(without_frag, |(path, _)| path);
    let name = without_query.rsplit(['/', '\\']).next().unwrap_or_default();
    let decoded = percent_decode(name);
    if decoded.is_empty() { "File".to_owned() } else { decoded }
}

fn normalize_url_path(path: &str) -> Option<String> {
    let decoded = percent_decode(path);
    if cfg!(windows) {
        Some(decoded.strip_prefix('/').filter(|r| r.as_bytes().get(1) == Some(&b':'))?.replace('/', "\\"))
    } else {
        Some(decoded)
    }
}

fn local_file_path(url: &str) -> Option<PathBuf> {
    let Some(rest) = url.strip_prefix("file://") else {
        let path = PathBuf::from(url);
        return path.is_absolute().then_some(path);
    };
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    Some(PathBuf::from(normalize_url_path(path)?))
}

fn sniff_image_mime(bytes: &[u8]) -> Option<&str> {
    if let Some(img) = nsh_core::platform::clipboard::Image::sniff(bytes) {
        return Some(img.mime);
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        Some("image/tiff")
    } else {
        None
    }
}

pub(super) fn card_rgb() -> [u8; 3] {
    let rgba = nsh_core::color::Rgba::from(color(nsh_base::theme().card));
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [byte(rgba.r), byte(rgba.g), byte(rgba.b)]
}

fn decode_svg_data_uri(src: &str) -> Option<Vec<u8>> {
    let rest = src.strip_prefix("data:image/svg+xml")?;
    if let Some(encoded) = rest.strip_prefix(',') {
        return Some(percent_decode(encoded).into_bytes());
    }
    if rest.starts_with(';') {
        let (_, bytes) = nsh_core::platform::clipboard::decode_data_uri(src)?;
        return Some(bytes);
    }
    None
}

fn composite_rgba_over_bg(pixels: &[u8], rw: usize, rh: usize, ow: usize, pad_u: usize, bg: [u8; 3], rgb: &mut [u8]) {
    for px in rgb.as_chunks_mut::<3>().0 {
        *px = bg;
    }
    for y in 0..rh {
        let src_row = &pixels[y * rw * 4..(y + 1) * rw * 4];
        let dst_row = &mut rgb[(y + pad_u) * ow * 3..(y + pad_u + 1) * ow * 3];
        for x in 0..rw {
            let sr = src_row[x * 4] as u16;
            let sg = src_row[x * 4 + 1] as u16;
            let sb = src_row[x * 4 + 2] as u16;
            let sa = src_row[x * 4 + 3] as u16;
            let inv = 255 - sa;
            let dx = (x + pad_u) * 3;
            dst_row[dx] = (sr + (bg[0] as u16 * inv + 127) / 255).min(255) as u8;
            dst_row[dx + 1] = (sg + (bg[1] as u16 * inv + 127) / 255).min(255) as u8;
            dst_row[dx + 2] = (sb + (bg[2] as u16 * inv + 127) / 255).min(255) as u8;
        }
    }
}

fn encode_rgb_png(rgb: &[u8], out_w: u32, out_h: u32) -> Result<Vec<u8>, String> {
    let mut png_bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut png_bytes, out_w, out_h);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|why| format!("Could not encode PNG: {why}"))?;
    writer.write_image_data(rgb).map_err(|why| format!("Could not write PNG: {why}"))?;
    drop(writer);
    Ok(png_bytes)
}

/// Rasterizes an SVG sketch to an opaque PNG at crisp resolution, composited over `bg` with
/// comfortable padding so text and lines stay legible on any viewer background.
fn svg_to_png(svg_bytes: &[u8], bg: [u8; 3]) -> Result<Vec<u8>, String> {
    const SCALE: f32 = 3.0;
    const PAD_PT: f32 = 24.0;
    const MAX_SIDE: u32 = 8192;
    let raster = nsh_core::svg::rasterize_scaled(svg_bytes, SCALE)
        .map_err(|why| format!("That sketch could not be rendered as PNG: {why}"))?;
    let pad = (PAD_PT * SCALE).round() as u32;
    let out_w = raster.width.saturating_add(pad * 2);
    let out_h = raster.height.saturating_add(pad * 2);
    if out_w > MAX_SIDE || out_h > MAX_SIDE {
        return Err("That sketch is too large to render as PNG.".to_owned());
    }
    let len = (out_w as usize)
        .checked_mul(out_h as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| "That sketch is too large to render as PNG.".to_owned())?;
    let mut rgb = vec![0u8; len];
    composite_rgba_over_bg(
        &raster.pixels,
        raster.width as usize,
        raster.height as usize,
        out_w as usize,
        pad as usize,
        bg,
        &mut rgb,
    );
    encode_rgb_png(&rgb, out_w, out_h)
}

fn ext_for_mime(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        _ => "png",
    }
}

fn mime_for_ext(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "tiff" => "image/tiff",
        _ => "image/png",
    }
}

fn clean_picture_stem(cleaned: &str) -> &str {
    if cleaned.is_empty() {
        "Picture"
    } else if let Some((stem, existing)) = cleaned.rsplit_once('.')
        && !stem.is_empty()
        && existing.len() <= 5
        && existing.chars().all(|c| c.is_ascii_alphanumeric())
    {
        stem
    } else {
        cleaned
    }
}

pub(super) fn picture_file_name(name: &str, ext: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.');
    format!("{}.{ext}", clean_picture_stem(cleaned))
}

pub(super) fn unique_file_name(folder: &std::path::Path, name: &str) -> String {
    if !folder.join(name).exists() {
        return name.to_owned();
    }
    let (stem, ending) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    for n in 2..10_000 {
        let candidate = format!("{stem} {n}{ending}");
        if !folder.join(&candidate).exists() {
            return candidate;
        }
    }
    name.to_owned()
}

fn read_picture_source_bytes(src: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    if src.starts_with("http://") {
        icebow_client::fetch_bytes(src, max_bytes)
    } else if let Some(path) = local_file_path(src) {
        let meta = std::fs::metadata(&path).map_err(|_| "That picture is no longer on this computer.".to_owned())?;
        if meta.len() > max_bytes as u64 {
            return Err("That picture is too large.".to_owned());
        }
        std::fs::read(&path).map_err(|_| "That picture could not be read.".to_owned())
    } else {
        Err("That picture cannot be read from this address.".to_owned())
    }
}

pub(super) fn picture_bytes(src: &str, bg: [u8; 3]) -> Result<(Vec<u8>, &'static str), String> {
    use nsh_core::platform::clipboard::{MAX_IMAGE_BYTES, decode_data_uri};
    if let Some(svg_bytes) = decode_svg_data_uri(src) {
        return Ok((svg_to_png(&svg_bytes, bg)?, "png"));
    }
    if src.starts_with("data:") {
        let (mime, bytes) = decode_data_uri(src).ok_or_else(|| "That picture could not be read.".to_owned())?;
        if !mime.starts_with("image/") {
            return Err("That file is not a picture.".to_owned());
        }
        return Ok((bytes, ext_for_mime(mime)));
    }
    let bytes = read_picture_source_bytes(src, MAX_IMAGE_BYTES)?;
    if nsh_core::svg::sniff(&bytes) {
        return Ok((svg_to_png(&bytes, bg)?, "png"));
    }
    let ext = ext_for_mime(sniff_image_mime(&bytes).ok_or_else(|| "That picture format is not supported.".to_owned())?);
    Ok((bytes, ext))
}

pub(super) fn picture_data_uri(src: &str, bg: [u8; 3]) -> Result<String, String> {
    use nsh_core::platform::clipboard::{data_uri, decode_data_uri};
    if let Some(svg_bytes) = decode_svg_data_uri(src) {
        let png = svg_to_png(&svg_bytes, bg)?;
        return Ok(data_uri("image/png", &png));
    }
    if src.starts_with("data:") {
        let (mime, _) = decode_data_uri(src).ok_or_else(|| "That picture could not be copied.".to_owned())?;
        if !mime.starts_with("image/") {
            return Err("That file is not a picture.".to_owned());
        }
        return Ok(src.to_owned());
    }
    let (bytes, ext) = picture_bytes(src, bg)?;
    Ok(data_uri(mime_for_ext(ext), &bytes))
}

impl Host {
    /// Reads `path`, a linked file of `session` (such as an Antigravity artifact or handed-over
    /// file), to display, open, or download in Icebow.
    pub(crate) fn read_file(&self, session: &SessionId, path: &str) {
        let name = SharedString::from(linked_file_name(path));
        self.opened_file.set(Some(OpenedFile {
            session: session.clone(),
            path: path.to_owned(),
            name,
            loaded: None,
            from: None,
            seen: None,
        }));
        if self.ask(Call::ReadFile { session: session.clone(), path: path.to_owned() }) {
            self.read_file_in_flight.with(|n| *n = n.saturating_add(1));
        } else {
            self.opened_file.set(None);
            self.say("The host did not hear that.");
        }
    }

    /// Shows picture `at` of `all` where files open: the copy kept when its step looked at it, so
    /// nothing is asked of the host.
    pub(crate) fn show_seen(&self, session: &SessionId, all: Vec<Viewed>, at: usize) {
        let Some(picture) = all.get(at).cloned() else { return };
        let path = picture.file.as_ref().map_or_else(|| picture.name.to_string(), ToString::to_string);
        self.opened_file.set(Some(OpenedFile {
            session: session.clone(),
            path: picture.address.to_string(),
            name: picture.name.clone(),
            loaded: Some(ShownFile {
                name: picture.name.to_string(),
                path,
                text: String::new(),
                markdown: false,
                language: String::new(),
                cut: false,
                lines: None,
                can_open: false,
                bytes: 0,
                binary: true,
                download: String::new(),
            }),
            from: None,
            seen: Some(Gallery { all, at }),
        }));
    }

    pub(crate) fn opened_file(&self) -> Option<OpenedFile> {
        self.opened_file.get()
    }

    pub(crate) fn close_file(&self) {
        self.opened_file.set(None);
    }

    pub(crate) fn artifacts_of(&self, session: &SessionId) -> Vec<ArtifactFile> {
        self.artifacts.with(|all| all.get(session).cloned().unwrap_or_default())
    }

    pub(crate) fn load_artifacts(&self, session: &SessionId) {
        if self.connected() {
            let _ = self.ask(Call::ListArtifacts { session: session.clone() });
        }
    }

    /// Refreshes `session`'s artifacts and opens the best match for `query` (or the most recently
    /// updated artifact when `query` is `None`) in Icebow's Right Stage file viewer.
    pub(crate) fn open_artifact(&self, session: &SessionId, query: Option<String>) {
        self.pending_artifact_open.replace(Some((session.clone(), query)));
        if !self.ask(Call::ListArtifacts { session: session.clone() }) {
            self.pending_artifact_open.replace(None);
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn saved_linked(&self, session: &SessionId, path: &str) -> Option<Saved> {
        self.saved_linked.with(|saved| saved.get(&(session.clone(), path.to_owned())).cloned())
    }

    /// Downloads the currently opened linked file into local downloads (and on mobile shares it,
    /// or on desktop opens it with the OS default app when `open_after` is true and safe).
    pub(crate) fn save_opened_file(&self, open_after: bool) {
        let Some(open) = self.opened_file.get_untracked() else { return };
        let Some(loaded) = open.loaded else { return };
        let key = (open.session.clone(), loaded.path.clone());
        let current = self.saved_linked.with_untracked(|saved| saved.get(&key).cloned());
        match current {
            Some(Saved::Saving) => return,
            Some(Saved::At(place)) => {
                if cfg!(any(target_os = "ios", target_os = "android")) {
                    self.task(async move {
                        let _ = nsh_extra::share::show(nsh_extra::share::ShareRequest::new().file(place)).await;
                    });
                } else if open_after && is_desktop() && is_safe_os_open(&place) {
                    drop(open_path(place));
                } else {
                    drop(reveal_path(place));
                }
                return;
            }
            None | Some(Saved::Failed) => {}
        }
        let Some(from) = open.from.filter(|_| !loaded.download.is_empty()) else {
            self.say("This host does not support downloading that file.");
            return;
        };
        let host = *self;
        let download = loaded.download.clone();
        let display_name = loaded.name.clone();
        self.saved_linked.update(|saved| drop(saved.insert(key.clone(), Saved::Saving)));
        self.task(async move {
            let fetched = off_thread(move || icebow_client::save(&from, &download, &downloads())).await;
            let (now, saved_place, says) = Self::saved_outcome(&display_name, fetched);
            if let Some(place) = &saved_place {
                if cfg!(any(target_os = "ios", target_os = "android")) {
                    let _ = nsh_extra::share::show(nsh_extra::share::ShareRequest::new().file(place)).await;
                } else if open_after && is_desktop() && is_safe_os_open(place) {
                    drop(open_path(place));
                }
            }
            host.saved_linked.update(|saved| drop(saved.insert(key, now)));
            host.say(says);
        });
    }

    /// Opens the currently opened linked file with the OS default app (directly on a local host,
    /// or after downloading on a remote desktop).
    pub(crate) fn open_opened_file(&self) {
        let Some(open) = self.opened_file.get_untracked() else { return };
        let Some(loaded) = open.loaded else { return };
        if !self.elsewhere() && is_desktop() {
            let path = PathBuf::from(&loaded.path);
            if is_safe_os_open(&path) {
                drop(open_path(path));
            } else {
                drop(reveal_path(path));
            }
            return;
        }
        self.save_opened_file(true);
    }

    /// Reveals the currently opened linked file in Finder / Explorer: the original file on a local
    /// host, or the downloaded copy on a remote host.
    pub(crate) fn reveal_opened_file(&self) {
        let Some(open) = self.opened_file.get_untracked() else { return };
        let Some(loaded) = open.loaded else { return };
        if !self.elsewhere() && is_desktop() {
            drop(reveal_path(loaded.path));
            return;
        }
        let key = (open.session, loaded.path);
        if let Some(Saved::At(place)) = self.saved_linked.with_untracked(|saved| saved.get(&key).cloned()) {
            drop(reveal_path(place));
        }
    }
}
