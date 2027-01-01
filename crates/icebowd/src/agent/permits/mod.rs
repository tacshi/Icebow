//! What an agent may do without asking the person.
//!
//! ```text
//! always     what the person lets a session run, and everyday git
//! guardian   what is safe, what is always asked, and who judges the rest
//! sleep      commands that only wait, which are interrupted
//!    |
//! programs, builds          what each program does with what it is given
//! git, forges -> told       what a git or gh command does, and the files it takes
//!    |
//! walk                      where each command of a line may run
//!    |
//! line, flags, paths, fill  how a line, its options and its files are read
//! ```

pub(super) mod always;
mod builds;
mod fill;
mod flags;
mod forges;
mod git;
pub(super) mod guardian;
mod line;
mod paths;
mod programs;
pub(super) mod sleep;
#[cfg(test)]
mod tests;
mod told;
mod walk;

pub(super) use line::Shell;
