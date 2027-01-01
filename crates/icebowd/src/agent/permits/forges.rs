//! What a command of a forge's own program does: `gh`, `glab`, `tea` and `az`.

use super::{
    flags::{Given, Style, starts_as},
    paths::Place,
    told::{Effect, Told},
};

/// What `gh` takes anywhere: another repository than the folder's, and another GitHub.
const GH: &str = "-R= --repo= --hostname= --help --version";

/// How what `gh` reads is written out.
const SHOWN: &str = "-q= --jq= --json= -t= --template= -w --web -c --comments";

const PR_CREATE: &str = "-a= --assignee= --attach@ -B= --base= -b= --body= -F@ --body-file@ -d --draft --dry-run -e \
    --editor -f --fill --fill-first --fill-verbose -H= --head= -l= --label= -m= --milestone= --no-maintainer-edit -p= \
    --project= --recover@ -r= --reviewer= -T@ --template@ -t= --title= -w --web";
const PR_EDIT: &str = "--add-assignee= --add-label= --add-project= --add-reviewer= --attach@ -B= --base= -b= --body= -F@ \
    --body-file@ -m= --milestone= --remove-assignee= --remove-label= --remove-milestone --remove-project= \
    --remove-reviewer= -t= --title=";
const LIST: &str = "--app= -a= --assignee= -A= --author= -B= --base= -d --draft -H= --head= -l= --label= -L= --limit= \
    --mention= -m= --milestone= -S= --search= -s= --state= --type=";
const PR_CHECKS: &str = "--fail-fast -i= --interval= --required --watch";
const PR_DIFF: &str = "--allow-escape-sequences --color= -e= --exclude= --name-only --patch -w --web";
const PR_STATUS: &str = "-c --conflict-status";
const RUN_VIEW: &str = "-a= --attempt= --exit-status -j= --job= --log --log-failed -v --verbose";
const RUN_LIST: &str = "-a --all -b= --branch= -c= --commit= --created= -e= --event= -L= --limit= -s= --status= -u= \
    --user= -w= --workflow=";
const RUN_WATCH: &str = "--compact --exit-status -i= --interval=";
const REPO_VIEW: &str = "-b= --branch=";
/// `-t` writes the person's token out.
const AUTH_STATUS: &str = "-a --active -h= --hostname= --jq= --json= --no-refresh -t! --show-token! --template=";
const STATUS: &str = "-e= --exclude= -o= --org=";

/// A request to the forge's API, in `gh` and `glab`.
const API: &str = "-X= --method= -f= --raw-field= -F= --field= --input@ -H= --header= -i --include -q= --jq= -t= \
    --template= --paginate --slurp --silent --verbose --cache= -p= --preview= --allow-escape-sequences --output=";
/// What makes one change something, whatever its method.
const API_SENDS: &[&str] = &["-f", "--raw-field", "-F", "--field", "--input"];
const API_METHOD: &[&str] = &["-X", "--method"];

/// The files any of their commands may take the words from.
const FILES: &str = "-F@ --body-file@ --description-file@ --input@ --file@ --output@";

/// What the person is always asked about, as `gh pr merge` is.
const GATED_GH: &[&str] = &[
    "pr merge|review|close|comment",
    "release create|delete|edit|upload",
    "repo create|delete|archive|edit|rename|deploy-key",
    "secret|variable set|delete|remove",
    "auth login|logout|token|refresh|switch|git-credential|setup-git",
    "issue close|delete",
    "gist create|edit|delete",
    "extension|ext|extensions install|upgrade|exec",
    "alias set|import",
    "ssh-key|gpg-key add|delete",
];
const GATED_GLAB: &[&str] = &[
    "mr merge|approve|revoke|close|reopen|note|delete",
    "release create|delete|upload",
    "repo delete|archive",
    "variable set|delete|update",
    "auth login|logout|status",
    "issue close|delete|note",
    "snippet create",
    "ssh-key add|delete",
    "alias set",
];
const GATED_TEA: &[&str] = &[
    "pr|pulls merge|close|reopen|review|approve|reject",
    "issues|issue|i close|reopen",
    "releases|release|r create|delete|edit",
    "login|logins add|delete|default",
    "repos|repo delete",
];
const GATED_AZ: &[&str] = &[
    "repos pr update|complete|abandon|set-vote|checkout",
    "repos pr reviewer|work-item add|remove",
    "repos pr policy queue",
    "repos delete|create|update",
    "repos ref delete|create|lock|unlock",
    "devops login|logout|invoke",
    "login|logout",
    "account get-access-token",
];

/// What `glab`, `tea` and `az` take anywhere.
const GLAB: &str = "-R= --repo= --hostname= -g= --group= -h --help -v --version";
const TEA: &str = "-l= --login= -r= --repo= -R= --remote= -o= --output= --debug --vvv";
const AZ: &str = "-o= --output= --query= --subscription= --org= --organization= -p= --project= -r= --repository= --id= \
    --status= --source-branch= --target-branch= --debug --verbose --only-show-errors -h --help";

/// What the `gh` command does, whose first word is the program.
pub(super) fn gh(command: &[String]) -> Told<'_> {
    let own = Given::leading(&command[1..], &[GH], Style::Whole);
    let Some((group, args)) = command[1 + own.len()..].split_first() else {
        return Told::of(Effect::Untold, &own);
    };
    let does = match group.as_str() {
        "api" => Told::of_files(if changes_by_api(args) { Effect::Gated } else { Effect::Untold }, &files(args)),
        "status" => Told::of(Effect::Reads, &Given::all(args, &[STATUS], Style::Whole)),
        group => gh_in(group, args),
    };
    // One that may have taken the next word leaves open which command this is.
    let unclear = if own.is_unknown() { Effect::Gated } else { Effect::Reads };
    does.after(&own).elsewhere(is_elsewhere(&own)).at_least(unclear)
}

fn is_elsewhere(given: &Given) -> bool {
    given.has(&["-R", "--repo", "--hostname", "-h"])
}

/// A command of a `group`, as `create` of `pr`.
fn gh_in<'a>(group: &str, args: &'a [String]) -> Told<'a> {
    let before = Given::leading(args, &[GH], Style::Whole);
    let gated = starts_as(&[&[group.to_owned()], args].concat(), &[GH], GATED_GH) || tells_a_token(group, args);
    let Some((action, args)) = args[before.len()..].split_first() else {
        return Told::of(Effect::Untold, &before);
    };
    let known: Option<(Effect, &[&'static str])> = match (group, action.as_str()) {
        ("pr", "create") => Some((Effect::Changes, &[PR_CREATE])),
        ("pr", "edit") => Some((Effect::Changes, &[PR_EDIT])),
        ("pr", "ready") => Some((Effect::Changes, &["--undo"])),
        ("pr" | "issue", "view") => Some((Effect::Reads, &[SHOWN])),
        ("pr" | "issue", "list") => Some((Effect::Reads, &[LIST, SHOWN])),
        ("pr", "checks") => Some((Effect::Reads, &[PR_CHECKS, SHOWN])),
        ("pr", "diff") => Some((Effect::Reads, &[PR_DIFF])),
        ("pr", "status") => Some((Effect::Reads, &[PR_STATUS, SHOWN])),
        ("issue", "status") => Some((Effect::Reads, &[SHOWN])),
        ("run", "view") => Some((Effect::Reads, &[RUN_VIEW, SHOWN])),
        ("run", "list") => Some((Effect::Reads, &[RUN_LIST, SHOWN])),
        ("run", "watch") => Some((Effect::Reads, &[RUN_WATCH])),
        ("repo", "view") => Some((Effect::Reads, &[REPO_VIEW, SHOWN])),
        ("auth", "status") => Some((Effect::Reads, &[AUTH_STATUS])),
        _ => None,
    };
    let Some((effect, tables)) = known.filter(|_| !gated) else {
        let effect = if gated { Effect::Gated } else { Effect::Untold };
        return Told::of_files(effect, &files(args)).after(&before);
    };
    let given = Given::all(args, &[tables, &[GH]].concat(), Style::Whole);
    // A pull request by its address may be of any repository.
    let by_address = effect == Effect::Changes && given.words().iter().any(|word| word.contains("://"));
    Told::of(effect, &given).after(&before).elsewhere(is_elsewhere(&before) || is_elsewhere(&given) || by_address)
}

/// Whether `config` of a forge's program is asked for a token it keeps.
fn tells_a_token(group: &str, args: &[String]) -> bool {
    group == "config" && args.iter().any(|arg| arg == "get") && args.iter().any(|arg| arg.contains("token"))
}

/// Whether a request to the API does more than read: it sends something, goes by another method than
/// those that read, or has an option that may do either.
fn changes_by_api(args: &[String]) -> bool {
    let given = Given::all(args, &[API, GH], Style::Whole);
    let reads = |method: &str| method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD");
    given.is_unknown() || given.has(API_SENDS) || !given.values(API_METHOD).all(reads)
}

fn files(args: &[String]) -> Given<'_> {
    Given::all(args, &[FILES], Style::Whole)
}

/// Whether a command of `glab`, `tea` or `az` only reads.
pub(super) fn only_reads(program: &str, command: &[String]) -> bool {
    let sub = command.get(1).map(String::as_str);
    let action = command.get(2).map(String::as_str);
    match program {
        "glab" => matches!(
            (sub, action),
            (Some("mr"), Some("view" | "diff" | "list" | "ls" | "status"))
                | (Some("issue"), Some("view" | "list" | "ls"))
                | (Some("ci"), Some("view" | "status" | "list" | "get" | "trace"))
                | (Some("repo"), Some("view"))
        ),
        "tea" => matches!(
            (sub, action),
            (Some("pr" | "pulls"), Some("list" | "ls" | "detail"))
                | (Some("issues" | "issue" | "i"), Some("list" | "ls"))
                | (Some("repos" | "repo"), Some("list" | "ls"))
        ),
        "az" => matches!(
            az_positionals(command).as_slice(),
            ["repos", "pr", "list" | "show"]
                | ["repos", "list" | "show"]
                | ["repos", "ref", "list"]
                | ["repos", "pr", "reviewer" | "policy" | "work-item", "list"]
        ),
        _ => false,
    }
}

/// Whether the person is asked about `glab`, `tea` or `az` given `args`, whatever they allowed before.
pub(super) fn is_gated(program: &str, args: &[String]) -> bool {
    match program {
        "glab" => {
            let own = Given::leading(args, &[GLAB], Style::Whole);
            starts_as(args, &[GLAB], GATED_GLAB)
                || args[own.len()..]
                    .split_first()
                    .is_some_and(|(sub, rest)| sub == "api" && changes_by_api(rest) || tells_a_token(sub, rest))
        }
        "tea" => starts_as(args, &[TEA], GATED_TEA),
        "az" => starts_as(args, &[AZ], GATED_AZ),
        _ => false,
    }
}

/// Whether one of them takes its words from a file it may not have.
pub(super) fn is_refused(command: &[String], place: &Place) -> bool {
    Told::of_files(Effect::Untold, &files(&command[1..])).is_refused(place)
}

fn az_positionals(command: &[String]) -> Vec<&str> {
    Given::all(&command[1..], &[AZ], Style::Whole).words().to_vec()
}
