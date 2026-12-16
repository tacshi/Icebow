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
