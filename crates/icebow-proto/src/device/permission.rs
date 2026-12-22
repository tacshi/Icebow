use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Permissions {
    #[serde(default)]
    pub program: String,
    #[serde(default)]
    pub needed: Vec<Permission>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Permission {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub allowed: Option<bool>,
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub askable: bool,
    /// What it lets an agent do, for someone who does not know the system's name for it.
    #[serde(default)]
    pub title: String,
    /// What to weigh before allowing it.
    #[serde(default)]
    pub warning: String,
    /// What to click in the system's settings, in order.
    #[serde(default)]
    pub steps: Vec<PermissionStep>,
}

/// One click of the way to allow something. `**` stands around the names as the screen shows them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PermissionStep {
    pub says: String,
    #[serde(default)]
    pub tip: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_host_did_not_say_of_a_permission_is_not_known() {
        let older: Permissions =
            serde_json::from_str(r#"{"needed":[{"id":"screen","name":"Screen Recording","later":1}]}"#).unwrap();
        let screen = &older.needed[0];
        assert_eq!((screen.id.as_str(), screen.allowed, screen.askable), ("screen", None, false));
        assert!(older.program.is_empty() && screen.how.is_empty());
    }
}
