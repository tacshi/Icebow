# Working in Icebow

## Rust builds and tests share one computer

Several sessions often build this workspace on the same computer at once. The big crates (`icebow`,
`icebowd`) can take 4–7 GB of RAM each in `rustc`: a computer with RAM to spare runs several at once
with ease, while two can push a busy 16 GB machine into swap. Go by what is free, not by a fixed rule.

- Run only the tests and lints that cover what changed: one package (`cargo test -p icebowd`,
  `cargo clippy -p icebowd`), one test target (`--test integration`), or a name filter
  (`cargo test -p icebowd claims`). Run workspace-wide commands (`cargo test --workspace`,
  `cargo clippy --workspace`, `make lint`, `make check`, `make test`, `make pr`) only when a change
  reaches across most of the code, or when asked.
- Check the load before a heavy build or clippy run: `list_computers` (`computer: "here"` or this
  computer's name, `running_only: true`) or the reply of `claim` says how much RAM is free. With about
  7 GB free, start yours alongside other builds; when RAM is short, wait for them to finish.
- Leave locking to Cargo: don't `claim` the Cargo target folder, as that holds every other session back
  for the whole build. A build that prints `Blocking waiting for file lock` is queued, not hung: let it
  wait, and don't kill it or start a second one.
