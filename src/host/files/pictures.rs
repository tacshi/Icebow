use super::*;
use crate::i18n::{tr, tr_args_string, tr_string};

pub(in crate::host) fn percent_decode(text: &str) -> String {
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

/// Largest image auto-loaded into the preview layer / inline viewer without an explicit user tap.
pub(crate) const MAX_AUTO_IMAGE_PREVIEW: u64 = 16 * 1024 * 1024;

pub(crate) fn is_image_name(name: &str) -> bool {
    let Some(ext) = Path::new(name).extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    ext.eq_ignore_ascii_case("png")
        || ext.eq_ignore_ascii_case("jpg")
        || ext.eq_ignore_ascii_case("jpeg")
        || ext.eq_ignore_ascii_case("gif")
        || ext.eq_ignore_ascii_case("webp")
        || (cfg!(any(target_os = "macos", target_os = "ios")) && ext.eq_ignore_ascii_case("heic"))
}

pub(crate) fn is_image_path(raw: &str) -> bool {
    is_image_name(&linked_file_name(raw))
}

fn legacy_kept_image_url(loaded: &ShownFile, from: &str) -> Option<String> {
    if !loaded.markdown || loaded.text.is_empty() {
        return None;
    }
    let mut found = None;
    let _ = icebow_proto::change_pictures(&loaded.text, |address| {
        if found.is_none()
            && let Some(kept) = HandedFile::from_words(address)
        {
            found = Some(icebow_client::address(from, &kept));
        }
        None
    });
    found
}

pub(crate) fn image_preview_url_with(
    open: &OpenedFile,
    attached_from: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let loaded = open.loaded.as_ref()?;
    if !is_image_name(&loaded.name) {
        return None;
    }
    if let Some(from) = open.from.as_deref()
        && !loaded.download.is_empty()
        && let Some(url) = icebow_client::file_url(from, &loaded.download)
    {
        return Some(url);
    }
    let attached = if open.from.is_some() { None } else { attached_from() };
    let from = open.from.as_deref().or(attached.as_deref())?;
    legacy_kept_image_url(loaded, from)
}

pub(in crate::host) fn linked_file_name(raw: &str) -> String {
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

pub(in crate::host) fn card_rgb() -> [u8; 3] {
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
    let mut writer = encoder
        .write_header()
        .map_err(|why| tr_args_string("app.host_pictures.could_not_encode_png_why", &[("why", &why)]))?;
    writer
        .write_image_data(rgb)
        .map_err(|why| tr_args_string("app.host_pictures.could_not_write_png_why", &[("why", &why)]))?;
    drop(writer);
    Ok(png_bytes)
}

/// Rasterizes an SVG sketch to an opaque PNG at crisp resolution, composited over `bg` with
/// comfortable padding so text and lines stay legible on any viewer background.
fn svg_to_png(svg_bytes: &[u8], bg: [u8; 3]) -> Result<Vec<u8>, String> {
    const SCALE: f32 = 3.0;
    const PAD_PT: f32 = 24.0;
    const MAX_SIDE: u32 = 8192;
    let raster = nsh_core::svg::rasterize_scaled(svg_bytes, SCALE).map_err(|why| {
        tr_args_string("app.host_pictures.that_sketch_could_not_be_rendered_as_png", &[("why", &why)])
    })?;
    let pad = (PAD_PT * SCALE).round() as u32;
    let out_w = raster.width.saturating_add(pad * 2);
    let out_h = raster.height.saturating_add(pad * 2);
    if out_w > MAX_SIDE || out_h > MAX_SIDE {
        return Err(tr_string("app.host_pictures.that_sketch_is_too_large_to_render_as_pn"));
    }
    let len = (out_w as usize)
        .checked_mul(out_h as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| tr_string("app.host_pictures.that_sketch_is_too_large_to_render_as_pn"))?;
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

pub(in crate::host) fn picture_file_name(name: &str, ext: &str) -> String {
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

pub(in crate::host) fn unique_file_name(folder: &std::path::Path, name: &str) -> String {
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
        let meta = std::fs::metadata(&path)
            .map_err(|_| tr_string("app.host_pictures.that_picture_is_no_longer_on_this_comput"))?;
        if meta.len() > max_bytes as u64 {
            return Err(tr_string("app.host_pictures.that_picture_is_too_large"));
        }
        std::fs::read(&path).map_err(|_| tr_string("app.host_pictures.that_picture_could_not_be_read"))
    } else {
        Err(tr_string("app.host_pictures.that_picture_cannot_be_read_from_this_ad"))
    }
}

pub(in crate::host) fn picture_bytes(src: &str, bg: [u8; 3]) -> Result<(Vec<u8>, &'static str), String> {
    use nsh_core::platform::clipboard::{MAX_IMAGE_BYTES, decode_data_uri};
    if let Some(svg_bytes) = decode_svg_data_uri(src) {
        return Ok((svg_to_png(&svg_bytes, bg)?, "png"));
    }
    if src.starts_with("data:") {
        let (mime, bytes) =
            decode_data_uri(src).ok_or_else(|| tr_string("app.host_pictures.that_picture_could_not_be_read"))?;
        if !mime.starts_with("image/") {
            return Err(tr_string("app.host_pictures.that_file_is_not_a_picture"));
        }
        return Ok((bytes, ext_for_mime(mime)));
    }
    let bytes = read_picture_source_bytes(src, MAX_IMAGE_BYTES)?;
    if nsh_core::svg::sniff(&bytes) {
        return Ok((svg_to_png(&bytes, bg)?, "png"));
    }
    let ext = ext_for_mime(
        sniff_image_mime(&bytes).ok_or_else(|| tr_string("app.host_pictures.that_picture_format_is_not_supported"))?,
    );
    Ok((bytes, ext))
}

/// Whether the file at `address` is an SVG, going by its name there.
pub(in crate::host) fn drawn_as_svg(address: &str) -> bool {
    let name = address.split(['?', '#']).next().unwrap_or(address);
    Path::new(name).extension().is_some_and(|ending| ending.eq_ignore_ascii_case("svg"))
}

pub(in crate::host) fn picture_data_uri(src: &str, bg: [u8; 3]) -> Result<String, String> {
    use nsh_core::platform::clipboard::{data_uri, decode_data_uri};
    if let Some(svg_bytes) = decode_svg_data_uri(src) {
        let png = svg_to_png(&svg_bytes, bg)?;
        return Ok(data_uri("image/png", &png));
    }
    if src.starts_with("data:") {
        let (mime, _) = decode_data_uri(src).ok_or_else(|| tr_string("app.host.that_picture_could_not_be_copied"))?;
        if !mime.starts_with("image/") {
            return Err(tr_string("app.host_pictures.that_file_is_not_a_picture"));
        }
        return Ok(src.to_owned());
    }
    let (bytes, ext) = picture_bytes(src, bg)?;
    Ok(data_uri(mime_for_ext(ext), &bytes))
}

impl Host {
    /// Copies the picture at `src` to the system clipboard, calling `on_copied` once written.
    /// Inline SVG sketches are rasterized to PNG on the current card background so pasting works everywhere.
    pub(crate) fn copy_picture(&self, src: SharedString, on_copied: Rc<dyn Fn()>) {
        if cfg!(target_os = "android") {
            self.say(tr("app.host.copying_pictures_is_not_supported_on_and"));
            return;
        }
        let host = *self;
        let src = src.to_string();
        let bg = card_rgb();
        if IN_BROWSER {
            // A page may write to the clipboard only while the press that asked for it lasts, so nothing
            // is waited for. The browser fetches what is not in the address itself, and makes a
            // picture for the clipboard of none that is drawn as an SVG.
            let picture = if src.starts_with("data:") {
                picture_data_uri(&src, bg)
            } else if drawn_as_svg(&src) {
                Err(tr_string("app.host.that_picture_could_not_be_copied"))
            } else {
                Ok(src)
            };
            return match picture {
                Ok(uri) => {
                    set_clipboard_image(uri);
                    on_copied();
                }
                Err(why) => host.say(why),
            };
        }
        self.task(async move {
            let picture = off_thread(move || picture_data_uri(&src, bg)).await;
            match picture {
                Some(Ok(uri)) => {
                    set_clipboard_image(uri);
                    on_copied();
                }
                Some(Err(why)) => host.say(why),
                None => host.say(tr("app.host.that_picture_could_not_be_copied")),
            }
        });
    }

    fn write_picture(folder: &Path, name: &str, src: &str, bg: [u8; 3]) -> Result<(PathBuf, String), String> {
        let (bytes, ext) = picture_bytes(src, bg)?;
        std::fs::create_dir_all(folder)
            .map_err(|why| tr_args_string("app.host.could_not_prepare_downloads_folder_why", &[("why", &why)]))?;
        let file_name = unique_file_name(folder, &picture_file_name(name, ext));
        let place = folder.join(&file_name);
        std::fs::write(&place, bytes)
            .map_err(|why| tr_args_string("app.host.that_picture_could_not_be_saved_why", &[("why", &why)]))?;
        Ok((place, file_name))
    }

    /// Has the browser download the picture (or sketch, rasterized to PNG) at `src`.
    fn download_picture(name: &str, src: &str, bg: [u8; 3]) -> Result<(), String> {
        use nsh_core::platform::clipboard::decode_data_uri;
        let ending = |name: &str| Path::new(name).extension().map(|ending| ending.to_string_lossy().into_owned());
        let (address, ext) = if src.starts_with("data:") {
            let address = picture_data_uri(src, bg)?;
            let ext = decode_data_uri(&address).map_or("png", |(mime, _)| ext_for_mime(mime)).to_owned();
            (address, ext)
        } else {
            let ext =
                ending(name).filter(|_| is_image_name(name)).or_else(|| ending(src).filter(|_| is_image_name(src)));
            (src.to_owned(), ext.unwrap_or_else(|| "png".to_owned()))
        };
        device_files::download(&address, &picture_file_name(name, &ext));
        Ok(())
    }

    /// Saves the picture (or sketch, rasterized to PNG) at `src` to downloads and, on mobile,
    /// opens the system share sheet so it can be saved to Photos or Files.
    pub(crate) fn save_picture(&self, name: SharedString, src: SharedString, on_saved: Rc<dyn Fn()>) {
        let host = *self;
        let name = name.to_string();
        let src = src.to_string();
        let bg = card_rgb();
        if IN_BROWSER {
            return match Self::download_picture(&name, &src, bg) {
                Ok(()) => on_saved(),
                Err(why) => self.say(why),
            };
        }
        // Asked here: only the thread that draws the app can tell which folder it is.
        let folder = downloads();
        self.task(async move {
            let saved = off_thread(move || Self::write_picture(&folder, &name, &src, bg)).await;
            match saved {
                Some(Ok((place, file_name))) => {
                    if cfg!(any(target_os = "ios", target_os = "android")) {
                        let _ = nsh_extra::share::show(nsh_extra::share::ShareRequest::new().file(&place)).await;
                        on_saved();
                    } else {
                        on_saved();
                        host.say(tr_args_string(
                            "app.host.saved_file_to_folder",
                            &[("file", &file_name), ("folder", &folder_name(&place))],
                        ));
                    }
                }
                Some(Err(why)) => host.say(why),
                None => host.say(tr("app.host.that_picture_could_not_be_saved")),
            }
        });
    }

    pub(crate) fn image_preview_url(&self, open: &OpenedFile) -> Option<String> {
        image_preview_url_with(open, || self.attached_from(&open.session))
    }

    /// Reads `path`, a linked file of `session` (such as an Antigravity artifact or handed-over
    /// file), to display, open, or download in Icebow. Image files stay off `opened_file` while
    /// loading so they can open directly in the preview layer without disturbing the Stage.
    pub(crate) fn read_file(&self, session: &SessionId, path: &str) {
        if is_image_path(path) {
            // If an earlier non-image file read was still loading, drop its placeholder so it
            // won't stay stuck on "Opening..." once superseded by this image request.
            if self.opened_file.with_untracked(|open| open.as_ref().is_some_and(|open| open.loaded.is_none())) {
                self.opened_file.set(None);
            }
            self.pending_picture_file.replace(Some((session.clone(), path.to_owned())));
            if self.ask(Call::ReadFile { session: session.clone(), path: path.to_owned() }) {
                self.read_file_in_flight.with(|n| *n = n.saturating_add(1));
            } else {
                self.pending_picture_file.replace(None);
                self.say(tr("common.host_did_not_hear"));
            }
            return;
        }
        self.pending_picture_file.replace(None);
        let name = SharedString::from(linked_file_name(path));
        self.opened_file.set(Some(OpenedFile {
            session: session.clone(),
            path: path.to_owned(),
            name,
            loaded: None,
            from: None,
        }));
        if self.ask(Call::ReadFile { session: session.clone(), path: path.to_owned() }) {
            self.read_file_in_flight.with(|n| *n = n.saturating_add(1));
        } else {
            self.opened_file.set(None);
            self.say(tr("common.host_did_not_hear"));
        }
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
            self.say(tr("common.host_did_not_hear"));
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
            self.say(tr("app.host_pictures.this_host_does_not_support_downloading_t"));
            return;
        };
        if IN_BROWSER {
            return self.download(&from, &loaded.download);
        }
        let host = *self;
        let download = loaded.download.clone();
        let display_name = loaded.name.clone();
        let folder = downloads();
        self.saved_linked.update(|saved| drop(saved.insert(key.clone(), Saved::Saving)));
        self.task(async move {
            let fetched = off_thread(move || icebow_client::save(&from, &download, &folder)).await;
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
        // Another tab shows it, as the browser itself does.
        if let Some(address) = open.from.filter(|_| IN_BROWSER) {
            if let Some(address) = icebow_client::file_url(&address, &loaded.download) {
                drop(open_url(&address));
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
