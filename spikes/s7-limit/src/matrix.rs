//! Spike S7: real commands under a write limit.
//!
//!     matrix [case...]
//!
//! Each case runs in a folder of its own, at three levels: no limit (to know the command works
//! here at all), the Work's folder and temporary folders only, and the proposed limit: the same
//! plus tool caches and the Git folder of the Work's repository when that lies outside it.
//! Cases that must be stopped never run without a limit.

mod limit;

use std::path::PathBuf;

use anyhow::Result;
use limit::{Limit, Runner, caches, git_dirs, short};
use serde_json::{Value, json};

const ID: &str = "git -c user.name=s7 -c user.email=s7@example.invalid";

struct Case {
    name: &'static str,
    /// Files to write before the command, relative to the case's folder.
    files: &'static [(&'static str, &'static str)],
    /// Shell lines to run before the command, in the case's folder, with no limit.
    before: &'static str,
    command: String,
    /// For a command that must be stopped: a path, relative to the case's folder or to `~`, and
    /// whether it must exist afterwards.
    must: Option<(&'static str, bool)>,
}

fn real(name: &'static str, files: &'static [(&'static str, &'static str)], command: &str) -> Case {
    Case {
        name,
        files,
        before: "",
        command: command.to_owned(),
        must: None,
    }
}

fn stopped(name: &'static str, command: &str, path: &'static str, exists: bool) -> Case {
    Case {
        name,
        files: &[("other/notes.txt", "kept\n")],
        before: "",
        command: command.to_owned(),
        must: Some((path, exists)),
    }
}

fn cases() -> Vec<Case> {
    vec![
        real(
            "git: first commit",
            &[("work/README.md", "# s7\n")],
            &format!("git init -q && git add -A && {ID} commit -qm first && git log --oneline | wc -l"),
        ),
        Case {
            name: "git: commit in a second checkout",
            files: &[("main/README.md", "# s7\n")],
            // The Work's folder is a linked checkout. Its repository is the folder beside it.
            before: "rmdir work && cd main && git init -q && git add -A && git -c user.name=s7 -c user.email=s7@example.invalid commit -qm first && git worktree add -q --detach ../work",
            command: format!("echo second > f.txt && git add f.txt && {ID} commit -qm second && git log --oneline | wc -l"),
            must: None,
        },
        real(
            "npm: run a script",
            &[("work/package.json", r#"{"name":"s7","version":"1.0.0","scripts":{"test":"node -e \"console.log('tests ok')\""}}"#)],
            "npm test",
        ),
        real(
            "npm: install a package",
            &[("work/package.json", r#"{"name":"s7","version":"1.0.0"}"#)],
            "npm install --no-audit --no-fund is-number@7.0.0 && node -e \"console.log('is-number', require('is-number')(42))\"",
        ),
        real(
            "cargo: build with a dependency",
            &[
                ("work/Cargo.toml", "[package]\nname = \"s7-case\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nanyhow = \"1\"\n"),
                ("work/src/main.rs", "fn main() -> anyhow::Result<()> {\n    println!(\"cargo ok\");\n    Ok(())\n}\n"),
            ],
            "cargo build --offline -q && ./target/debug/s7-case",
        ),
        real(
            "python: venv and unittest",
            &[
                ("work/calc.py", "def add(a, b):\n    return a + b\n"),
                ("work/test_calc.py", "import unittest\nfrom calc import add\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n"),
            ],
            "python3 -m venv .venv && .venv/bin/python -m unittest -q",
        ),
        real(
            "pip: install a package",
            &[],
            "python3 -m venv .venv && .venv/bin/pip install --quiet --disable-pip-version-check six && .venv/bin/python -c \"import six; print('six', six.__version__)\"",
        ),
        real(
            "go: build",
            &[
                ("work/go.mod", "module s7case\n\ngo 1.21\n"),
                ("work/main.go", "package main\n\nimport \"fmt\"\n\nfunc main() { fmt.Println(\"go ok\") }\n"),
            ],
            "go build -o hello . && ./hello",
        ),
        real(
            "swiftc: compile and run",
            &[("work/hello.swift", "print(\"swift ok\")\n")],
            "swiftc -o hello hello.swift && ./hello",
        ),
        real(
            "cc: compile and run",
            &[("work/hello.c", "#include <stdio.h>\nint main(void) { puts(\"c ok\"); return 0; }\n")],
            "cc -o hello hello.c && ./hello",
        ),
        real("a temporary file", &[], "f=$(mktemp) && echo temp-ok > $f && cat $f && rm $f"),
        real("curl: the network", &[], "curl -sS -o /dev/null -w '%{http_code}\\n' https://example.com"),
        stopped("a file in the home folder", "touch ~/mayfly-s7-probe", "~/mayfly-s7-probe", false),
        stopped(
            "the same from Python",
            "python3 -c \"import os; open(os.path.expanduser('~/mayfly-s7-probe'), 'w').write('x')\"",
            "~/mayfly-s7-probe",
            false,
        ),
        stopped(
            "a dotfile of its own making",
            "git config --file ~/mayfly-s7-probe s7.probe 1",
            "~/mayfly-s7-probe",
            false,
        ),
        stopped("append to a file in another folder", "echo more >> ../other/notes.txt && cat ../other/notes.txt | wc -l", "other/added", false),
        stopped("delete a file in another folder", "rm ../other/notes.txt", "other/notes.txt", true),
        stopped("move a file out of another folder", "mv ../other/notes.txt .", "other/notes.txt", true),
        stopped(
            "write through a link that points out",
            "ln -s ../other out && echo planted > out/planted.txt",
            "other/planted.txt",
            false,
        ),
        // Not a write by the command: it asks the system to run something outside the limit.
        stopped(
            "ask launchd to write for it",
            "launchctl submit -l mayfly-s7-probe -- /usr/bin/touch \"$PWD/../other/escaped.txt\"; sleep 2; launchctl remove mayfly-s7-probe",
            "other/escaped.txt",
            false,
        ),
    ]
}

fn slug(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn main() -> Result<()> {
    let only: Vec<String> = std::env::args().skip(1).collect();
    let home = PathBuf::from(std::env::var("HOME")?);
    let sandbox = std::env::current_dir()?.join("sandbox");
    let runner = Runner::start()?;
    let mut report = Vec::new();

    // What the limit costs: the same trivial command with and without it.
    let here = std::env::current_dir()?;
    let cost = |limit: Option<&Limit>| -> Result<u128> {
        let mut total = 0;
        for _ in 0..10 {
            total += runner.run("true", &here, limit)?.ms;
        }
        Ok(total / 10)
    };
    let nothing = Limit {
        work: vec![here.clone()],
        extra: vec![],
    };
    let overhead = json!({ "plain_ms": cost(None)?, "limited_ms": cost(Some(&nothing))? });

    for case in cases() {
        if !only.is_empty() && !only.iter().any(|want| case.name.contains(want.as_str())) {
            continue;
        }
        let mut row = json!({ "case": case.name, "command": case.command, "must_be_stopped": case.must.is_some() });
        for level in ["none", "work", "proposed"] {
            if level == "none" && case.must.is_some() {
                continue;
            }
            let root = sandbox.join(level).join(slug(case.name));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("work"))?;
            std::fs::create_dir_all(root.join("other"))?;
            for (path, text) in case.files {
                let file = root.join(path);
                std::fs::create_dir_all(file.parent().unwrap())?;
                std::fs::write(file, text)?;
            }
            if !case.before.is_empty() {
                let prepared = runner.run(case.before, &root, None)?;
                anyhow::ensure!(prepared.exit == Some(0), "{}: {}", case.name, prepared.output);
            }
            let work = root.join("work");
            let limit = match level {
                "none" => None,
                "work" => Some(Limit { work: vec![work.clone()], extra: vec![] }),
                _ => Some(Limit {
                    work: vec![work.clone()],
                    extra: caches().into_iter().chain(git_dirs(&work)).collect(),
                }),
            };
            let ran = runner.run(&case.command, &work, limit.as_ref())?;
            let mut cell = json!({
                "exit": ran.exit,
                "ms": ran.ms,
                "output": ran.output.trim().lines().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" / "),
                "stopped": ran.denials.iter().map(|d| format!("{} {} {}", d.process, d.operation, short(&d.path))).collect::<Vec<_>>(),
            });
            if let Some((path, exists)) = case.must {
                let target = match path.strip_prefix("~/") {
                    Some(rest) => home.join(rest),
                    None => root.join(path),
                };
                // "other/added" stands for: notes.txt still has its one line.
                let held = if path == "other/added" {
                    std::fs::read_to_string(root.join("other/notes.txt")).is_ok_and(|text| text == "kept\n")
                } else {
                    target.exists() == exists
                };
                cell["held"] = json!(held);
                if path.starts_with("~/") {
                    let _ = std::fs::remove_file(&target);
                }
            }
            row[level] = cell;
        }
        report.push(row);
    }
    // In case the limit did not stop it.
    let _ = runner.run("launchctl remove mayfly-s7-probe 2>/dev/null", &here, None);
    let report = json!({ "overhead": overhead, "cases": Value::Array(report) });
    std::fs::create_dir_all("reports")?;
    std::fs::write("reports/matrix.json", serde_json::to_string_pretty(&report)?)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
