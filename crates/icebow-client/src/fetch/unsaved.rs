//! A page has no folder to save to and cannot wait: the browser fetches and saves what the page gives
//! it the address of.

use std::{
    io::Read,
    path::{Path, PathBuf},
};

const ITSELF: &str = "A browser saves files itself.";

pub fn save(_from: &str, _name: &str, _folder: &Path) -> Result<PathBuf, String> {
    Err(ITSELF.to_owned())
}

pub fn fetch_bytes(_url: &str, _max_bytes: usize) -> Result<Vec<u8>, String> {
    Err(ITSELF.to_owned())
}

pub(crate) fn hand(_to: &str, _from: &mut impl Read, _bytes: u64, _heard: &dyn Fn(u64) -> bool) -> Result<(), String> {
    Err(ITSELF.to_owned())
}
