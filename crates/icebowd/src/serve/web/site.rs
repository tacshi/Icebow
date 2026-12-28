//! The app itself for a browser: the folder that `scripts/build-web.sh` makes, which travels with
//! this program.

use std::{
    io::Read,
    path::{Component, Path, PathBuf},
};

use crate::router::Reply;

/// What the page may load: only what this host serves, and pictures and fonts it has in hand.
const RULES: &str = "Content-Security-Policy: default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; \
                     style-src 'self' 'unsafe-inline'; connect-src 'self' blob:; img-src 'self' data: blob:; \
                     media-src 'self' blob:; font-src 'self' data:; manifest-src 'self'; frame-src 'self'; \
                     base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
/// A canvas is kept apart from the page by its frame's sandbox, and says itself what it may load.
const CANVAS_RULES: &str = "Content-Security-Policy: sandbox allow-scripts allow-forms allow-modals allow-popups \
                            allow-popups-to-escape-sandbox allow-downloads";

const HTML: &str = "text/html; charset=utf-8";
const SCRIPT: &str = "text/javascript; charset=utf-8";

/// How long a browser keeps a file whose name changes with what is in it.
const FOR_GOOD: &str = "public, max-age=31536000, immutable";
const ASKS_AGAIN: &str = "no-cache";

const NONE_CAME: &str = "This host came without Icebow for browsers. Update Icebow on this computer, or, where it was \
                         built from its source, run scripts/build-web.sh there.";

/// Where the site is: beside this program, where a Mac's app has its files, or where it was built.
fn folder() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os("ICEBOW_WEB_SITE") {
        return Some(PathBuf::from(named));
    }
    // By its own place, also where a link to it was run.
    let program = std::env::current_exe().ok()?;
    let program = program.canonicalize().unwrap_or(program);
    let beside = program.parent()?;
    let above = beside.parent();
    let places = [
        Some(beside.join("icebow-web")),
        above.map(|contents| contents.join("Resources/icebow-web")),
        above.and_then(Path::parent).map(|repository| repository.join("build/web/Icebow")),
    ];
    let has_page = |place: &PathBuf| ["index.html", "index.html.gz"].iter().any(|page| place.join(page).is_file());
    places.into_iter().flatten().find(has_page)
}

fn kind_of(name: &Path) -> &'static str {
    match name.extension().and_then(|ending| ending.to_str()) {
        Some("html") => HTML,
        Some("js") => SCRIPT,
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("webmanifest") => "application/manifest+json",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ttf") => "font/ttf",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// Whether what is in the file at `name` is told in it, as in `nsh.6f49c2846a.wasm` or a file of
/// `browser.bda84172ce/`.
fn named_by_content(name: &Path) -> bool {
    let is_digest = |part: &str| part.len() == 10 && part.bytes().all(|byte| byte.is_ascii_hexdigit());
    name.iter().filter_map(|part| part.to_str()).any(|part| part.split('.').skip(1).any(is_digest))
}

/// What a browser that takes the packings `accepts` gets for `path`.
pub(super) fn reply(path: &str, accepts: &str) -> Reply {
    let canvas = |kind, body: &[u8], rules| Reply::of(kind, body.to_vec(), rules).kept(ASKS_AGAIN);
    match path {
        "/canvas/frame.js" => canvas(SCRIPT, include_bytes!("canvas/frame.js"), Vec::new()).for_frames(),
        "/canvas/frame.html" => canvas(HTML, include_bytes!("canvas/frame.html"), vec![CANVAS_RULES.to_owned()]),
        _ => match folder() {
            Some(site) => from(&site, path, accepts),
            None => Reply::saying("404 Not Found", NONE_CAME),
        },
    }
}

/// Whether one who says `accepts` (an `Accept-Encoding`) takes `packing`: named there, or meant by
/// its `*`, and not turned down with a weight of nothing.
fn takes(accepts: &str, packing: &str) -> bool {
    let said_of = |named: &str| {
        accepts.split(',').find_map(|one| {
            let mut parts = one.split(';').map(str::trim);
            let name = parts.next()?;
            let weight = parts.find_map(|part| part.strip_prefix("q=").or_else(|| part.strip_prefix("Q=")));
            name.eq_ignore_ascii_case(named).then(|| weight.is_none_or(|weight| weight.trim().parse() != Ok(0.0)))
        })
    };
    said_of(packing).or_else(|| said_of("*")).unwrap_or(false)
}

/// The file `name` of `site` as one who says `accepts` takes it, with how it is packed. Most of a site
/// is kept packed alone, so it is unpacked here for one who takes neither packing.
fn found(site: &Path, name: &Path, accepts: &str) -> Option<(&'static str, Vec<u8>)> {
    let read = |ending: &str| {
        let mut file = site.join(name).into_os_string();
        file.push(ending);
        std::fs::read(file).ok()
    };
    let unpacked = |packed: Vec<u8>| {
        let mut plain = Vec::new();
        flate2::read::GzDecoder::new(&packed[..]).read_to_end(&mut plain).ok()?;
        Some(plain)
    };
    [("br", ".br"), ("gzip", ".gz")]
        .into_iter()
        .filter(|(packing, _)| takes(accepts, packing))
        .find_map(|(packing, ending)| Some((packing, read(ending)?)))
        .or_else(|| Some(("", read("").or_else(|| unpacked(read(".gz")?))?)))
}

fn from(site: &Path, path: &str, accepts: &str) -> Reply {
    let name = Path::new(if path == "/" { "index.html" } else { path.trim_start_matches('/') });
    if !name.components().all(|part| matches!(part, Component::Normal(_))) {
        return Reply::plain("404 Not Found");
    }
    let Some((packing, body)) = found(site, name, accepts) else { return Reply::plain("404 Not Found") };
    let mut more = vec![RULES.to_owned(), "Vary: Accept-Encoding".to_owned()];
    if !packing.is_empty() {
        more.push(format!("Content-Encoding: {packing}"));
    }
    Reply::of(kind_of(name), body, more).kept(if named_by_content(name) { FOR_GOOD } else { ASKS_AGAIN })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_named_by_its_content_is_kept_for_good() {
        for name in ["nsh.6f49c2846a.wasm", "browser.bda84172ce/buffer.js", "icons/32.b511945e39.png"] {
            assert!(named_by_content(Path::new(name)), "{name}");
        }
        for name in ["index.html", "manifest.webmanifest", "assets/fonts/Archivo.ttf"] {
            assert!(!named_by_content(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn a_file_goes_as_the_browser_takes_it_and_none_outside_the_site_goes() {
        let place = std::env::temp_dir().join(format!("icebow-web-site-{}", std::process::id()));
        let site = place.join("site");
        std::fs::create_dir_all(&site).unwrap();
        std::fs::write(place.join("secret.txt"), "secret").unwrap();
        let mut packs = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut packs, b"<!doctype html>").unwrap();
        let packed = packs.finish().unwrap();
        std::fs::write(site.join("index.html.gz"), &packed).unwrap();
        std::fs::write(site.join("index.html.br"), "packed well").unwrap();
        std::fs::write(site.join("broken.js.gz"), "not packed at all").unwrap();
        std::fs::write(site.join("plain.png"), "picture").unwrap();
        let page = |accepts: &str| found(&site, Path::new("index.html"), accepts).unwrap();
        assert_eq!(page("gzip, deflate, br"), ("br", b"packed well".to_vec()));
        assert_eq!(page("GZIP;q=0.8, br;q=0"), ("gzip", packed.clone()));
        assert_eq!(page("*"), ("br", b"packed well".to_vec()));
        assert_eq!(page("*, br;q=0"), ("gzip", packed));
        // One who takes neither packing gets what is in the packed copy, there being no other.
        for neither in ["identity", "", "deflate", "gzip;q=0, br; q=0.0", "*;q=0"] {
            assert_eq!(page(neither), ("", b"<!doctype html>".to_vec()), "{neither}");
        }
        let status = |path: &str, accepts: &str| from(&site, path, accepts).status().to_owned();
        assert_eq!(status("/", "gzip, deflate, br"), "200 OK");
        assert_eq!(status("/", "identity"), "200 OK");
        assert_eq!(status("/broken.js", "gzip"), "200 OK");
        assert_eq!(status("/broken.js", "identity"), "404 Not Found");
        assert_eq!(status("/plain.png", ""), "200 OK");
        for outside in ["/../secret.txt", "//../secret.txt", "/a/../../secret.txt", "/nothing"] {
            assert_eq!(status(outside, "br"), "404 Not Found", "{outside}");
        }
        let _ = std::fs::remove_dir_all(&place);
    }
}
