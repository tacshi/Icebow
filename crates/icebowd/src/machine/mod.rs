#[cfg(windows)]
pub(crate) mod acl;
pub(crate) mod disk;
pub(crate) mod editors;
pub(crate) mod history;
pub(crate) mod info;
pub(crate) mod permissions;
#[cfg(unix)]
pub(crate) mod processes;
pub(crate) mod program;
pub(crate) mod resources;
pub(crate) mod screen;
pub(crate) mod service;
pub(crate) mod simulators;
pub(crate) mod sleep;
pub(crate) mod terminals;
pub(crate) mod time;
pub(crate) mod vault;

/// Reads a JSON file of the host's own. One that cannot be read as that is set aside under another
/// name, so that saving it again does not lose what it held.
pub(crate) fn read_json_or_set_aside<T: serde::de::DeserializeOwned + Default>(path: &std::path::Path) -> T {
    let Ok(raw) = std::fs::read_to_string(path) else { return T::default() };
    serde_json::from_str(&raw).unwrap_or_else(|why| {
        let mut aside = path.as_os_str().to_owned();
        aside.push(".unreadable");
        let _ = std::fs::rename(path, &aside);
        crate::host_log!("{} was set aside, as it could not be read: {why}", path.display());
        T::default()
    })
}
