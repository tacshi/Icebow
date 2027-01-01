//! The sound a plugin asks to play with `audio.play`.

use std::{io::Read, path::Path};

use anyhow::{Context, Result, bail};
use icebow_proto::{AudioKind, AudioPace, Bytes, MAX_AUDIO_BYTES, SessionId};
use serde::Deserialize;
use serde_json::Value;

use crate::host::plugins::folder::is_safe_relative;

/// The most of a title the person is shown.
const TITLE: usize = 120;

pub(super) struct Sound {
    /// Whose person it is for.
    pub(super) session: Option<SessionId>,
    /// The device to play on, when the plugin names one.
    pub(super) device: String,
    pub(super) title: String,
    pub(super) kind: AudioKind,
    pub(super) bytes: Vec<u8>,
    pub(super) pace: AudioPace,
    pub(super) queue: bool,
}

#[derive(Deserialize)]
struct Asked {
    #[serde(default)]
    session: String,
    #[serde(default)]
    device: String,
    #[serde(default)]
    title: String,
    /// The file itself, as base64, for a short one.
    data: Option<String>,
    /// Or its path in the plugin's data folder.
    file: Option<String>,
    #[serde(flatten)]
    pace: AudioPace,
    #[serde(default)]
    queue: bool,
}

impl Sound {
    /// The sound that a plugin whose data is in `folder` asks to play with `params`.
    pub(super) fn read(params: &Value, folder: &Path) -> Result<Self> {
        let asked: Asked = serde_json::from_value(params.clone()).context("invalid `audio.play` parameters")?;
        let bytes = match (&asked.data, &asked.file) {
            (Some(data), None) => Bytes::from_base64(data.trim()).context("`data` has to be base64")?.0,
            (None, Some(file)) => read_in(folder, file)?,
            _ => bail!("`audio.play` takes either `data` or `file`."),
        };
        if bytes.len() > MAX_AUDIO_BYTES {
            bail!("A sound may hold {} MB at most.", MAX_AUDIO_BYTES / 1024 / 1024)
        }
        let kind = AudioKind::of(&bytes).context("That is no MP3, M4A, AAC, WAV, FLAC or Ogg file.")?;
        let session = asked.session.trim();
        Ok(Self {
            session: (!session.is_empty()).then(|| SessionId(session.to_owned())),
            device: asked.device,
            title: asked.title.trim().chars().filter(|c| !c.is_control()).take(TITLE).collect(),
            kind,
            bytes,
            pace: asked.pace.sanitized(),
            queue: asked.queue,
        })
    }
}

/// The file at `path` in `folder`, which nothing in `path` leads out of. What is too large is cut
/// just past the most a sound may hold.
fn read_in(folder: &Path, path: &str) -> Result<Vec<u8>> {
    if !is_safe_relative(Path::new(path)) {
        bail!("`file` has to be a path inside the plugin's data folder.")
    }
    let folder = std::fs::canonicalize(folder).context("the plugin has no data folder")?;
    let found = std::fs::canonicalize(folder.join(path)).with_context(|| format!("could not find `{path}`"))?;
    if !found.starts_with(&folder) || !found.is_file() {
        bail!("`{path}` is no file in the plugin's data folder.")
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(&found).with_context(|| format!("could not read `{path}`"))?;
    file.take(MAX_AUDIO_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("could not read `{path}`"))?;
    Ok(bytes)
}
