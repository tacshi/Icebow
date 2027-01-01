//! What a `git` command does. Each subcommand lists the options Icebow knows to be safe with it, and
//! those that destroy or run something; with any other, the person is asked.

use super::{
    flags::{Given, Style},
    told::{Effect, Told},
};

/// Git's own options, before the subcommand.
const OWN: &str = "-C= --git-dir@ --work-tree@ --namespace= --super-prefix= -p --paginate -P --no-pager \
    --no-optional-locks --literal-pathspecs --no-replace-objects -c! --config-env! --exec-path!";

const STATUS: &str = "-v --verbose -s --short -b --branch --[no-]show-stash --[no-]ahead-behind --porcelain? --long -z \
    --null -u? --untracked-files? --ignored? --ignore-submodules? --[no-]column? --[no-]renames -M? --find-renames?";

const DIFF: &str = "--cached --staged --merge-base --no-index -p -u --patch -s --no-patch -U? --unified? \
    --[no-]function-context -W --raw --patch-with-raw --patch-with-stat --numstat --shortstat -X? --dirstat? \
    --cumulative --dirstat-by-file? --check --summary --name-only --name-status --stat? --stat-width= \
    --stat-name-width= --stat-graph-width= --stat-count= --[no-]compact-summary --binary --[no-]full-index \
    --[no-]color? --ws-error-highlight= --[no-]abbrev? --src-prefix= --dst-prefix= --line-prefix= --no-prefix \
    --default-prefix --inter-hunk-context= --output-indicator-new= --output-indicator-old= \
    --output-indicator-context= -B? --break-rewrites? -M? --find-renames? -D --irreversible-delete -C? --find-copies? \
    --[no-]find-copies-harder --no-renames --[no-]rename-empty --[no-]follow --minimal -w --ignore-all-space -b \
    --ignore-space-change --ignore-space-at-eol --ignore-cr-at-eol --ignore-blank-lines -I= --ignore-matching-lines= \
    --[no-]indent-heuristic --patience --histogram --diff-algorithm= --anchored= --word-diff? --word-diff-regex= \
    --color-words? --[no-]color-moved? --color-moved-ws= --[no-]relative? -a --[no-]text -R --[no-]exit-code -q \
    --[no-]quiet -z --no-ext-diff --[no-]textconv --ignore-submodules? --submodule? --ita-invisible-in-index \
    --output! --ext-diff! --ita-visible-in-index -S= -G= --pickaxe-all --pickaxe-regex --rotate-to= --skip-to= --find-object= --diff-filter= \
    --max-depth= -l= -r -t -c --cc -m --combined-all-paths --base --ours --theirs -#";

const LOG: &str = "-n= --max-count= --skip= --since= --after= --until= --before= --since-as-filter= --author= \
    --committer= --grep= --all-match --invert-grep -i --regexp-ignore-case --basic-regexp -E --extended-regexp -F \
    --fixed-strings -P --perl-regexp --remove-empty --merges --no-merges --min-parents? --max-parents? \
    --no-min-parents --no-max-parents --first-parent --exclude-first-parent-only --not --all --branches? --tags? \
    --remotes? --glob= --exclude= --exclude-hidden? --reflog --alternate-refs --single-worktree --ignore-missing \
    --bisect --cherry-mark --cherry-pick --left-only --right-only --cherry -g --walk-reflogs --merge --boundary \
    --simplify-by-decoration --show-pulls --full-history --dense --sparse --simplify-merges --ancestry-path? \
    --date-order --author-date-order --topo-order --reverse --no-walk? --do-walk --pretty? --format? \
    --[no-]abbrev-commit --oneline --encoding= --expand-tabs? --no-expand-tabs --notes? --no-notes --show-notes? \
    --show-notes-by-default --relative-date --date= --parents --children --left-right --graph --no-graph \
    --show-linear-break? --[no-]decorate? --decorate-refs= --decorate-refs-exclude= --clear-decorations --source \
    --[no-]mailmap --[no-]use-mailmap --full-diff --log-size -L= --dd --diff-merges= --no-diff-merges --count \
    --timestamp --objects --disk-usage? --header --max-age= --min-age=";

const SHORTLOG: &str = "-n --numbered -s --summary -e --email --group= -c --committer -w?";

const REV_PARSE: &str = "-q --quiet --verify --short? --abbrev-ref? --symbolic --symbolic-full-name --show-toplevel \
    --show-prefix --show-cdup --git-dir --git-common-dir --absolute-git-dir --is-inside-git-dir --is-inside-work-tree \
    --is-bare-repository --is-shallow-repository --show-superproject-working-tree --show-object-format? \
    --show-ref-format --path-format? --git-path= --all --branches? --tags? --remotes? --glob? --exclude? \
    --disambiguate? --revs-only --no-revs --flags --no-flags --default= --prefix= --sq --sq-quote --not --since? \
    --until? --after? --before? --local-env-vars";

const MERGE_BASE: &str = "-a --all --octopus --independent --is-ancestor --fork-point";

const LS_FILES: &str = "-z -t -v -f -c --cached -d --deleted -m --modified -o --others -i --ignored -s --stage -k \
    --killed --directory --eol --[no-]empty-directory -u --unmerged --resolve-undo -x= --exclude= -X@ --exclude-from@ \
    --exclude-per-directory= --exclude-standard --full-name --recurse-submodules --error-unmatch --with-tree= \
    --abbrev? --debug --deduplicate --sparse --format=";

const LS_TREE: &str = "-d -r -t -z -l --long --name-only --name-status --object-only --full-name --full-tree --format= \
    --abbrev?";

const CAT_FILE: &str = "-t -s -p -e --batch? --batch-check? --batch-command? --batch-all-objects --buffer \
    --follow-symlinks --unordered --[no-]use-mailmap --[no-]mailmap --path= --filter= -z -Z";

const DESCRIBE: &str = "--contains --debug --all --tags --long --first-parent --abbrev? --exact-match --candidates= \
    --match= --exclude= --always --dirty? --broken?";

const BLAME: &str = "--incremental -b --root --show-stats --[no-]progress --score-debug -f --show-name -n --show-number \
    -p --porcelain --line-porcelain -c -t -l -s -e --show-email -w --diff-algorithm= --ignore-rev= \
    --ignore-revs-file@ --color-lines --color-by-age --minimal -S@ --contents@ -C? -M? -L= --abbrev? --since= --date= \
    --reverse --first-parent";

const GREP: &str = "--cached --index --untracked --[no-]exclude-standard --recurse-submodules -v --invert-match -i \
    --ignore-case -w --word-regexp -a --text -I --[no-]textconv -r --[no-]recursive --max-depth= -E --extended-regexp \
    -G --basic-regexp -F --fixed-strings -P --perl-regexp -n --[no-]line-number --column -h -H --full-name -l \
    --files-with-matches --name-only -L --files-without-match -z --null -o --only-matching -c --count --[no-]color? \
    --break --heading -C= --context= -B= --before-context= -A= --after-context= --threads= -p --show-function -W \
    --function-context -f@ -e= --and --or --not -q --quiet --all-match -m= --max-count= -# \
    -O! --open-files-in-pager! --ext-grep!";

const FOR_EACH_REF: &str = "-s --shell -p --perl --python --tcl --omit-empty --count= --format= --start-after= --color? \
    --exclude= --sort= --points-at= --merged? --no-merged? --contains? --no-contains? --ignore-case \
    --include-root-refs";

const SYMBOLIC_REF: &str = "-q --quiet --short --[no-]recurse";

const REMOTE: &str = "-v --verbose -n --push --all";

const ADD: &str = "-n --dry-run -v --verbose -i --interactive -p --patch --[no-]auto-advance -U= --unified= \
    --inter-hunk-context= -e --edit -f --force -u --update --renormalize -N --intent-to-add -A --[no-]all \
    --[no-]ignore-removal --refresh --ignore-errors --ignore-missing --sparse --chmod= --no-warn-embedded-repo \
    --pathspec-from-file@ --pathspec-file-nul";

const COMMIT: &str = "-q --quiet -v --verbose -F@ --file@ --author= --date= -m= --message= -c= --reedit-message= -C= \
    --reuse-message= --fixup= --squash= --reset-author --trailer= -s --[no-]signoff -t@ --template@ -e --[no-]edit \
    --cleanup= --[no-]status -S? --[no-]gpg-sign? -a --all -i --include --interactive -p --patch -U= --unified= \
    --inter-hunk-context= -o --only -n --[no-]verify --dry-run --short --branch --[no-]ahead-behind --porcelain --long \
    -z --null --amend --[no-]post-rewrite -u? --untracked-files? --pathspec-from-file@ --pathspec-file-nul \
    --allow-empty --allow-empty-message";

/// How `merge` and `pull` bring two branches together.
const JOIN: &str = "-n --[no-]stat --[no-]summary --[no-]compact-summary --[no-]log? --[no-]signoff --[no-]squash \
    --[no-]commit -e --[no-]edit --cleanup= --[no-]ff --ff-only --[no-]verify --[no-]verify-signatures \
    --[no-]autostash -s= --strategy= -X= --strategy-option= -S? --[no-]gpg-sign? --allow-unrelated-histories -v \
    --verbose -q --quiet --[no-]progress";

const MERGE: &str = "-m= --message= -F@ --file@ --into-name= --[no-]rerere-autoupdate --abort --quit --continue \
    --[no-]overwrite-ignore";

const PULL: &str = "-r? --[no-]rebase?";

const FETCH: &str = "-v --verbose -q --quiet --all --set-upstream -a --append --atomic -t --[no-]tags -n -j= --jobs= -p \
    --prune -P! --prune-tags! -f! --force! --[no-]recurse-submodules? --dry-run --porcelain --write-fetch-head -k --keep \
    --[no-]progress --depth= --shallow-since= --shallow-exclude= --deepen= --unshallow --update-shallow --refetch \
    --refmap! -o= --server-option= -4 --ipv4 -6 --ipv6 --negotiation-tip= --filter= --[no-]auto-maintenance \
    --[no-]auto-gc --[no-]show-forced-updates --[no-]write-commit-graph --upload-pack!";

const PUSH: &str = "-v --verbose -q --quiet --repo= --all --branches --tags -n --dry-run --porcelain \
    --recurse-submodules= --[no-]thin -u --set-upstream --[no-]progress --[no-]verify --[no-]follow-tags \
    --[no-]signed? --[no-]atomic -o= --push-option= -4 --ipv4 -6 --ipv6 -f! --force! --force-with-lease! \
    --force-if-includes! -d! --delete! --mirror! --prune! --receive-pack! --exec!";

const BRANCH: &str = "-v --verbose -q --quiet -t? --[no-]track? -u= --set-upstream-to= --unset-upstream --[no-]color? -r \
    --remotes --contains? --no-contains? --with? --without? --[no-]abbrev? -a --all --omit-empty -l --list \
    --show-current --create-reflog --merged? --no-merged? --[no-]column? --sort= --points-at= -i --ignore-case \
    --format= -m -c --copy -d! -D! --delete! -M! --move! -C! -f! --force! --delete-merged!";

/// What has `branch` list those its words fit, in place of making one.
const LISTS: &[&str] = &["-l", "--list", "--contains", "--no-contains", "--merged", "--no-merged", "--points-at"];
const CHANGES_A_BRANCH: &[&str] =
    &["-u", "--set-upstream-to", "--unset-upstream", "-m", "-c", "--copy", "-t", "--[no-]track", "--create-reflog"];

const SWITCH: &str = "--[no-]guess -q --quiet --[no-]recurse-submodules? --[no-]progress -d --detach -t? --[no-]track? \
    --orphan= -m --merge --conflict= --[no-]overwrite-ignore --ignore-other-worktrees -f! --force! --discard-changes!";

/// How `switch` and `checkout` make a branch. The capital ones take one that is there and point it
/// elsewhere, which loses what was on it alone.
const SWITCH_NEW: &str = "-c= --create= -C! --force-create!";
const CHECKOUT_NEW: &str = "-b= -B!";

const STASH: &str = "-k --[no-]keep-index -S --staged -p --patch -q --quiet -u --[no-]include-untracked -a --all -m= \
    --message= --pathspec-from-file@ --pathspec-file-nul --index";

const CONFIG: &str = "--global! --system!";

/// `-d` takes one away, and `-f` points it elsewhere.
const TAG: &str = "-a --annotate -s --sign -u= --local-user= -n? -l --list --sort= --[no-]column? --contains? \
    --no-contains? --merged? --no-merged? --points-at= -m= --message= -F@ --file@ --trailer= -e --edit --cleanup= \
    --create-reflog --format= --color? -i --ignore-case --omit-empty -v! --verify! -d! --delete! -f! --force!";

/// For `worktree`, whose `--force` takes one away with all that is not committed in it.
const WORKTREE: &str = "-f! --force! -b= -B! --[no-]checkout --[no-]guess-remote --[no-]track --lock --reason= -d \
    --detach --orphan -q --quiet --porcelain -z -n --dry-run -v --verbose --expire=";

const REMOVE: &str = "-f! --force! -r --cached -n --dry-run -q --quiet --ignore-unmatch --sparse --pathspec-from-file@ \
    --pathspec-file-nul";

/// What the `git` command does, whose first word is the program.
pub(super) fn told(command: &[String]) -> Told<'_> {
    let own = Given::leading(&command[1..], &[OWN], Style::Shortened);
    let does = match command[1 + own.len()..].split_first() {
        Some((subcommand, args)) => told_of(subcommand, args),
        None => Told::of(Effect::Untold, &Given::default()),
    };
    let renamed = own.has(&["--namespace", "--super-prefix"]);
    does.after(&own).from(own.values(&["-C"])).elsewhere(own.has(&["--git-dir", "--work-tree"])).at_least(if renamed {
        Effect::Untold
    } else {
        Effect::Reads
    })
}

fn told_of<'a>(subcommand: &str, args: &'a [String]) -> Told<'a> {
    let read = |tables: &[&'static str]| Given::all(args, tables, Style::Shortened);
    let told = |effect: Effect, tables: &[&'static str]| Told::of(effect, &read(tables));
    let reads = |tables: &[&'static str]| told(Effect::Reads, tables);
    match subcommand {
        "status" => reads(&[STATUS]),
        "diff" => {
            let given = read(&[DIFF]);
            Told::of(Effect::Reads, &given).with_files_for_words(given.has(&["--no-index"]))
        }
        "log" | "show" | "rev-list" => reads(&[LOG, DIFF]),
        "shortlog" => reads(&[SHORTLOG, LOG, DIFF]),
        "rev-parse" => reads(&[REV_PARSE]),
        "merge-base" => reads(&[MERGE_BASE]),
        "ls-files" => reads(&[LS_FILES]),
        "ls-tree" => reads(&[LS_TREE]),
        "cat-file" => reads(&[CAT_FILE]),
        "describe" => reads(&[DESCRIBE]),
        "blame" => reads(&[BLAME]),
        "grep" => reads(&[GREP]),
        "for-each-ref" => reads(&[FOR_EACH_REF]),
        "symbolic-ref" => {
            let given = read(&[SYMBOLIC_REF]);
            Told::of(if given.words().len() < 2 { Effect::Reads } else { Effect::Untold }, &given)
        }
        "remote" => remote(&read(&[REMOTE])),
        "stash" => stash(args),
        "add" => told(Effect::Changes, &[ADD]),
        "commit" => told(Effect::Changes, &[COMMIT]),
        "merge" => told(Effect::Changes, &[MERGE, JOIN]),
        "fetch" => fetches(&read(&[FETCH])),
        "pull" => fetches(&read(&[PULL, JOIN, FETCH])),
        "push" => pushes(&read(&[PUSH])),
        "branch" => {
            let given = read(&[BRANCH]);
            let lists = given.words().is_empty() || given.has(LISTS);
            let reads = lists && !given.has(CHANGES_A_BRANCH);
            Told::of(if reads { Effect::Reads } else { Effect::Changes }, &given)
        }
        "switch" => {
            let given = read(&[SWITCH_NEW, SWITCH]);
            Told::of(if given.has_dashes() { Effect::Gated } else { Effect::Changes }, &given)
        }
        "checkout" => {
            let given = read(&[CHECKOUT_NEW, SWITCH]);
            // Without a new branch its words may be files, put back as they were. No branch is called so.
            let makes_one = given.has(&["-b"]);
            let is_file = |word: &&str| word.starts_with(['.', ':']) || word.contains(['*', '?', '[', '\\']);
            let puts_back = !makes_one && (given.words().len() > 1 || given.words().iter().any(is_file));
            let effect = if given.has_dashes() || puts_back {
                Effect::Gated
            } else if makes_one && given.words().len() < 2 {
                Effect::Changes
            } else {
                Effect::Untold
            };
            Told::of(effect, &given)
        }
        "config" => told(Effect::Untold, &[CONFIG]),
        "tag" => told(Effect::Untold, &[TAG]),
        "worktree" => told(Effect::Untold, &[WORKTREE]),
        "rm" => told(Effect::Untold, &[REMOVE]),
        "reset" | "clean" | "rebase" | "filter-branch" | "filter-repo" | "restore" | "update-ref" | "prune" => {
            told(Effect::Gated, &[])
        }
        // What is in them is the person's to give.
        credentials if credentials.starts_with("credential") => told(Effect::Gated, &[]),
        "reflog" | "submodule" | "bisect" => {
            let given = read(&[]);
            let acts =
                given.words().iter().any(|action| matches!(*action, "expire" | "delete" | "drop" | "foreach" | "run"));
            Told::of(if acts { Effect::Gated } else { Effect::Untold }, &given)
        }
        _ => told(Effect::Untold, &[]),
    }
}

fn remote<'a>(given: &Given<'a>) -> Told<'a> {
    let reads = match given.words().split_first() {
        None => true,
        Some((&("show" | "get-url"), names)) => names.iter().all(|name| is_remote_name(name)),
        Some(_) => false,
    };
    Told::of(if reads { Effect::Reads } else { Effect::Untold }, given)
}

fn stash(args: &[String]) -> Told<'_> {
    let (action, rest) = match args.split_first() {
        Some((action, rest)) if !action.starts_with('-') => (action.as_str(), rest),
        _ => ("push", args),
    };
    let told = |effect, tables: &[&'static str]| Told::of(effect, &Given::all(rest, tables, Style::Shortened));
    match action {
        "list" => told(Effect::Reads, &[LOG, DIFF]),
        "show" => told(Effect::Reads, &[STASH, DIFF]),
        "push" | "save" | "pop" | "apply" => told(Effect::Changes, &[STASH]),
        "drop" | "clear" => told(Effect::Gated, &[]),
        _ => told(Effect::Untold, &[]),
    }
}

/// `fetch` and `pull`, from a remote that goes by a name, and over no branch here.
fn fetches<'a>(given: &Given<'a>) -> Told<'a> {
    let from_known = given.words().first().is_none_or(|remote| is_remote_name(remote));
    // Some of git's commands take the number after `-j`, and some the next word for the remote.
    let counts = given.values(&["-j", "--jobs"]).all(|jobs| jobs.bytes().all(|digit| digit.is_ascii_digit()));
    let names_address = given
        .words()
        .iter()
        .any(|word| word.contains("://") || word.split_once(':').is_some_and(|(host, _)| host.contains('@')));
    let prunes = given.has(&["-p", "--prune"]);
    let overwrites = given.words().iter().any(|refspec| {
        let here = refspec.split_once(':').map_or("", |(_, here)| here);
        (prunes || refspec.starts_with('+')) && !here.is_empty() && !here.starts_with("refs/remotes/")
    });
    let is_known = from_known && counts && !names_address && !overwrites;
    Told::of(if is_known { Effect::Changes } else { Effect::Gated }, given)
}

/// `push`, to a remote that goes by a name, neither over what is there nor taking it away. What an option
/// nothing is known of does may be either.
fn pushes<'a>(given: &Given<'a>) -> Told<'a> {
    let to_known = given.words().first().copied().into_iter().chain(given.values(&["--repo"])).all(is_remote_name);
    let destroys = given.words().iter().any(|refspec| refspec.starts_with(['+', ':']));
    let is_known = to_known && !destroys && !given.is_unknown();
    Told::of(if is_known { Effect::Changes } else { Effect::Gated }, given)
}

/// Whether a remote is one set up in the repository, by its name, and no address or folder.
fn is_remote_name(remote: &str) -> bool {
    !remote.is_empty() && !remote.starts_with(['.', '~', '-']) && !remote.contains([':', '/', '\\', '@'])
}
