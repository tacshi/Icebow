# Code Forges & External Connectors Architecture

This document defines the unified design for:

1. **Multi-forge code hosting** (GitHub, GitLab, Bitbucket, Gitea, Codeberg) backed by a native `Forge` UI/lifecycle layer and a pluggable `ForgeProvider` trait in `icebowd`.
2. **External SaaS connectors** (Gmail, Google Calendar, Linear, Slack, LinkedIn, etc.) built as **Icebow plugins** (`icebow-plugin/1` or Streamable HTTP MCP) on top of a shared **Host Connectors / Auth Vault**, **Plugin Dock**, and **host-enforced Approval Cards**.

---

## 1. Architectural Boundary

| Domain | Runtime Layer | UI Surface |
| --- | --- | --- |
| **GitHub, GitLab, Bitbucket, Gitea, Codeberg** | Native Forge lifecycle in `icebowd` (`CiWatch`, `Landings`, `Guardian`, `pr_detect`) over a `ForgeProvider` trait | Native NSH diff/review/merge/browser UI (`src/screens/github/` → `forge/`) + single **Forge** button in sidebar footer / mobile capsule |
| **Gmail, Calendar, Linear, Slack, LinkedIn, etc.** | Existing 3-tier Plugin Runtime (`declarative`, `subprocess`, `mcp`) | Right Stage Canvases, `@prefix:` chips, `/spells`, `PluginCard`s, Results Tray `PluginLink`s, and a bounded **Plugin Dock** slot next to Forge |

**Why Forges stay native while SaaS Connectors are plugins:**
- Every code forge needs identical native NSH diff rendering (`nsh_base::diff_view`), inline review threads, worktree auto-settlement (`Landings`), PR/MR Watch (`CiWatch`), and `expected_head_sha`-verified merge cards. Rebuilding those in five separate `OFFLINE_CSP` HTML Canvases would regress UX.
- External SaaS accounts do *not* couple to local git worktrees and map cleanly onto the existing sandboxed plugin runtime once it gains host-managed auth, host-enforced approvals, remote MCP, and a dock launcher slot.

---

## 2. Multi-Forge Design (`ForgeProvider` & `icebow-proto`)

### 2.1 Forge Identity & Capabilities (`crates/icebow-proto/src/git/`)

Because GitLab supports nested groups (`org/sub/team/repo`) and GitLab/Gitea/Forgejo can be self-hosted, forge identity carries both provider kind and host:

```rust
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ForgeKind {
    #[default]
    #[serde(rename = "github")]
    GitHub,
    #[serde(rename = "gitlab")]
    GitLab,
    #[serde(rename = "bitbucket")]
    Bitbucket,
    #[serde(rename = "gitea")]
    Gitea,      // Gitea & self-hosted Forgejo
    #[serde(rename = "codeberg")]
    Codeberg,   // codeberg.org (shares Forgejo/Gitea API adapter, distinct label)
    #[serde(other)]
    #[serde(rename = "unknown")]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ForgeRemote {
    #[serde(default)]
    pub kind: ForgeKind,
    /// Lowercase host without scheme, e.g. "github.com", "codeberg.org", "git.corp.internal".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    /// Forge-native repo path: "owner/repo" or "group/subgroup/repo".
    #[serde(default)]
    pub repo: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeCapabilities {
    #[serde(default)] pub drafts: bool,
    #[serde(default)] pub review_threads: bool,
    #[serde(default)] pub check_logs: bool,
    #[serde(default)] pub awaiting_approval_checks: bool,
    #[serde(default)] pub revert_pr: bool,
    #[serde(default)] pub delete_remote_branch: bool,
    #[serde(default)] pub expected_head_sha_merge: bool,
}
```

> **Explicit serde renames are mandatory:** `#[serde(rename_all = "snake_case")]` would turn `GitHub` into `"git_hub"` and `GitLab` into `"git_lab"`. Explicit renames guarantee `"github"` / `"gitlab"` match SQLite rows and wire values.

UI helpers on `ForgeKind`:
- `pr_term()` → `"MR"` for `GitLab`, `"PR"` otherwise.
- `display_name()` → `"GitHub"`, `"GitLab"`, `"Bitbucket"`, `"Gitea"`, `"Codeberg"`.

### 2.2 `ForgeProvider` Trait (`crates/icebowd/src/files/forge/mod.rs`)

Icebow does not depend on `async-trait`; `ForgeProvider` uses `ForgeFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>` so `Arc<dyn ForgeProvider>` stays object-safe with zero new dependencies.

Important invariants verified against `icebowd`:
- **`ForgeCtx::folder` may NOT be a checkout of `remote`:** PR Watch and `pull_link_meta` can run from `shared.home()` or another workspace folder when querying by explicit `repo`.
- **`merge_pr` and `submit_review` return `Result<String>` (head SHA):** `merge_in` uses the merged SHA to settle matching sessions (`sessions_for_head`), and `review_in` records it in `pr_reviews`.
- **`branch_pr` reports both `Open` and `Merged` PRs** (replacing `BranchPr::of`), because `landings.rs` settles sessions when a branch's PR is squashed/merged on the forge.
- **`merged_branch`, `delete_ref`, `delete_merged_ref`, `open_pulls`, and session-level `ci_logs`** are all first-class trait methods so `branch.rs`, `host/github.rs`, and `landings.rs` have no direct `files::github` bypasses.
- **Normalized author trust:** `PrRemark` replaces raw GitHub `author_association` (`OWNER`/`MEMBER`/`COLLABORATOR`) with a normalized, fail-closed `AuthorTrust` computed by each `ForgeProvider` so `ci_watch.rs` stays forge-agnostic.

```rust
pub(crate) type ForgeFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub(crate) struct ForgeCtx<'a> {
    /// Working directory on the host. May be a local git checkout OR `icebow_home` / an unrelated
    /// folder (e.g. PR Watch querying by explicit `repo`).
    pub folder: &'a Path,
    /// Optional explicit repository slug (e.g. `"owner/repo"` or `"group/sub/repo"`). When empty,
    /// providers derive it from `folder`'s git remote.
    pub repo: &'a str,
    /// The forge's host, or empty for the one `folder`'s git remote is on.
    pub host: &'a str,
}

pub(crate) trait ForgeProvider: Send + Sync {
    // --- Parsing & URL extraction (sync) ---
    fn parse_repo_slug(&self, url: &str) -> Option<String>;
    fn repo_slug(&self, folder: &Path) -> Option<String>;
    fn parse_item_url(&self, url: &str) -> Option<(String, GitHubKind, u64)>;

    // --- Quota & branch / landing queries ---
    fn check_quota<'a>(&'a self, home: &'a Path, folder: &'a Path) -> ForgeFuture<'a, Option<QuotaStatus>>;
    fn branch_pr<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, Option<BranchPr>>;
    fn delete_merged_ref<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, bool>;
    fn open_pulls<'a>(&'a self, folder: &'a Path) -> ForgeFuture<'a, Vec<OpenPull>>;

    // --- Browse, detail & watch ---
    fn list_repos<'a>(&'a self, ctx: ForgeCtx<'a>, query: &'a str, limit: usize) -> ForgeFuture<'a, Result<Vec<ForgeRepo>>>;
    fn list_pulls<'a>(&'a self, ctx: ForgeCtx<'a>, state: &'a str, query: &'a str, limit: usize) -> ForgeFuture<'a, Result<Vec<PullSummary>>>;
    fn list_issues<'a>(&'a self, ctx: ForgeCtx<'a>, state: &'a str, query: &'a str, limit: usize) -> ForgeFuture<'a, Result<Vec<IssueSummary>>>;
    fn pull<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Result<(PullDetail, Option<MergedBranch>)>>;
    fn issue_detail<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Result<IssueDetail>>;
    fn pull_link_meta<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrLinkMeta>>;
    fn pull_files<'a>(&'a self, folder: &'a Path, number: u64, expected_head: &'a str) -> ForgeFuture<'a, Result<(String, Vec<PullFile>)>>;
    fn pr_watch_snapshot<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrSnapshot>>;
    fn pr_head_sha<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<String>>;
    fn merged_branch<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<Option<MergedBranch>>>;

    // --- CI logs ---
    fn check_logs<'a>(&'a self, folder: &'a Path, commit: &'a str, check: &'a str, url: &'a str, tail_lines: Option<u32>) -> ForgeFuture<'a, Result<String>>;
    fn ci_logs<'a>(&'a self, folder: &'a Path, commit: &'a str, check: Option<&'a str>, tail_lines: Option<u32>) -> ForgeFuture<'a, Result<String>>;

    // --- Mutations ---
    fn merge_pr<'a>(&'a self, folder: &'a Path, number: u64, expected_head_sha: &'a str, method: MergeMethod) -> ForgeFuture<'a, Result<String>>;
    fn submit_review<'a>(&'a self, folder: &'a Path, number: u64, verdict: ReviewVerdict, body: &'a str, expected_head_sha: Option<&'a str>) -> ForgeFuture<'a, Result<String>>;
    fn post_comment<'a>(&'a self, folder: &'a Path, kind: GitHubKind, number: u64, body: &'a str) -> ForgeFuture<'a, Result<()>>;
    fn delete_ref<'a>(&'a self, folder: &'a Path, id: &'a str) -> ForgeFuture<'a, Result<()>>;
    fn revert_pr<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<u64>>;
}
```

**Agents read connected forges through one `forge` MCP tool** (`hosts`, `repos`, `pulls`, `issues`, `pull`, `issue`), in any session and without a checkout. `icebowd` answers it (`Call::ForgeQuery`, `crates/icebowd/src/host/git/forge.rs`) with the credentials in its vault, which are never handed out. It is offered when the GitHub integration is on and either a forge is connected (by sign-in key or browser sign-in) or `gh` is installed.

*(In Step 2, `ForgeCtx` expands with `remote: ForgeRemote` and `token: Option<String>`, and `ForgeRegistry` dispatches per-repo based on `git remote get-url origin` + configured self-hosted domains.)*

### 2.3 Built-in Adapters

| Adapter | Targets | Auth Default | SHA Guard on Merge |
| --- | --- | --- | --- |
| `GitHubProvider` | `github.com`, GH Enterprise | Existing `gh` CLI (or PAT/OAuth later) | Native GraphQL `expectedHeadOid` |
| `GitLabProvider` | `gitlab.com`, self-hosted GitLab | Host Keychain PAT (OAuth optional; `glab` fallback) | Native REST `sha` param |
| `ForgejoProvider` | `codeberg.org` + self-hosted Gitea/Forgejo | Host Keychain PAT (OAuth optional) | Native `head_commit_id` (Gitea 1.20+ / Forgejo), pre-check fallback on older servers |
| `BitbucketProvider` | `bitbucket.org` Cloud | Host Keychain API token / OAuth 2.0 | Pre-check `source.commit.hash` guard |

### 2.4 `icebow-proto` Wire Compatibility & SQLite Migrations

1. **Keep `github.*` RPC wire names:**
   - Do **not** change `#[serde(rename = "github.list")]` etc. on `Call` (`serde(alias)` only works on deserialization, so renaming to `forge.*` would break newer apps talking to older hosts).
   - Rename only internal Rust enum variants (`ForgeList`, `ForgeDetail`, ...) while keeping the wire strings `"github.*"` stable. This eliminates any `supports_forges` RPC switching matrix.
2. **Additive proto fields (all defaulted to `ForgeKind::GitHub`):**
   - `GitHubLink` / `PullSummary` / `IssueSummary` / `PrWatchState`: add `#[serde(default)] pub forge: ForgeKind` and `#[serde(default, skip_serializing_if = "String::is_empty")] pub forge_host: String`.
   - `PullDetail`: add `#[serde(default)] pub capabilities: ForgeCapabilities`.
   - `Call::GitHubUnlink`: add optional `repo: Option<String>`, `forge: Option<ForgeKind>`, `forge_host: Option<String>` so unlinking `#42` cannot delete another repo's link.
   - `Project`: keep `github` / `github_repo` populated; add runtime-refreshed `forge` / `forge_host` / `forge_repo` (no new SQLite columns needed on `projects`).
3. **Versioned, transactional SQLite migrations (`crates/icebowd/src/store/mod.rs`):**
   - `Store::open` currently runs only `CREATE TABLE IF NOT EXISTS`. Add a transactional `schema_version` runner in `meta` before altering tables:
     - Backfill `forge = 'github'` and `forge_host = ''` on `session_github_links` and `pr_reviews`.
     - Rebuild primary keys to include `(forge, forge_host, repo, number)` so identical PR numbers across forges never collide.
4. **Guardian & PR detection (`guardian.rs`, `pr_detect.rs`):**
   - Add hard-gate rules in `crates/icebowd/src/agent/guardian.rs` for `glab` (`mr merge|approve|revoke|close|note`, `release`, `variable`, `auth`, mutating `api`) and `tea` (`pr merge|close`, `login`, etc.) before enabling GitLab/Forgejo.
   - Extend `crates/icebowd/src/files/pr_detect.rs` to recognize `glab mr create`, `tea pr create`, and multi-forge PR/MR URLs.

---

## 3. Plugin `dock`, Host-Enforced Approvals, and Host OAuth (`icebow-plugin.json`)

All external connectors (Gmail, Calendar, Linear, Slack, LinkedIn, etc.) run on the existing host plugin runtime (`crates/icebowd/src/host/plugins/`), extended with four capabilities added to `KNOWN_CAPABILITIES`: `"dock"`, `"auth"`, `"approvals"`, and `"triggers"` (existing—note `"schedules"` is *not* an `inject` name).

### 3.1 Plugin `dock` (Sidebar Footer & Mobile Capsule)

Manifest field (max 2 per plugin; `canvas` must match a declared `canvases[].id`):

```json
"dock": [
  { "id": "inbox", "label": "Gmail", "icon": "mail", "canvas": "inbox" }
]
```

- **Curated `PluginDockIcon` enum** (`mail`, `calendar`, `inbox`, `board`, `chat`, `globe`, `doc`, `people`, `bell`, `bolt`, `chart`, `code`, `folder`, `terminal`, `sparkles`, fallback `plug`): maps cleanly to native `Icon` glyphs and iOS SF Symbols without untrusted SVGs.
- **Badge RPC (`"inject": ["dock"]`):** `dock.set_badge({ id, count?, dot?, tone? })`, reversible via `EffectScope` on disable/crash/reload.
- **Anti-clutter layout rules:**
  - **Desktop `side_foot`** (`src/screens/sessions/chrome.rs`): `[Settings] [Forge] [Pinned 1..=3] [Apps Overflow] ··· [Update]`. User pins up to 3 items in `HostSettings.pinned_dock` (`"<plugin>:<dock_id>"`).
  - **Collapsed desktop `corner_foot` & Phone/Tablet `capsule`** (`src/screens/sessions/bars.rs`): all plugin dock items collapse into **one** `BarButton::menu` (matching `Bars::computer`).
  - **Command Palette (`Cmd+K`)**: every enabled dock item is also registered as a command.

### 3.2 Host-Enforced Tool Approvals & Scope Honesty

Two distinct threat boundaries must both be respected:

1. **Preventing an *agent* from bypassing confirmation:**
   - Manifest tool flag `"approval": "auto" | "always"` (and `"untrusted_output": true` to wrap external email/calendar/message text in untrusted-content framing).
   - Enforced **in `icebowd` inside `Call::PluginToolCall`** (`crates/icebowd/src/host/mod.rs`) *before* invoking `self.plugins.call_tool(...)`—never relying on the plugin to remember to ask.
   - Maps onto Icebow's existing native `Request` + `RequestDetail` card (`crates/icebow-proto/src/session/mod.rs`), reusing desktop + mobile confirmation UI.
   - Plugins with `"inject": ["approvals"]` may also call `sessions.request_approval({ session, title, summary, fields, confirm_label, cancel_label?, wait_secs? })` for richer previews inside multi-step canvas actions.
2. **Preventing a *plugin* from bypassing approval when holding broad OAuth scopes:**
   - Example: Google's `gmail.compose` scope allows both creating drafts *and* sending mail. Any plugin holding that bearer token with `network: true` can call `messages.send` directly.
   - **Rule:**
     - If a plugin receives an OAuth token directly (`auth.get_token`), the install & OAuth consent UI **must truthfully state the scope's full capability** (e.g., *"Can create drafts and send email as you"*).
     - When strict send-gating is required against untrusted third-party plugins, restrict the plugin to read-only scopes (`gmail.readonly`) or execute the approved outbound action inside the host rather than handing a send-capable token to the subprocess.

### 3.3 Host Connectors Vault & OAuth (`crates/icebowd/src/host/plugins/connectors/mod.rs`)

Connections are owned by the **host** (`google:work@acme.com`, `gitlab:git.acme.io`), not siloed per plugin ID, so one Google account serves Gmail + Calendar + Drive and self-hosted forges share the same `Settings → Connectors` Keychain UI.

- **Self-hosted forges:** Default to **Personal Access Tokens (PATs)** stored in the Host Connectors Vault (each self-hosted instance would otherwise need its own registered OAuth app).
- **Google OAuth verification:** `gmail.readonly` and `gmail.compose` are Google Restricted Scopes requiring CASA security assessment for public multi-user OAuth apps. Ship **Google Calendar** and/or **user-supplied (BYO) OAuth client credentials** first.
- **Phone-to-host sign-in (dedicated follow-up spec before OAuth coding):** Loopback (`127.0.0.1`) lands on the phone rather than the host, and Google Device Flow does not cover Gmail/Calendar scopes. Remote mobile sign-in requires native `ASWebAuthenticationSession` / Android Custom Tabs with an app callback (`icebow://oauth/callback`) that forwards only the one-time PKCE `(code, state)` over encrypted `icebow/2` (`connectors.finishAuth`), leaving token exchange and refresh-token storage strictly on `icebowd`.
- **Subprocess RPC (`"inject": ["auth"]`, gated by `permissions.auth`):**
  - `auth.list_accounts({ auth_id })`
  - `auth.get_token({ auth_id, account_id?, scopes? })` → returns only the short-lived `access_token` + `expires_at_ms` (and registers it with `SecretVault`'s stderr scrubber); refresh tokens never leave `icebowd`.
- **Remote MCP (`"tier": "mcp"`):** Extend `runtime` with `"transport": "streamable_http"`, `"url"`, and `"auth": "<auth_id>"` so `icebowd` injects `Authorization: Bearer` headers and handles refresh directly.

---

## 4. Phased Build Order

1. **Step 1 — Extract `ForgeProvider` with GitHub only (zero behavior change):** Introduce `crates/icebowd/src/forge/` with `ForgeProvider` + `GitHubProvider`, route `host/github.rs`, `ci_watch.rs`, `landings.rs`, and `files/branch.rs` through it, and validate against all existing CI, landing, and GitHub tests.
2. **Step 2 — Multi-forge foundations:** Add `ForgeKind` / `ForgeRemote` / `ForgeCapabilities`, normalized `AuthorTrust`, transactional SQLite schema migrations, `unlink` scoping, and Guardian + `pr_detect` rules for `glab` and `tea`.
3. **Step 3 — GitLab adapter (PAT):** Validates nested groups, `MR` terminology, and distinct approval rules against the abstraction.
4. **Step 4 — Forgejo / Codeberg adapter (PAT + `head_commit_id`), then Bitbucket.**
5. **Step 5 — Plugin `dock`:** Independent of OAuth and Forges; can ship at any point.
6. **Step 6 — Host-enforced `PluginToolCall` approvals, then Host OAuth Connections** (starting with Calendar / BYO client credentials + dedicated mobile OAuth callback design, plus Streamable HTTP MCP).
