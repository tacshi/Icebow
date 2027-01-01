//! A forge's REST API, as GitLab, Forgejo and Bitbucket each have one: signing in to it, asking it, and
//! telling what went wrong. What there is to ask, and what the answers mean, each forge has for itself.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use icebow_proto::ForgeKind;
use reqwest::{Method, RequestBuilder, StatusCode, header::ACCEPT};
use serde_json::Value;

use crate::http;

/// How long a question may take.
const ASKING: Duration = Duration::from_secs(20);
/// How long a change may take.
const CHANGING: Duration = Duration::from_secs(30);

const JSON: &str = "application/json";

/// How a request says whom it is from.
#[derive(Clone)]
pub(super) enum SignIn {
    Bearer(String),
    /// Gitea's own way, for keys made there.
    Token(String),
    Basic {
        user: String,
        password: String,
    },
}

impl SignIn {
    /// By a key that is either a user's name and password, or a token.
    pub(super) fn pair_or_bearer(key: &str) -> Self {
        match key.split_once(':') {
            Some((user, password)) => Self::Basic { user: user.to_owned(), password: password.to_owned() },
            None => Self::Bearer(key.to_owned()),
        }
    }

    // Always in `Authorization`, which alone is left behind when a redirect leaves the host, as a job's log
    // does for object storage.
    pub(super) fn on(&self, request: RequestBuilder) -> RequestBuilder {
        match self {
            Self::Bearer(key) => request.bearer_auth(key),
            Self::Token(key) => request.header("Authorization", format!("token {key}")),
            Self::Basic { user, password } => request.basic_auth(user, Some(password)),
        }
    }
}

/// Where an API is: where a test has it, or else the environment, or else at the `usual` place.
pub(super) fn origin(tested: Option<&str>, variable: &str, usual: impl FnOnce() -> String) -> String {
    let set = || std::env::var(variable).ok().filter(|set| !set.trim().is_empty());
    let origin = tested.map(str::to_owned).or_else(set).unwrap_or_else(usual);
    origin.trim().trim_end_matches('/').to_owned()
}

/// The API of one forge, signed in to.
pub(super) struct RestClient {
    forge: ForgeKind,
    host: String,
    /// What every path comes after.
    base: String,
    sign_in: SignIn,
    /// What the forge says itself of a request it did not carry out, in what it answered.
    refusal: fn(&str) -> Option<String>,
}

impl RestClient {
    /// The API at `base` of the `forge` at `host`, if there is a way to sign in to it.
    pub(super) fn signed_in(
        forge: ForgeKind,
        host: &str,
        base: String,
        sign_in: Option<SignIn>,
        refusal: fn(&str) -> Option<String>,
    ) -> Result<Self> {
        let Some(sign_in) = sign_in else {
            bail!("{} is not connected for {host}. Connect it in Settings \u{2192} Connectors.", forge.display_name())
        };
        Ok(Self { forge, host: host.to_owned(), base, sign_in, refusal })
    }

    pub(super) async fn get(&self, path: &str) -> Result<Value> {
        self.told(self.request(Method::GET, path, ASKING)?).await
    }

    /// What is at `path` as it is, such as a log or a diff.
    pub(super) async fn get_text(&self, path: &str) -> Result<String> {
        let (status, text) = self.answer(self.request(Method::GET, path, ASKING)?).await?;
        self.carried_out(status, text)
    }

    /// What is at `path`, or nothing where the forge says that there is no such thing.
    pub(super) async fn find(&self, path: &str) -> Result<Option<Value>> {
        let request = self.request(Method::GET, path, ASKING)?.header(ACCEPT, JSON);
        let (status, text) = self.answer(request).await?;
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        self.read(&self.carried_out(status, text)?).map(Some)
    }

    /// Has the forge change something, and gives what it says of that.
    pub(super) async fn change(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        let request = self.request(method, path, CHANGING)?;
        self.told(match body {
            Some(body) => request.json(&body),
            None => request,
        })
        .await
    }

    fn request(&self, method: Method, path: &str, within: Duration) -> Result<RequestBuilder> {
        Ok(self.sign_in.on(http::client(within)?.request(method, format!("{}{path}", self.base))))
    }

    async fn told(&self, request: RequestBuilder) -> Result<Value> {
        let (status, text) = self.answer(request.header(ACCEPT, JSON)).await?;
        self.read(&self.carried_out(status, text)?)
    }

    async fn answer(&self, request: RequestBuilder) -> Result<(StatusCode, String)> {
        let unreached = || format!("Could not reach {} ({}).", self.forge.display_name(), self.host);
        let answer = request.send().await.with_context(unreached)?;
        Ok((answer.status(), answer.text().await.with_context(unreached)?))
    }

    fn carried_out(&self, status: StatusCode, text: String) -> Result<String> {
        if status.is_success() {
            return Ok(text);
        }
        let plain = || format!("{} HTTP {}", self.forge.display_name(), status.as_u16());
        bail!("{}", (self.refusal)(&text).unwrap_or_else(plain))
    }

    fn read(&self, text: &str) -> Result<Value> {
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(text).with_context(|| format!("{} returned unexpected JSON.", self.forge.display_name()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_sent_as_its_forge_takes_it_and_an_api_is_where_it_is_said_to_be() {
        let sent = |sign_in: SignIn| {
            let request = sign_in.on(http::client(ASKING).unwrap().get("https://forge.example")).build().unwrap();
            request.headers()["Authorization"].to_str().unwrap().to_owned()
        };
        assert_eq!(sent(SignIn::Bearer("k1".into())), "Bearer k1");
        assert_eq!(sent(SignIn::Token("k2".into())), "token k2");
        assert_eq!(sent(SignIn::pair_or_bearer("k3")), "Bearer k3");
        assert!(sent(SignIn::pair_or_bearer("ada:word:1")).starts_with("Basic "));

        let usual = || "https://forge.example".to_owned();
        assert_eq!(origin(None, "ICEBOW_NO_SUCH_API_URL", usual), "https://forge.example");
        assert_eq!(origin(Some("http://127.0.0.1:9/"), "ICEBOW_NO_SUCH_API_URL", usual), "http://127.0.0.1:9");
    }

    #[test]
    fn what_a_forge_says_of_a_refusal_is_told_and_else_its_number() {
        let refusal = |text: &str| serde_json::from_str::<Value>(text).ok()?["message"].as_str().map(str::to_owned);
        let base = || "https://forge.example/api".to_owned();
        let key = Some(SignIn::Bearer("k".into()));
        let api = RestClient::signed_in(ForgeKind::GitLab, "forge.example", base(), key, refusal).unwrap();
        let why = |status: StatusCode, text: &str| api.carried_out(status, text.into()).unwrap_err().to_string();
        assert_eq!(why(StatusCode::CONFLICT, r#"{"message":"SHA does not match"}"#), "SHA does not match");
        assert_eq!(why(StatusCode::BAD_GATEWAY, "<html>"), "GitLab HTTP 502");
        assert_eq!(api.read(" ").unwrap(), Value::Null);
        assert_eq!(api.read("<html>").unwrap_err().to_string(), "GitLab returned unexpected JSON.");

        let no_key = RestClient::signed_in(ForgeKind::GitLab, "forge.example", base(), None, refusal);
        let why = no_key.err().unwrap().to_string();
        assert!(why.starts_with("GitLab is not connected for forge.example."), "{why}");
    }
}
