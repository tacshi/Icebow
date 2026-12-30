//! Files handed to a host, a part at a time: over the connection that is open, for a device that has
//! them in hand, or as [`crate::attach`] reads them from a folder.

use std::time::Duration;

use icebow_proto::{Bytes, Call};
use serde_json::Value;

use crate::client::Asker;

pub(crate) const PART: usize = 256 * 1024;
const PATIENCE: Duration = Duration::from_secs(120);

/// Where the host put a file, and by which id it knows it.
pub(crate) struct Put {
    pub id: String,
    pub path: String,
}

/// One file on its way to a host.
pub(crate) struct Upload {
    name: String,
    at: u64,
    put: Option<Put>,
}

impl Upload {
    pub(crate) fn of(name: String) -> Self {
        Self { name, at: 0, put: None }
    }

    /// Hands over the next `part`. An empty file is one part too, with nothing in it.
    pub(crate) fn part(&mut self, part: &[u8]) -> Call {
        let (id, at) = (self.put.as_ref().map(|put| put.id.clone()), self.at);
        self.at += part.len() as u64;
        Call::Attach { id, name: self.name.clone(), at, data: Bytes(part.to_vec()) }
    }

    /// Takes what the host answered to a part, and gives the id it has the file by. Without that, the
    /// next one would start another file.
    pub(crate) fn took(&mut self, answer: &Value) -> Result<&str, String> {
        let said = |what: &str| answer[what].as_str().map(str::to_owned);
        let id = said("id").ok_or("The host did not say the id of the uploaded file.")?;
        let path = said("path").ok_or("The host did not say where it put the file.")?;
        Ok(&self.put.insert(Put { id, path }).id)
    }

    pub(crate) fn done(self) -> Result<Put, String> {
        self.put.ok_or_else(|| "The host did not say where it put the file.".to_owned())
    }
}

/// Hands over `files`, each a name and what is in it, and gives where the host put each.
pub async fn upload(asker: &Asker, files: Vec<(String, Vec<u8>)>) -> Result<Vec<String>, String> {
    let mut put = Vec::with_capacity(files.len());
    for (name, data) in files {
        let mut upload = Upload::of(name);
        for part in data.chunks(PART).chain(data.is_empty().then_some(&data[..])) {
            let answer = asker.answer(upload.part(part), PATIENCE).await?;
            upload.took(&answer)?;
        }
        put.push(upload.done()?.path);
    }
    Ok(put)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn each_part_follows_the_last_in_the_file_the_host_named() {
        let mut upload = Upload::of("a.txt".into());
        let Call::Attach { id: None, at: 0, .. } = upload.part(b"one") else { panic!("the first part names a file") };
        upload.took(&json!({ "id": "f1", "path": "/there/a.txt" })).unwrap();
        let Call::Attach { id: Some(id), at: 3, .. } = upload.part(b"two") else { panic!("the second part goes on") };
        assert_eq!(id, "f1");
        assert_eq!(upload.done().unwrap().path, "/there/a.txt");
    }

    #[test]
    fn a_host_that_leaves_out_the_id_or_the_place_ends_the_upload() {
        let mut upload = Upload::of("a.txt".into());
        let _ = upload.part(b"one");
        assert!(upload.took(&json!({ "path": "/there/a.txt" })).is_err());
        assert!(upload.took(&json!({ "id": "f1" })).is_err());
        assert!(upload.done().is_err());
    }
}
