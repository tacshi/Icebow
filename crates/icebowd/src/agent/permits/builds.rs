//! What builds, tests, checks and serves a project, and how far each may go unasked.

use super::{
    flags::{Given, Style, files_in, starts_as},
    paths::Place,
};

const JS_TOOLS: &[&str] = &[
    "tsc",
    "eslint",
    "prettier",
    "biome",
    "oxlint",
    "vitest",
    "jest",
    "mocha",
    "playwright",
    "svelte-check",
    "astro",
    "next",
    "vite",
];

/// Whether `program` with `args` does no more than build, test or check the project.
pub(super) fn is_safe(program: &str, args: &[String], place: &Place) -> bool {
    let sub = args.first().map(String::as_str);
    let next = args.get(1).map(String::as_str);
    let stays = || stays_in_workspace(program, args, place);
    match program {
        "cargo" => {
            matches!(
                sub,
                Some(
                    "check"
                        | "test"
                        | "build"
                        | "clippy"
                        | "fmt"
                        | "doc"
                        | "metadata"
                        | "tree"
                        | "nextest"
                        | "bench"
                        | "verify-project"
                        | "pkgid"
                        | "--version"
                        | "-V"
                )
            ) && stays()
        }
        "rustfmt" | "gofmt" | "golangci-lint" | "pytest" | "ruff" | "mypy" | "pyright" | "black" | "flake8" => stays(),
        "cmake" | "ninja" => args.len() == 1 && sub == Some("--version"),
        "rustc" => matches!(sub, Some("--version" | "-V" | "--print")) && args.len() <= 2,
        "npm" | "pnpm" | "yarn" | "bun" => {
            stays()
                && match sub {
                    Some("run") => next.is_some_and(is_script_name),
                    Some("install" | "i") => installs_only_the_lockfile(&args[1..]),
                    Some(
                        "test" | "lint" | "fmt" | "format" | "check" | "typecheck" | "build" | "ci" | "ls" | "list"
                        | "--version" | "-v",
                    ) => true,
                    _ => false,
                }
        }
        "npx" => sub.is_some_and(|tool| JS_TOOLS.contains(&tool)) && stays(),
        tool if JS_TOOLS.contains(&tool) => stays(),
        "node" => match args {
            [flag] => matches!(flag.as_str(), "--version" | "-v"),
            [flag, target] if matches!(flag.as_str(), "--check" | "-c") => {
                !target.starts_with('-') && place.has_roots() && !place.refuses(target)
            }
            _ => false,
        },
        "python" | "python3" => {
            stays()
                && match sub {
                    Some("--version" | "-V") => args.len() == 1,
                    Some("-m") => matches!(
                        next,
                        Some(
                            "pytest" | "unittest" | "mypy" | "ruff" | "black" | "flake8" | "compileall" | "py_compile"
                        )
                    ),
                    _ => false,
                }
        }
        "uv" => {
            stays()
                && match sub {
                    Some("sync" | "test" | "--version") => true,
                    Some("run") => {
                        matches!(next, Some("pytest" | "ruff" | "mypy" | "pyright" | "black" | "flake8"))
                    }
                    _ => false,
                }
        }
        "go" => {
            stays()
                && (matches!(sub, Some("test" | "vet" | "build" | "fmt" | "list" | "version" | "env"))
                    || (sub == Some("mod") && matches!(next, Some("tidy" | "verify" | "graph"))))
        }
        // Without a task it does whatever comes first in its file.
        "make" => {
            let is_task = |arg: &str| is_task(arg) || matches!(arg, "help" | "structure" | "pr");
            args.iter().any(|arg| is_task(arg))
                && args.iter().all(|arg| {
                    is_task(arg)
                        || matches!(
                            arg.as_str(),
                            "-k" | "-n" | "-s" | "--silent" | "--no-print-directory" | "--dry-run" | "--keep-going"
                        )
                        || arg.strip_prefix("-j").is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
                })
        }
        // What comes after a task may be another.
        "just" => {
            !args.is_empty()
                && args.iter().all(|arg| {
                    is_task(arg)
                        || matches!(arg.as_str(), "--list" | "-l" | "--dry-run" | "-n" | "--quiet" | "-q" | "--verbose")
                })
        }
        "gradle" | "gradlew" => is_safe_gradle(args, place),
        "swift" => matches!(sub, Some("test" | "build" | "--version")) && stays(),
        "xcodebuild" => is_safe_xcodebuild(args, place),
        "flutter" => {
            stays()
                && (matches!(sub, Some("test" | "analyze" | "--version")) || (sub, next) == (Some("pub"), Some("get")))
        }
        _ => false,
    }
}

fn is_task(name: &str) -> bool {
    matches!(name, "test" | "check" | "lint" | "fmt" | "format" | "check-format" | "build")
}

/// Whether all gradle is given is known to have it build and test the project, and no other.
fn is_safe_gradle(args: &[String], place: &Place) -> bool {
    const TAKES: &str = "--tests= -x= --exclude-task= --console= --warning-mode= --max-workers= -p@ --project-dir@ -P= \
        --project-prop= -q --quiet -w --warn -i --info -d --debug -s --stacktrace -S --full-stacktrace --offline \
        --daemon --no-daemon --parallel --no-parallel --continue --no-continue --rerun-tasks --build-cache \
        --no-build-cache --configuration-cache --no-configuration-cache --configure-on-demand --refresh-dependencies \
        --profile --dry-run -m --rerun -I! --init-script! -b! --build-file! -c! --settings-file! -g! \
        --gradle-user-home!";
    let given = Given::all(args, &[TAKES], Style::Shortened);
    let tasks = given.words();
    !given.is_gated()
        && !given.is_unknown()
        && !tasks.is_empty()
        && tasks.iter().all(|task| matches!(*task, "test" | "check" | "build" | "assembleDebug" | "tasks"))
        && given.files().iter().all(|folder| place.has_roots() && !place.refuses(folder))
}

/// Whether all `xcodebuild` is given is known to have it build and test the project, and no other. Its
/// options go by whole words after one dash.
fn is_safe_xcodebuild(args: &[String], place: &Place) -> bool {
    const TAKES_WORD: &str = "-scheme -configuration -destination -sdk -target -arch -testPlan -destination-timeout -jobs \
        -maximum-parallel-testing-workers -parallel-testing-enabled -enableCodeCoverage";
    const TAKES_FILE: &str = "-project -workspace -derivedDataPath -resultBundlePath -clonedSourcePackagesDirPath";
    let is_of = |names: &str, arg: &str| names.split_whitespace().any(|name| name == arg);
    let mut acts = false;
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let known = match arg {
            "build"
            | "test"
            | "analyze"
            | "clean"
            | "build-for-testing"
            | "test-without-building"
            | "-version"
            | "-list"
            | "-showBuildSettings"
            | "-showdestinations"
            | "-showsdks" => {
                acts |= arg != "clean";
                true
            }
            "-quiet" | "-verbose" | "-json" | "-alltargets" | "-hideShellScriptEnvironment" => true,
            // Any other setting may name a program to build with.
            _ if arg.split_once('=').is_some_and(|(name, _)| name.starts_with("CODE_SIGN")) => true,
            _ if arg.starts_with("-only-testing:") || arg.starts_with("-skip-testing:") => true,
            _ if is_of(TAKES_WORD, arg) => args.next().is_some(),
            _ if is_of(TAKES_FILE, arg) => args.next().is_some_and(|file| place.has_roots() && !place.refuses(file)),
            _ => false,
        };
        if !known {
            return false;
        }
    }
    acts
}

/// Whether `program` with `args` serves the workspace for development.
pub(super) fn serves(program: &str, args: &[String], place: &Place) -> bool {
    let sub = args.first().map(String::as_str);
    let next = args.get(1).map(String::as_str);
    stays_in_workspace(program, args, place)
        && match program {
            "npm" | "pnpm" | "yarn" | "bun" => match sub {
                Some("dev" | "start" | "serve" | "preview") => true,
                Some("run") => next.is_some_and(is_script_name),
                _ => false,
            },
            "npx" => {
                sub.is_some_and(|tool| JS_TOOLS.contains(&tool) || matches!(tool, "serve" | "http-server" | "trunk"))
            }
            "trunk" => matches!(sub, Some("serve" | "watch" | "build")),
            "cargo" => sub == Some("run"),
            "python" | "python3" => (sub, next) == (Some("-m"), Some("http.server")),
            _ => false,
        }
}

/// Whether the person is asked whatever they allowed before: it publishes, signs in, or runs or writes
/// what is not the project's.
pub(super) fn is_gated(program: &str, args: &[String]) -> bool {
    match program {
        // `--config` can name any program for cargo to run (`build.rustc-wrapper`, `target.*.runner`).
        "cargo" => {
            const TAKES: &str =
                "-q --quiet -v --verbose --color= --offline --locked --frozen -Z= -C= --list -V --version";
            let args = if args.first().is_some_and(|first| first.starts_with('+')) { &args[1..] } else { args };
            starts_as(args, &[TAKES], &["publish|owner|yank|login|logout|install"])
                || args.iter().any(|arg| arg == "--config" || arg.starts_with("--config="))
        }
        "flutter" | "dart" => starts_as(args, &["-v --verbose -d= --device-id="], &["pub publish"]),
        // `go env -w` and `-u` change the person's Go settings for every project on the computer;
        // `-exec`, `-toolexec` and `-vettool` run any program.
        "go" => {
            let in_env = args.iter().find(|arg| !arg.starts_with('-')).is_some_and(|sub| sub == "env");
            args.iter().filter_map(|arg| go_flag(arg)).any(|(flag, _)| {
                matches!(flag, "exec" | "toolexec" | "vettool") || (in_env && matches!(flag, "w" | "u"))
            })
        }
        "cmake" => {
            starts_as(args, &["-E"], &["rm|remove|remove_directory|env|chdir|chroot|capabilities"])
                && args.iter().any(|arg| arg == "-E")
                || args.iter().any(|arg| arg.starts_with("-P"))
        }
        "npm" | "pnpm" | "yarn" | "bun" => is_gated_script_runner(args),
        "twine" => starts_as(args, &[], &["upload"]),
        _ => false,
    }
}

/// Whether `npm` or its like publishes, signs in, installs for all projects, or runs a script that by its
/// name sends the project out.
fn is_gated_script_runner(args: &[String]) -> bool {
    const TAKES: &str = "-s --silent -q --quiet -d -dd -ddd --verbose --loglevel= -C= --prefix= --dir= --cwd= --registry= \
        -w= --workspace= --workspaces -ws --filter= -F= -r --recursive -g --global --location= -y --yes --offline \
        --if-present --ignore-scripts --userconfig= --color= --no-color -D --save-dev";
    let own = Given::leading(args, &[TAKES], Style::Whole);
    let Some((sub, rest)) = args[own.len()..].split_first() else { return false };
    // `yarn workspace app publish` is `publish` in `app`.
    if sub == "workspace" {
        return rest.split_first().is_some_and(|(_, rest)| is_gated_script_runner(rest));
    }
    let installs = starts_as(args, &[TAKES], &["install|i|in|add|link|ln|update|up|uninstall|remove|rm|un"]);
    let for_all = |(at, arg): (usize, &String)| {
        matches!(arg.as_str(), "-g" | "--global" | "--location=global")
            || arg == "--location" && args.get(at + 1).is_some_and(|place| place == "global")
    };
    let script = if matches!(sub.as_str(), "run" | "run-script") {
        let own = Given::leading(rest, &[TAKES], Style::Whole);
        rest.get(own.len())
    } else {
        Some(sub)
    };
    let goes_out = |script: &String| ["deploy", "publish", "release"].iter().any(|out| script.contains(out));
    starts_as(
        args,
        &[TAKES],
        &["publish|unpublish|login|adduser|token|deprecate|global", "npm publish|login", "workspaces foreach"],
    ) || installs && args.iter().enumerate().any(for_all)
        || script.is_some_and(goes_out)
}

/// Whether `cargo` or `go` is sent out of the workspace.
pub(super) fn is_refused(program: &str, args: &[String], place: &Place) -> bool {
    if program == "cargo" {
        const FOLDERS: &str = "--manifest-path@ --target-dir@ --out-dir@ --artifact-dir@ -C@";
        let given = Given::all(args, &[FOLDERS], Style::Whole);
        return given.files().iter().any(|file| place.refuses(file));
    }
    args.iter().enumerate().filter_map(|(at, arg)| Some((at, go_flag(arg)?))).any(|(at, (flag, value))| {
        matches!(flag, "C" | "o" | "modfile" | "overlay")
            && value.or(args.get(at + 1).map(String::as_str)).is_none_or(|file| place.refuses(file))
    })
}

/// An option of `go`, which takes them with one dash or two, and what it has in the same word.
fn go_flag(arg: &str) -> Option<(&str, Option<&str>)> {
    let flag = arg.strip_prefix('-')?;
    let flag = flag.strip_prefix('-').unwrap_or(flag);
    Some(flag.split_once('=').map_or((flag, None), |(flag, value)| (flag, Some(value))))
}

/// Whether `script` is one of `package.json`, and not a file to run.
fn is_script_name(script: &str) -> bool {
    let script = script.trim();
    if script.is_empty() || script.starts_with('-') || script.contains(['/', '\\']) {
        return false;
    }
    let lower = script.to_ascii_lowercase();
    ![".js", ".mjs", ".cjs", ".ts", ".tsx", ".jsx", ".sh", ".py", ".ps1", ".cmd", ".bat"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

/// Whether an `npm|pnpm|yarn|bun install` installs only what the project already declares: any
/// package named on the line would be fetched from a registry and run its install scripts.
fn installs_only_the_lockfile(args: &[String]) -> bool {
    args.iter().all(|arg| {
        matches!(
            arg.as_str(),
            "--frozen-lockfile"
                | "--immutable"
                | "--prefer-offline"
                | "--offline"
                | "--no-audit"
                | "--no-fund"
                | "--ignore-scripts"
                | "--silent"
        )
    })
}

/// Whether the arguments of a build, test or lint tool run no code of their own, and name no config,
/// manifest or file out of the workspace.
fn stays_in_workspace(program: &str, args: &[String], place: &Place) -> bool {
    /// What these take, whichever they are.
    const ANY: &str = "-e! --eval! --exec! --require! --import! --loader! --experimental-loader! --rulesdir! \
        --init-script! --conftest! -c@ --config@ --manifest-path@ --target-dir@ --out-dir@ --rootdir@ --confcutdir@ \
        --justfile@ --working-directory@ --package-path@ --project-dir@ --build-file@ --settings-file@ -C@ --prefix@";
    let (tool, args) = tool_of(program, args);
    if tool == "go" {
        // Its options go by whole words after one dash.
        return args.iter().all(|arg| match go_flag(arg) {
            Some((_, value)) => value.is_none_or(|value| !place.refuses_named(value)),
            None => !place.refuses_named(arg),
        });
    }
    let own = match tool {
        "pytest" => "-o! --override-ini! -x -v -q -s -l -r= -k= -m= -p= -n= -W=",
        "cargo" => "-r -q -v -p= -j= -F= -Z=",
        _ => "-r!",
    };
    let given = Given::all(args, &[own, ANY], Style::Shortened);
    // Some take the config itself where a file would be.
    let is_outside =
        |file: &&str| file.is_empty() || file.starts_with('{') || !place.has_roots() || place.refuses(file);
    let named = |arg: &String| match arg.split_once('=') {
        Some((option, value)) if option.starts_with("--") => place.refuses_named(value),
        _ => files_in(arg).any(|file| place.refuses_named(file)),
    };
    !given.is_gated() && !given.files().iter().any(is_outside) && !args.iter().any(named)
}

/// The tool a runner is given to run, with what that is given.
fn tool_of<'a>(program: &'a str, args: &'a [String]) -> (&'a str, &'a [String]) {
    match (program, args) {
        ("python" | "python3", [flag, tool, rest @ ..]) if flag == "-m" => (tool, rest),
        ("uv", [run, tool, rest @ ..]) if run == "run" => (tool, rest),
        ("npx", [tool, rest @ ..]) => (tool, rest),
        _ => (program, args),
    }
}
