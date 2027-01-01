//! What each program does with what it is given: whether it only reads, may go by unasked, or has the
//! person asked whatever they allowed before.

use super::{
    builds,
    flags::{Given, Style, files_in, starts_as},
    forges, git,
    line::{ParsedCommand, base_program_lower, cd_to},
    paths::Place,
    walk::{self, Step},
};

const READ_ONLY: &[&str] = &[
    "ls", "ll", "pwd", "cat", "head", "tail", "wc", "file", "stat", "which", "where", "type", "rg", "grep", "egrep",
    "fgrep", "ag", "fd", "tree", "jq", "diff", "cmp", "sort", "uniq", "cut", "tr", "echo", "printf", "date", "uname",
    "whoami", "du", "df", "ps", "lsof", "basename", "dirname", "realpath", "readlink", "true", "false", "find",
];

/// Programs that destroy, reach out, or run what they are given, in a POSIX shell and in PowerShell.
const GATED: &str = "rm rmdir chmod chown chgrp kill pkill killall dd mkfs diskutil launchctl systemctl shutdown \
    reboot halt ssh scp sftp rsync nc ncat netcat telnet ftp crontab passwd visudo useradd userdel usermod sudo doas \
    su sh bash zsh fish dash ksh csh tcsh env xargs eval exec osascript pwsh powershell cmd \
    remove-item ri rd del erase clear-content clc clear-item remove-itemproperty stop-process spps stop-service \
    invoke-expression iex invoke-command icm start-process saps set-acl set-executionpolicy restart-computer \
    stop-computer format-volume";

/// What of their words these programs open, write to, or hand on.
const OPENS: &str = "cat type more less nl get-content gc select-string sls head tail wc file stat rg grep egrep fgrep \
    ag fd find ls ll tree jq yq diff cmp sort uniq cut du realpath readlink sed cp copy copy-item cpi mv move \
    move-item mi ln install tee tar zip unzip gzip base64 xxd od hexdump strings";

/// Those that say their words, and look at none.
const SAYS: &str = "echo printf write-output write-host";

/// What goes to another folder than `cd` does, or in another way.
const MOVES: &str = "cd chdir pushd popd set-location sl push-location pop-location";

/// The options that have a program which otherwise reads write a file or run another program, among
/// those whose letters may come before theirs in one word.
fn acting(program: &str) -> &'static [&'static str] {
    match program {
        "sort" => &["-b -d -f -g -h -i -M -n -r -R -V -c -C -m -s -u -z -k= --key= -t= --field-separator= -S= -T= \
                     -o! --output! --compress-program!"],
        "tree" => &["-H= -T= -L= -P= -I= -R! -o!"],
        "file" => &["-F= -m= -f= -e= -P= -C! --compile!"],
        "rg" => &["--pre! --hostname-bin!"],
        "ag" => &["--pager!"],
        "fd" => &["-e= -t= -d= -E= -S= -j= -c= -o= -x! --exec! -X! --exec-batch!"],
        "uniq" => &["-f= -s= -w= --skip-fields= --skip-chars= --check-chars="],
        "date" => &["-d= --date= -r= --reference= -v= -f= -j -u -R -s! --set! --file!"],
        "curl" => &["-s -S -L -f -k -i -I -v -g -G -J -N -q -R -Z -a -j -l -p -B -M -# -o= --output= -H= --header= \
                     --proxy-header= -A= --user-agent= -e= --referer= -u= --user= -b= --cookie= -c= --cookie-jar= \
                     -D= --dump-header= -m= --max-time= --connect-timeout= -w= --write-out= -x= --proxy= -r= --range= \
                     -C= --continue-at= -E= --cert= --cacert= --capath= --key= -P= -t= -U= --proxy-user= -Y= -y= -z= \
                     --url= --retry= --retry-delay= --retry-max-time= --max-redirs= --resolve= --limit-rate= \
                     --interface= --remote-time -X! --request! -d! --data! --data-raw! --data-binary! \
                     --data-urlencode! --data-ascii! --url-query! --variable! --json! -F! --form! --form-string! -T! \
                     --upload-file! -K! --config! -O! --remote-name! --remote-name-all! --output-dir! -n! --netrc! \
                     --netrc-file! --netrc-optional! -Q! --quote! --trace! --trace-ascii! --stderr! --libcurl! \
                     --etag-save! --hsts! --alt-svc! --unix-socket! --abstract-unix-socket!"],
        "wget" => &["-q -S -c -N -O= --output-document= -X! --method! -d! --body-data! --body-file! --post-data! \
                     --post-file! -e! --execute! -i! --input-file! --use-askpass!"],
        "sed" => &["-e= -f= -l= -n -E -r -s -u -z -i! --in-place!"],
        _ => &[],
    }
}

fn given<'a>(program: &str, args: &'a [String]) -> Given<'a> {
    Given::all(args, acting(program), Style::Shortened)
}

/// Whether `args` have a program that otherwise only reads write a file or run another program.
fn writes_or_runs(program: &str, args: &[String]) -> bool {
    let given = given(program, args);
    given.is_gated()
        || match program {
            "find" => args.iter().any(|arg| {
                matches!(
                    arg.as_str(),
                    "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir" | "-fprint" | "-fprintf" | "-fprint0" | "-fls"
                )
            }),
            // The second file is written to.
            "uniq" => given.words().len() > 1,
            // Sets the clock, unless told not to; and shows the lines of a file it takes for dates.
            "date" => {
                !given.has(&["-j"]) && (given.has(&["-f"]) || given.words().iter().any(|word| !word.starts_with('+')))
            }
            // Sets a variable, by a name the shell may have to work out.
            "printf" => args.first().is_some_and(|first| first.starts_with('-') && first != "--"),
            "curl" => {
                let writes = given.values(&["-o", "--output", "-D", "--dump-header", "-c", "--cookie-jar"]);
                let words = given.values(&["-H", "--header", "--proxy-header", "-w", "--write-out"]);
                let addresses = given.words().iter().copied().chain(given.values(&["--url"]));
                writes.into_iter().any(is_a_file)
                    || words.into_iter().any(|word| word.starts_with('@'))
                    || given.values(&["-b", "--cookie"]).any(|cookie| !cookie.contains('='))
                    || addresses.into_iter().any(|address| address.to_ascii_lowercase().starts_with("file:"))
            }
            "wget" => given.values(&["-O", "--output-document"]).any(is_a_file),
            "jq" => !jq_keeps_to_its_input(args),
            _ => false,
        }
}

/// Whether what is written to `target` is kept.
fn is_a_file(target: &str) -> bool {
    !matches!(target, "-" | "/dev/null")
}

/// Whether a `jq` given `args` looks at no more than the files among them: not at what it was started
/// with, as a token may be, nor at a program or a module in another file.
fn jq_keeps_to_its_input(args: &[String]) -> bool {
    const TAKES: &str = "-r --raw-output -j --join-output -a --ascii-output -s --slurp -n --null-input -c \
        --compact-output -C --color-output -M --monochrome-output -S --sort-keys -e --exit-status -R --raw-input --tab \
        --indent= --stream --seq --unbuffered --arg= --argjson= --slurpfile= --rawfile= --args --jsonargs";
    let given = Given::all(args, &[TAKES], Style::Whole);
    // `--arg name value` takes two words, of which this reads one: then any word may be the program.
    let reaches_out = |word: &&str| {
        word.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '$')).any(|name| {
            matches!(name, "env" | "$ENV" | "import" | "include" | "input_filename" | "get_search_list")
                || name.starts_with("load")
        })
    };
    let named = given.has(&["--arg", "--argjson", "--slurpfile", "--rawfile"]);
    let programs = if named { given.words().len() } else { 1 };
    !given.is_unknown() && !given.words().iter().take(programs).any(reaches_out)
}

/// Whether `raw` names a program of the system, and not one of the workspace; `./gradlew` is let by
/// where the workspace's own build may run.
fn is_trusted(raw: &str, place: &Place, builds: bool) -> bool {
    if !raw.contains(['/', '\\']) {
        return true;
    }
    if builds && matches!(raw, "./gradlew" | ".\\gradlew" | "./gradlew.bat" | ".\\gradlew.bat") {
        return place.has_roots() && !place.refuses(raw);
    }
    let folder = raw.rsplit_once('/').map(|(folder, _)| folder);
    matches!(folder, Some("/bin" | "/usr/bin" | "/usr/local/bin" | "/opt/homebrew/bin"))
}

/// Whether `command` reads, and does nothing else.
pub(super) fn only_reads(command: &[String], place: &Place) -> bool {
    let Some((raw, args)) = command.split_first() else { return false };
    if !is_trusted(raw, place, false) {
        return false;
    }
    let program = base_program_lower(raw);
    match program.as_str() {
        "git" => git::told(command).only_reads(),
        "gh" => forges::gh(command).only_reads(),
        "glab" | "tea" | "az" => forges::only_reads(&program, command),
        _ => READ_ONLY.contains(&program.as_str()) && !writes_or_runs(&program, args),
    }
}

/// Whether `command` is everyday work with git or a pull request, which loses nothing: staging,
/// committing, pushing, merging, and opening or looking at a pull request.
pub(super) fn is_routine(command: &[String], place: &Place) -> bool {
    let Some(raw) = command.first().filter(|raw| !raw.contains(['/', '\\'])) else { return false };
    match base_program_lower(raw).as_str() {
        "git" => git::told(command).is_routine(place),
        "gh" => forges::gh(command).is_routine(place),
        _ => false,
    }
}

/// Whether `command` reads, works on the repository, or builds and tests the project, and no more.
pub(super) fn is_safe(command: &[String], place: &Place) -> bool {
    let Some((raw, args)) = command.split_first() else { return false };
    if !is_trusted(raw, place, true) {
        return false;
    }
    let program = base_program_lower(raw);
    is_routine(command, place)
        || (READ_ONLY.contains(&program.as_str()) && !writes_or_runs(&program, args))
        || builds::is_safe(&program, args, place)
}

/// Whether `command` starts a dev server of the workspace, or is safe anyway.
pub(super) fn serves_safely(command: &[String], place: &Place) -> bool {
    let Some((raw, args)) = command.split_first() else { return false };
    is_safe(command, place) || (is_trusted(raw, place, true) && builds::serves(&base_program_lower(raw), args, place))
}

/// Whether every command of a line, run from `place` on, does as `does` says wherever it may run, and there
/// is one besides `cd`.
pub(super) fn each_does(line: &[ParsedCommand], place: &Place, does: impl Fn(&[String], &Place) -> bool) -> bool {
    let Some(steps) = walk::steps(line, place) else { return false };
    let mut others = steps.iter().filter(|step| cd_to(&step.command.words).is_none()).peekable();
    others.peek().is_some()
        && others.all(|Step { command, places }| places.iter().all(|place| does(&command.words, place)))
}

/// Whether the person is asked about a line run from `place` on, whatever they allowed before: by what
/// one of its commands does, or by what it reaches for from where it may run.
pub(super) fn is_line_hard_gated(line: &[ParsedCommand], place: &Place) -> bool {
    walk::steps(line, place).is_none_or(|steps| {
        steps.iter().any(|Step { command, places }| places.iter().any(|place| is_hard_gated(command, place)))
    })
}

fn is_hard_gated(command: &ParsedCommand, place: &Place) -> bool {
    let reaches_out = command.fills.iter().any(|word| place.refuses_filled(word, command.fits_dots))
        || command.reads.iter().any(|read| place.refuses(read));
    reaches_out
        || match cd_to(&command.words) {
            // Which of the folders that fit it goes to is the shell's to say.
            Some(folder) => !command.fills.is_empty() || place.refuses(folder),
            None => is_gated(&command.words) || is_refused(&command.words, place),
        }
}

fn is_one_of(program: &str, names: &str) -> bool {
    names.split_whitespace().any(|name| name == program)
}

fn is_gated(command: &[String]) -> bool {
    let Some((raw, args)) = command.split_first() else { return true };
    let program = base_program_lower(raw);
    if is_one_of(&program, GATED) || is_one_of(&program, MOVES) {
        return true;
    }
    match program.as_str() {
        "git" => git::told(command).is_gated(),
        "gh" => forges::gh(command).is_gated(),
        "glab" | "tea" | "az" => forges::is_gated(&program, args),
        "find" | "curl" | "wget" | "sed" => writes_or_runs(&program, args),
        "docker" | "podman" => is_gated_docker(args),
        "docker-compose" => is_gated_compose(args),
        "kubectl" => {
            const TAKES: &str = "-n= --namespace= --context= --cluster= --user= --kubeconfig= -s= --server= -v=";
            starts_as(args, &[TAKES], &["apply|delete|patch|replace|exec|scale|rollout"])
        }
        "terraform" | "tofu" => starts_as(args, &[], &["apply|destroy|import|taint"]),
        "cf" | "cloudflare" => is_gated_cf(args),
        "wrangler" => {
            const TAKES: &str = "-c= --config= --cwd= -e= --env= --env-file=";
            starts_as(args, &[TAKES], &["deploy|publish|secret|delete|d1|kv|r2"])
        }
        _ => builds::is_gated(&program, args),
    }
}

fn is_gated_docker(args: &[String]) -> bool {
    const TAKES: &str = "--config= -c= --context= -D --debug -H= --host= -l= --log-level= --tls --tlsverify";
    let compose = Given::leading(args, &[TAKES], Style::Whole).len();
    starts_as(
        args,
        &[TAKES],
        &["push|login|rm|rmi|system|volume", "container|image|network|builder|buildx rm|prune|push"],
    ) || args[compose..].split_first().is_some_and(|(sub, rest)| sub == "compose" && is_gated_compose(rest))
}

/// Whether `docker compose` takes away what its containers keep, or sends an image out.
fn is_gated_compose(args: &[String]) -> bool {
    const TAKES: &str = "-f= --file= -p= --project-name= --profile= --env-file= --project-directory= --ansi= --progress= \
        --parallel= --all-resources --compatibility --dry-run";
    let drops = |arg: &String| {
        let short = arg.strip_prefix('-').is_some_and(|letters| !letters.starts_with('-') && letters.contains('v'));
        short || arg.starts_with("--volumes") || arg.starts_with("--rmi")
    };
    starts_as(args, &[TAKES], &["push|rm"]) || starts_as(args, &[TAKES], &["down"]) && args.iter().any(drops)
}

/// Whether a file `command` opens is out of the workspace, or a secret.
fn is_refused(command: &[String], place: &Place) -> bool {
    let Some((raw, args)) = command.split_first() else { return false };
    let program = base_program_lower(raw);
    let mut files = args.iter().flat_map(|arg| files_in(arg));
    match program.as_str() {
        "git" => git::told(command).is_refused(place),
        "gh" => forges::gh(command).is_refused(place),
        says if is_one_of(says, SAYS) => false,
        opens if is_one_of(opens, OPENS) => files.any(|file| place.refuses(file)),
        _ => {
            files.any(|file| place.names_secret(file))
                || match program.as_str() {
                    "glab" | "tea" | "az" => forges::is_refused(command, place),
                    "cargo" | "go" => builds::is_refused(&program, args, place),
                    _ => false,
                }
        }
    }
}

const CF_CHANGES: &str = "deploy publish create delete remove update edit patch put set add \
    bulk-edit bulk-delete bulk-write bulk purge revoke reset rollback apply execute raw query upload import \
    enable disable cancel stop restart rotate transfer rename clear flush prune terminate";

/// What `cf` takes before its subcommand, and after.
const CF: &str = "-z= --zone= --profile= -m= --mode= --persist-to= --event-code=";
const CF_TAKES: &str = "--worker= --script-name= --worker-id= --account-id= --database-id= --namespace-id= \
    --bucket-name= --store-id= --body= --text= --tag= --message= --secrets-file= --command=";

fn is_gated_cf(args: &[String]) -> bool {
    let own = Given::leading(args, &[CF], Style::Whole);
    let Some((sub, rest)) = args[own.len()..].split_first() else { return false };
    if own.is_unknown() && rest.iter().any(|word| is_one_of(word, CF_CHANGES)) {
        return true;
    }
    let given = Given::all(rest, &[CF, CF_TAKES], Style::Whole);
    let words = given.words();
    match sub.as_str() {
        "deploy" | "previews" | "self-update" => true,
        "cli" | "docs" | "schema" | "complete" | "build" | "dev" | "init" | "migrate" => false,
        "auth" => words.first().is_some_and(|action| {
            matches!(*action, "login" | "logout" | "create" | "delete" | "activate" | "deactivate")
        }),
        _ => words.iter().any(|word| is_one_of(word, CF_CHANGES)),
    }
}
