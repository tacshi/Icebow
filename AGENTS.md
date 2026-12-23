# Working in Icebow

## Rust builds and tests share one computer

Several sessions often build this workspace on the same computer at once. The big crates (`icebow`,
`icebowd`) take 4–7 GB of RAM each in `rustc`, so two at once can push a 16 GB machine into swap.

- Run only the tests and lints that cover what changed: one package (`cargo test -p icebowd`,
  `cargo clippy -p icebowd`), one test target (`--test errands`), or a name filter
  (`cargo test -p icebowd claims`). Run workspace-wide commands (`cargo test --workspace`,
  `cargo clippy --workspace`, `make lint`, `make check`, `make test`, `make pr`) only when a change
  reaches across most of the code, or when asked.
- Check the load before a heavy build or clippy run: `list_computers` (`computer: "here"` or this
  computer's name, `running_only: true`) or the reply of `claim` says how much RAM is free and which
  Rust compiles run or wait. When RAM is short, wait for other builds to finish rather than starting
  another.
- Computers here may run `rustc-gate`, which lets one workspace-crate compile run at a time across
  every session. A build that prints `rustc-gate: waiting for another workspace-crate compile` is
  queued, not hung: let it wait, and don't kill it or start a second one. Note that `cargo clippy`
  replaces Cargo's workspace wrapper with `clippy-driver` and bypasses `rustc-gate` (so it neither
  queues nor appears in the queue): never run `cargo clippy` alongside another Rust build.
