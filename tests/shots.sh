#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p out
parts="${*:-works history devices choices changes results settings agents agent ask welcome}"
adapter="$(command -v claude-agent-acp || true)"

daemon=""
home=""
host() {
  home="$(mktemp -d "${TMPDIR:-/tmp}/mf-shots.XXXXXX")"
  export GANNET_HOME="$home"
  # Set up already, unless a part shows setting up.
  [ -n "${welcoming:-}" ] || printf 'welcomed=role,agents,history,permissions,phone\n' > "$home/prefs"
  GANNET_RELAY=off target/debug/gannetd serve &
  daemon=$!
  for _ in $(seq 100); do
    [ -S "$home/gannetd.sock" ] && return
    perl -e 'select(undef, undef, undef, 0.05)'
  done
  echo "the host did not start" >&2
  return 1
}
gone() {
  if [ -n "$daemon" ]; then kill "$daemon" 2>/dev/null || true; wait "$daemon" 2>/dev/null || true; daemon=""; fi
  if [ -n "$home" ]; then rm -rf "$home"; home=""; fi
}
trap gone EXIT

tides() {
  repo="$home/code/tide-tables"
  mkdir -p "$repo"
  printf '# tide-tables\n\nPrints high and low water for Whitby, from a table in `tides.csv`.\n' > "$repo/README.md"
  printf 'day,high,low\nmon,04:12,10:31\ntue,05:03,11:20\nwed,05:51,12:06\n' > "$repo/tides.csv"
  git -C "$repo" -c init.defaultBranch=main init --quiet
  git -C "$repo" add --all
  git -C "$repo" -c user.name=Ada -c user.email=ada@example.com commit --quiet -m first
  target/debug/gannetd add "$repo"
}

cargo build -p gannetd
if [[ " $parts " == *" works "* ]]; then
  home="$(mktemp -d "${TMPDIR:-/tmp}/mf-shots.XXXXXX")"
  GANNET_HOME="$home" GANNET_DAEMON="$home/no-such-program" nsh test --target macos tests/sessions-shots.test.tsx --filter "no host"
  rm -r "$home"; home=""
  GANNET_AGENT="" host
  mkdir -p /tmp/gannet-shots && cp tests/fixtures/tide-chart.png "/tmp/gannet-shots/tide chart.png"
  printf 'High water at 04:12.\n' > "/tmp/gannet-shots/tide notes.txt"
  nsh test --target macos tests/sessions-shots.test.tsx --filter "a host" || status=$?
  rm -r /tmp/gannet-shots
  gone
  [ -z "${status:-}" ] || exit "$status"
fi

# Sessions an agent's own app kept in `folder`, as `app` (claude or codex) writes them, last written
# an hour ago: `title` and what was said, a line each.
kept() {
  local app="$1" folder="$2" id="$3" title="$4" said="$5" reply="$6" file
  if [ "$app" = claude ]; then
    file="$apps/.claude/projects/$(echo "$folder" | tr '/' '-')/$id.jsonl"
    mkdir -p "$(dirname "$file")"
    printf '{"type":"ai-title","aiTitle":"%s"}\n{"type":"user","cwd":"%s","entrypoint":"cli","timestamp":"2026-12-03T09:00:00.000Z","message":{"role":"user","content":"%s"}}\n{"type":"assistant","timestamp":"2026-12-03T09:01:00.000Z","message":{"role":"assistant","content":[{"type":"text","text":"%s"}]}}\n' \
      "$title" "$folder" "$said" "$reply" > "$file"
  else
    file="$apps/.codex/sessions/2026/12/02/rollout-$id.jsonl"
    mkdir -p "$(dirname "$file")"
    printf '{"type":"session_meta","payload":{"id":"%s","cwd":"%s","originator":"codex-tui","source":"cli","timestamp":"2026-12-02T09:00:00.000Z"}}\n{"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":"%s"}]}}}\n{"type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","content":[{"type":"text","text":"%s"}]}}}\n' \
      "$id" "$folder" "$said" "$reply" > "$file"
  fi
  perl -e 'my $then = time - 3600; utime $then, $then, @ARGV' "$file"
}

if [[ " $parts " == *" welcome "* ]]; then
  cargo build -p gannetd --examples
  home="$(mktemp -d "${TMPDIR:-/tmp}/mf-shots.XXXXXX")"
  GANNET_HOME="$home" GANNET_DAEMON="$home/no-such-program" nsh test --target macos tests/welcome-shots.test.tsx --filter "where agents work" || status=$?
  rm -r "$home"; home=""
  [ -z "${status:-}" ] || exit "$status"
  apps="$(mktemp -d "${TMPDIR:-/tmp}/mf-apps.XXXXXX")"
  for project in tide-tables harbour-site scratch; do mkdir -p "$apps/code/$project"; done
  kept claude "$apps/code/tide-tables" t1 "Fix the flaky tide test" "Why does the tide test flake?" "A race in setup."
  kept claude "$apps/code/tide-tables" t2 "Add Scarborough tides" "Add Scarborough to the table" "Added it."
  kept codex "$apps/code/tide-tables" t3 "" "Print the next high water" "Done."
  kept codex "$apps/code/harbour-site" h1 "" "Make the harbour map load faster" "It loads in half the time."
  kept claude "$apps/code/scratch" s1 "Try a CSV parser" "Which CSV parser is smallest?" "csv-core."
  export GANNET_AGENT_HISTORY="$apps"
  welcoming=1 GANNET_AGENT="$PWD/target/debug/examples/scripted_agent" host
  nsh test --target macos tests/welcome-shots.test.tsx --filter "the steps" || status=$?
  gone
  unset GANNET_AGENT_HISTORY
  rm -r "$apps"
  [ -z "${status:-}" ] || exit "$status"
fi

if [[ " $parts " == *" resize "* ]]; then
  GANNET_AGENT="" host
  nsh test --target macos tests/resize-shots.test.tsx
  gone
fi

if [[ " $parts " == *" simulator "* ]]; then
  cargo build -p gannetd --examples
  ports="$(mktemp)"
  target/debug/examples/fake_adb > "$ports" &
  adb=$!
  until [ -s "$ports" ]; do perl -e 'select(undef, undef, undef, 0.05)'; done
  export ANDROID_ADB_SERVER_PORT="$(cat "$ports")"
  GANNET_AGENT="" host
  nsh test --target macos tests/simulator-shots.test.tsx || status=$?
  gone
  kill "$adb" 2>/dev/null || true; wait "$adb" 2>/dev/null || true
  unset ANDROID_ADB_SERVER_PORT
  rm "$ports"
  [ -z "${status:-}" ] || exit "$status"
fi

if [[ " $parts " == *" devices "* ]]; then
  GANNET_AGENT="" host
  nsh test --target macos tests/sessions-shots.test.tsx --filter "the devices"
  gone
fi

if [[ " $parts " == *" history "* ]]; then
  cargo build -p gannetd --examples
  GANNET_AGENT="$PWD/target/debug/examples/scripted_agent" host
  nsh test --target macos tests/sessions-shots.test.tsx --filter "the history"
  gone
fi

if [[ " $parts " == *" choices "* ]]; then
  cargo build -p gannetd --examples
  GANNET_AGENT="$PWD/target/debug/examples/scripted_agent" host
  nsh test --target macos tests/sessions-shots.test.tsx --filter "the choices"
  gone
fi

if [[ " $parts " == *" changes "* ]]; then
  cargo build -p gannetd --examples
  GANNET_AGENT="$PWD/target/debug/examples/scripted_agent" host
  tides
  nsh test --target macos tests/sessions-shots.test.tsx --filter "the changes"
  gone
fi

if [[ " $parts " == *" results "* ]]; then
  cargo build -p gannetd --examples
  GANNET_AGENT="$PWD/target/debug/examples/scripted_agent" host
  tides
  nsh test --target macos tests/sessions-shots.test.tsx --filter "the results"
  gone
fi

if [[ " $parts " == *" settings "* ]]; then
  cargo build -p gannetd --examples
  other="$(mktemp -d "${TMPDIR:-/tmp}/mf-shots.XXXXXX")"
  GANNET_HOME="$other" GANNET_RELAY=off GANNET_AGENT="$PWD/target/debug/examples/scripted_agent" target/debug/gannetd serve &
  second=$!
  for _ in $(seq 100); do
    [ -S "$other/gannetd.sock" ] && break
    perl -e 'select(undef, undef, undef, 0.05)'
  done
  GANNET_HOME="$other" target/debug/gannetd name "The studio PC"
  mkdir -p "$other/code/windows-build"
  GANNET_HOME="$other" target/debug/gannetd add "$other/code/windows-build"
  GANNET_AGENT="$PWD/target/debug/examples/scripted_agent" host
  tides
  target/debug/gannetd pair "$(GANNET_HOME="$other" target/debug/gannetd invite | tail -n 1)"
  mkdir -p /tmp/gannet-shots && cp tests/fixtures/tide-chart.png "/tmp/gannet-shots/tide chart.png"
  GANNET_DOWNLOADS="$home/downloads" nsh test --target macos tests/settings-shots.test.tsx || status=$?
  rm -r /tmp/gannet-shots
  kill "$second" 2>/dev/null || true; wait "$second" 2>/dev/null || true
  rm -r "$other"
  gone
  [ -z "${status:-}" ] || exit "$status"
fi

if [[ " $parts " == *" github "* ]]; then
  cargo build -p gannetd --examples
  GANNET_GH="$PWD/target/debug/examples/fake_gh" GANNET_AGENT="$PWD/target/debug/examples/scripted_agent" host
  repo="$home/code/tide-tables"
  mkdir -p "$repo"
  printf '# tide-tables\n\nPrints high and low water for Whitby, from a table in `tides.csv`.\n' > "$repo/README.md"
  printf 'day,high,low\nmon,04:12,10:31\ntue,05:03,11:20\nwed,05:51,12:06\n' > "$repo/tides.csv"
  git -C "$repo" -c init.defaultBranch=main init --quiet
  git -C "$repo" add --all
  git -C "$repo" -c user.name=Ada -c user.email=ada@example.com commit --quiet -m first
  git -C "$repo" remote add origin https://github.com/ada/storefront.git
  printf 'main\n' > "$repo/.git/fake-open-pr"
  head_sha="$(git -C "$repo" rev-parse HEAD)"
  cat > "$repo/.git/fake-graphql.json" <<EOF
{
  "data": {
    "viewer": { "login": "ada" },
    "repository": {
      "mergeCommitAllowed": true,
      "squashMergeAllowed": true,
      "rebaseMergeAllowed": true,
      "pullRequest": {
        "number": 12,
        "title": "Fix the Tuesday times",
        "url": "https://github.com/ada/storefront/pull/12",
        "state": "OPEN",
        "body": "Updates Tuesday tide calculation for Whitby harbour and adds regression coverage for spring tides.",
        "isDraft": false,
        "isCrossRepository": false,
        "headRefName": "tide-fix",
        "baseRefName": "main",
        "headRefOid": "$head_sha",
        "mergeable": "MERGEABLE",
        "reviewDecision": "APPROVED",
        "additions": 14,
        "deletions": 3,
        "changedFiles": 2,
        "updatedAt": "2026-12-01T10:00:00Z",
        "author": { "login": "ada" },
        "labels": { "nodes": [{ "name": "bug" }] },
        "commits": {
          "nodes": [{
            "commit": {
              "statusCheckRollup": {
                "contexts": {
                  "nodes": [
                    { "__typename": "CheckRun", "name": "test (macos)", "status": "COMPLETED", "conclusion": "SUCCESS", "detailsUrl": "https://github.com/ada/storefront/actions/runs/77", "isRequired": true },
                    { "__typename": "CheckRun", "name": "clippy", "status": "COMPLETED", "conclusion": "SUCCESS", "detailsUrl": "https://github.com/ada/storefront/actions/runs/78", "isRequired": true }
                  ]
                }
              }
            }
          }]
        },
        "reviewThreads": {
          "nodes": [{
            "id": "rt1",
            "isResolved": false,
            "isOutdated": false,
            "path": "src/tides.rs",
            "line": 42,
            "comments": {
              "nodes": [{
                "id": "rc1",
                "body": "Could we also guard against empty CSV rows here?",
                "createdAt": "2026-12-01T11:30:00Z",
                "author": { "login": "grace" }
              }]
            }
          }]
        },
        "comments": { "nodes": [] }
      }
    }
  }
}
EOF
  target/debug/gannetd add "$repo"
  other="$home/code/harbour-lights"
  mkdir -p "$other"
  printf '# harbour-lights\n' > "$other/README.md"
  git -C "$other" -c init.defaultBranch=main init --quiet
  git -C "$other" add --all
  git -C "$other" -c user.name=Ada -c user.email=ada@example.com commit --quiet -m first
  git -C "$other" remote add origin https://github.com/ada/harbour-lights.git
  target/debug/gannetd add "$other"
  nsh test --target macos tests/github-shots.test.tsx || status=$?
  gone
  [ -z "${status:-}" ] || exit "$status"
fi

if [[ " $parts " == *" agents "* ]]; then
  GANNET_AGENT="" host
  nsh test --target macos tests/agents-shots.test.tsx || status=$?
  gone
  [ -z "${status:-}" ] || exit "$status"
fi

if [[ " $parts " == *" agent "* ]] && [ -n "$adapter" ]; then
  GANNET_AGENT="$adapter" host
  tides
  nsh test --target macos tests/sessions-shots.test.tsx --filter "an agent"
  gone
fi

if [[ " $parts " == *" ask "* ]] && [ -n "$adapter" ]; then
  GANNET_AGENT="$adapter" GANNET_MODE=default host
  tides
  nsh test --target macos tests/sessions-shots.test.tsx --filter "a request"
  gone
fi
