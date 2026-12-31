# Contributing to Icebow

Thank you for helping. The quickest way in is an [issue](https://github.com/tacshi/Icebow/issues): what
happened, what you expected, and your version. **Settings → About → Report a problem** in the app fills most of
that in for you.

## Changes

For anything larger than a fix, open an issue first, so that nobody writes something that can't be taken.

1. Run Icebow from source: [docs/development.md](docs/development.md).
2. Look at how the nearest screen does it before changing what a person sees: use the shared components and
   colours, give every animation a still version, and make it work by keyboard and screen reader.
3. Put the app's words in every file of `locales/`. Say in the pull request if you need help with a language.
4. Run what covers your change: `cargo test -p <crate> <name>`, `cargo clippy -p <crate>`,
   `make check-format structure`, and `scripts/notices.py` after a change of dependencies. A pull request's CI
   leaves out the Mac app, iPhone and Windows, which are checked on `main` every three hours, so what you run is
   what catches a mistake there. Run `make pr` only when a change reaches across most of the code.
5. Open the pull request against `main`. Say what was wrong or missing, and how you know it works now.
   Screenshots help.

`AGENTS.md` has notes for coding agents, and for people with several builds going at once.

## Licence

What you contribute is under the [Apache License 2.0](LICENSE), as section 5 of it says.
