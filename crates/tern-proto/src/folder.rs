use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FolderEntry {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub repository: bool,
    #[serde(default)]
    pub project: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FolderListing {
    #[serde(default)]
    pub at: Option<String>,
    #[serde(default)]
    pub up: Option<String>,
    #[serde(default)]
    pub folders: Vec<FolderEntry>,
    #[serde(default)]
    pub unreadable: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Found {
    pub query: String,
    #[serde(default)]
    pub files: Vec<FoundFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FoundFile {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub under: String,
    #[serde(default)]
    pub rank: u8,
}
