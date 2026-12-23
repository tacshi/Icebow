# Forge Plugins

Status: implemented. Extends [`forge-and-connectors.md`](forge-and-connectors.md).

## 1. Goal

A plugin can add a code host, Azure DevOps first, and it shows up in the native Forge screens, PR Watch, auto-settlement and the agents' `forge` tool.

The UI stays native. A plugin supplies data and actions only.

Not in the first version: self-hosted hosts that the person types in, plugin-drawn PR screens, and replacing any built-in forge.

## 2. Shape

Today the registry names each adapter, and anything it does not recognize in a folder falls through to GitHub:

```text
 Forge screens · PR Watch · Landings · forge tool
                      |
                ForgeRegistry
       +----------+---+------+-----------+
    GitHub     GitLab    Forgejo    Bitbucket
```

Proposed: one more adapter that stands for every plugin forge. `files/forge` declares what it needs from the plugin runtime, and the runtime implements it, the way `ForgeOAuthSource` is already implemented by `HostConnectors`. `files/forge` never imports `host::plugins`.

```text
 Forge screens · PR Watch · Landings · forge tool
                      |
                ForgeRegistry
       +----------+---+------+-----------+-----------------+
    GitHub     GitLab    Forgejo    Bitbucket     PluginForgeProvider
                                                     |          |
                                          declarations       trait ForgeBridge
                                        (URL patterns,              ^
                                         sync, no process)          | implements
                                                            plugin runtime
                                                                    |  icebow-plugin/1
                                                              plugin process
```

Registry changes:

- Plugin forges can be enabled and disabled while the host runs, so `provider_for_*` returns `Arc<dyn ForgeProvider>` instead of `&dyn ForgeProvider`, and the returned futures own it.
- Declared plugin hosts are matched before the GitHub fallback.

## 3. Identity

Add one variant, `ForgeKind::Plugin` (wire and database value `"plugin"`). The host name says which plugin: `(Plugin, "dev.azure.com", "org/project/repo")`.

- `ForgeKind` stays `Copy`.
- An older app decodes `"plugin"` as `Unknown`, which the enum already allows.
- `session_github_links` and `pr_reviews` already key on `forge` and `forge_host`, so no migration is needed. `ForgeKind::from_db` needs the new arm.
- A host belongs to one forge. A plugin claiming a built-in host, a connected host, or another enabled plugin's host is refused at install or enable.

## 4. Manifest

Requires `"tier": "subprocess"`, `"runtime": { "persistent": true }` and `"forge"` in `inject`.

```json
"forges": [{
  "id": "azure-devops",
  "name": "Azure DevOps",
  "pr_term": "PR",
  "host": "dev.azure.com",
  "auth": "azure",
  "git_username": "icebow",
  "remotes": [
    "https://dev.azure.com/{repo:3:_git}",
    "git@ssh.dev.azure.com:v3/{repo:3}"
  ],
  "urls": {
    "pull": "https://dev.azure.com/{repo:3:_git}/pullrequest/{number}"
  },
  "capabilities": { "drafts": true, "review_threads": true, "delete_remote_branch": true }
}]
```

`{repo:3}` matches three path segments and yields `org/project/repo`. `{repo:3:_git}` is the same with a literal `_git` before the last segment. Segments are percent-decoded. The patterns are matched in the host, because remote and URL parsing is synchronous and frequent and must work while the plugin is stopped. They also let SSH remotes on a different host name map to the one `host`.

## 5. Protocol

One new host-to-plugin request: `plugin.forge` with `{ forge, op, host, repo, params }`. Replies use the existing `icebow-proto` JSON shapes (`PullSummary`, `PullDetail` and so on).

| Op | Required | Reply |
| --- | --- | --- |
| `repos.list` | yes | repositories the account can reach |
| `pulls.list` (state, query, source branch) | yes | pull summaries |
| `pulls.get` | yes | detail: head and base SHA, checks, threads, merge methods, fork flag, viewer |
| `pulls.diff` | yes | `{ diff, next? }` pages, or `{ base, head }` for the host to diff with git |
| `pulls.merge`, `pulls.review`, `comments.post` | yes | new head SHA, or nothing |
| `issues.list`, `issues.get` | no | without them the issue list is empty |
| `branches.delete` | `delete_remote_branch` | |
| `pulls.revert` | `revert_pr` | new pull number |
| `checks.logs` | `check_logs` | text |

The host derives the rest of `ForgeProvider` from these, so a plugin author does not write them: `branch_pr` and `open_pulls` from `pulls.list`; `pr_head_sha`, `merged_branch`, `pull_link_meta` and the PR Watch snapshot from `pulls.get`. `check_quota` returns nothing.

## 6. Rules the host keeps

A plugin forge can merge code and feed text to agents, so these are not left to the plugin.

- **A failure means "unknown".** A timeout, crash or error reply never reads as "no pull request", "merged" or "checks passed".
- **Identity is the host's.** The host sets `forge`, `forge_host`, `repo`, `linked_sessions`, `reviewed_head_sha` and `project` itself, and drops URLs that are not on the declared host.
- **Merge.** The host reads the head again and refuses a mismatch before calling `pulls.merge`, which also gets `expected_head_sha`. `expected_head_sha_merge` is true only if the forge rejects a stale head itself. After a timeout the host reads the pull request again and does not retry.
- **Branch deletion.** The host decides: merged, not from a fork, and the branch tip equals the merged head. Only then does it call `branches.delete`.
- **Comment trust.** PR Watch wakes agents only on trusted remarks. A remark without `"trusted": true` is untrusted. A plugin that sets it decides whose text can wake an agent, so the install approval says so.
- **Git credentials.** `icebowd git-credential` reads the connector token for the forge's `auth` and returns it with `git_username`, without starting the plugin. The token goes only to the declared `host`, which the install approval names.
- **No borrowed sign-ins.** A forge's `auth` may not name a built-in provider except a fixed pair, such as `microsoft` with `dev.azure.com`. Otherwise a plugin could have git send a GitHub token to its own server.

Guardian's hard gate knows `gh`, `glab` and `tea`. A plugin cannot add to it: in `permission.classify`, `ask` only abstains. Shipping the Azure plugin therefore needs a native rule for `az repos pr`.

## 7. Limits

- Forge ops get 30 s. The general plugin call limit of 15 s is shorter than the built-in adapters allow for a merge.
- A reply line over 2 MB is dropped, so `pulls.diff` pages at file boundaries and the host caps the total.
- Error replies do not count toward the circuit breaker; crashes and timeouts already do.

## 8. App changes

- **Names.** `ForgeKind::display_name()` and `pr_term()` cannot know a plugin's. `PluginSummary` gains `{ host, name, pr_term }` per forge, and call sites look up by kind and host. The logo is the generic code glyph.
- **Capabilities.** `forge_can` reads empty capabilities as "does everything", for old hosts. A plugin with no optional features would be offered all of them. Add `ForgeCapabilities.declared`, always set for plugin forges.
- **Sign-in.** The host can store a pasted key for any provider id, but the custom connector form asks for OAuth URLs. Connectors needs a key field for a forge plugin's provider.

## 9. Build order

1. **Seam, no behavior change.** `ForgeBridge`, `Arc` providers, `ForgeKind::Plugin`, `declared`.
2. **Plugin adapter.** Manifest, patterns, ops, git credential, the rules in section 6.
3. **Conformance.** A test-only Bitbucket plugin run against the mock server the built-in adapter's tests use, comparing results. The built-in stays: replacing it would rewrite stored `bitbucket` links and make a working forge depend on Node.
4. **App.** Names, key sign-in.
5. **Azure DevOps plugin**, with the Guardian rule.

Bitbucket does not exercise three-segment repositories or a second SSH host name, so those need pattern tests of their own in step 2.

## 10. Azure DevOps details confirmed

- **Authentication:** The built-in Microsoft connector requests Microsoft Graph scopes, which do not cover Azure DevOps (`vso.code`). The first version (`plugins/azure-devops`) uses an Azure DevOps personal access token stored under its own connector (`azure-devops`) via the key sign-in flow in Settings → Connectors.
- **Diffs:** Azure DevOps has no unified `.diff` REST endpoint; `pulls.diff` returns `{ base, head }` commit SHAs and `icebowd` computes the unified diff locally via `git diff` (fetching missing commits from `origin` if needed).
- **Legacy remotes:** Old `{org}.visualstudio.com` remotes are not covered by one fixed `host` (`dev.azure.com`).
