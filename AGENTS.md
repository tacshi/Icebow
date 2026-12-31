# Working in Icebow

- Test and lint only what changed: `cargo test -p icebowd claims`, `cargo clippy -p icebowd`, then
  `make check-format structure`. Run the whole workspace (`make check`, `make test`, `make pr`) only
  when a change reaches across most of the code, or when asked.
- When a change touches both, test them in one command (`cargo test -p icebowd -p icebow <filter>`), not
  one after the other, so Cargo can build them side by side. Do so on other computers too.
- `icebow` and `icebowd` take several GB of RAM each to build, and other sessions may be building too.
  If free RAM is short (`list_computers`), wait.
- Leave locking to Cargo: `Blocking waiting for file lock` means queued, not hung. Don't kill it, start
  a second build, or `claim` the target folder.
