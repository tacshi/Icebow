#!/bin/bash
# Screenshots of the app on a real macOS window, written to out/*.png: the design system on
# sample data, then the home screen with no host, against a daemon started here, and, when the
# Claude Code adapter is installed for the spikes, against a daemon running that real agent.
#
#     tests/shots.sh [gallery] [works] [devices] [choices] [changes] [settings] [agent] [ask]     # all when none is named
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p out
parts="${*:-gallery works devices choices changes settings agent ask}"
adapter="$PWD/spikes/s2-agents/adapters/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js"

daemon=""
home=""
# A host of its own, in a folder short enough for a socket's path.
host() {
  home="$(mktemp -d "${TMPDIR:-/tmp}/mf-shots.XXXXXX")"
  export MAYFLY_HOME="$home"
  # Captures need no other network: with relays off the host talks to no server anywhere.
  MAYFLY_RELAY=off target/debug/mayflyd serve &
  daemon=$!
  # It is a host once its socket is there: wait for that, a few seconds at most.
  for _ in $(seq 100); do
    [ -S "$home/mayflyd.sock" ] && return
    perl -e 'select(undef, undef, undef, 0.05)'
  done
  echo "the host did not start" >&2
  return 1
}
gone() {
  if [ -n "$daemon" ]; then kill "$daemon" 2>/dev/null || true; wait "$daemon" 2>/dev/null || true; daemon=""; fi
  if [ -n "$home" ]; then rm -r "$home"; home=""; fi
}
trap gone EXIT

# A throwaway repository in the host's folder, with one commit, added to the host as a project.
tides() {
  repo="$home/code/tide-tables"
  mkdir -p "$repo"
  printf '# tide-tables\n\nPrints high and low water for Whitby, from a table in `tides.csv`.\n' > "$repo/README.md"
  printf 'day,high,low\nmon,04:12,10:31\ntue,05:03,11:20\nwed,05:51,12:06\n' > "$repo/tides.csv"
  git -C "$repo" init --quiet
  git -C "$repo" add --all
  git -C "$repo" -c user.name=Ada -c user.email=ada@example.com commit --quiet -m first
  target/debug/mayflyd add "$repo"
}

if [[ " $parts " == *" gallery "* ]]; then
  MAYFLY_SHOW=gallery nsh test --target macos tests/shots.test.tsx
fi

cargo build -p mayflyd
if [[ " $parts " == *" works "* ]]; then
  home="$(mktemp -d "${TMPDIR:-/tmp}/mf-shots.XXXXXX")"
  MAYFLY_HOME="$home" nsh test --target macos tests/works-shots.test.tsx --filter "no host"
  rm -r "$home"; home=""
  # No agent named: the stand-in takes every turn.
  MAYFLY_AGENT="" host
  nsh test --target macos tests/works-shots.test.tsx --filter "a host"
  gone
fi

# A window made narrow and wide again: what its bar and its Line say is still drawn.
if [[ " $parts " == *" resize "* ]]; then
  MAYFLY_AGENT="" host
  nsh test --target macos tests/resize-shots.test.tsx
  gone
fi

# The host's own screen adding a device: the pairing code as a picture for a phone's camera.
if [[ " $parts " == *" devices "* ]]; then
  MAYFLY_AGENT="" host
  nsh test --target macos tests/works-shots.test.tsx --filter "the devices"
  gone
fi

# The daemon's scripted agent, which asks to be allowed the same thing every time.
if [[ " $parts " == *" choices "* ]]; then
  cargo build -p mayflyd --examples
  MAYFLY_AGENT="$PWD/target/debug/examples/scripted_agent" host
  nsh test --target macos tests/works-shots.test.tsx --filter "the choices"
  gone
fi

# The same scripted agent in a real repository, where it changes two files: the Work's Changes,
# and the page the host serves for them.
if [[ " $parts " == *" changes "* ]]; then
  cargo build -p mayflyd --examples
  MAYFLY_AGENT="$PWD/target/debug/examples/scripted_agent" host
  tides
  nsh test --target macos tests/works-shots.test.tsx --filter "the changes"
  gone
fi

# Settings, and a second computer: another host started here under a name of its own, paired
# with the first as `mayflyd pair` pairs two hosts. What it hands over is saved in a folder of
# the run's own, never among a person's downloads.
if [[ " $parts " == *" settings "* ]]; then
  cargo build -p mayflyd --examples
  other="$(mktemp -d "${TMPDIR:-/tmp}/mf-shots.XXXXXX")"
  MAYFLY_HOME="$other" MAYFLY_RELAY=off MAYFLY_AGENT="$PWD/target/debug/examples/scripted_agent" target/debug/mayflyd serve &
  second=$!
  for _ in $(seq 100); do
    [ -S "$other/mayflyd.sock" ] && break
    perl -e 'select(undef, undef, undef, 0.05)'
  done
  MAYFLY_HOME="$other" target/debug/mayflyd name "The studio PC"
  MAYFLY_AGENT="$PWD/target/debug/examples/scripted_agent" host
  tides
  target/debug/mayflyd pair "$(MAYFLY_HOME="$other" target/debug/mayflyd invite)"
  # A picture to attach, where the run can name it: a script is told no folder of this one's.
  mkdir -p /tmp/mayfly-shots && cp tests/fixtures/tide-chart.png "/tmp/mayfly-shots/tide chart.png"
  MAYFLY_DOWNLOADS="$home/downloads" nsh test --target macos tests/settings-shots.test.tsx || status=$?
  rm -r /tmp/mayfly-shots
  kill "$second" 2>/dev/null || true; wait "$second" 2>/dev/null || true
  rm -r "$other"
  gone
  [ -z "${status:-}" ] || exit "$status"
fi

if [[ " $parts " == *" agent "* ]] && [ -f "$adapter" ]; then
  MAYFLY_AGENT="node $adapter" host
  tides
  nsh test --target macos tests/works-shots.test.tsx --filter "an agent"
  gone
fi

# The same agent in a mode that asks before it writes, for what a request looks like, and then
# what it changed.
if [[ " $parts " == *" ask "* ]] && [ -f "$adapter" ]; then
  MAYFLY_AGENT="node $adapter" MAYFLY_MODE=default host
  tides
  nsh test --target macos tests/works-shots.test.tsx --filter "a request"
  gone
fi
