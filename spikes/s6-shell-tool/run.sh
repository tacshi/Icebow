#!/bin/bash
# Runs every variant of the spike against one agent, one after another.
#     ./run.sh <claude|codex> [variant...]
set -u
agent=$1; shift
adapters=../s2-agents/adapters/node_modules/@agentclientprotocol
case $agent in
  claude) entry=$adapters/claude-agent-acp/dist/index.js ;;
  codex)  entry=$adapters/codex-acp/dist/index.js ;;
  *) echo "usage: ./run.sh <claude|codex> [both told off long work]"; exit 2 ;;
esac
mkdir -p reports
for variant in "${@:-both told off long work}"; do
  for v in $variant; do
    case $v in
      both|told) how=$v;  steps=echo,task ;;
      off)       how=off; steps=echo,slow,ask,stop,task,perm ;;
      long)      how=off; steps=long ;;
      work)      how=off; steps=fix,serve ;;
    esac
    ./target/debug/probe "$agent-$v" "$how" "$steps" -- node "$entry" > "reports/$agent-$v.json" 2> "reports/$agent-$v.err"
    echo "$agent-$v: exit $?"
  done
done
