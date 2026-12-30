//! Tab at a cmd prompt, for the words cmd knows nothing about: `git che` and
//! Tab, `git switch ma` and Tab. One answer is written, several complete what
//! they share, and then a list opens. Whenever there is no answer, the key is
//! cmd's own and completes a file name as before.
//!
//! The words are the tables below and the names `git_refs.rs` reads. Nothing
//! is run to find them.

use crate::git_refs::Kind;

/// What can follow a command: the words typed so far, then what Tab offers.
/// A key that ends in ` -` holds the options, for a word that starts with `-`.
const WORDS: &[(&str, &str)] = &[
    (
        "git",
        "add am apply archive bisect blame branch bundle checkout cherry cherry-pick clean clone commit config describe diff difftool fetch format-patch gc grep gui help init lfs log merge mergetool mv notes pull push range-diff rebase reflog remote reset restore revert rm shortlog show show-branch sparse-checkout stash status submodule switch tag worktree",
    ),
    ("git bisect", "bad good log replay reset run skip start visualize"),
    ("git bundle", "create list-heads unbundle verify"),
    ("git lfs", "checkout fetch install lock locks ls-files migrate prune pull push status track unlock untrack"),
    ("git notes", "add append copy edit list merge prune remove show"),
    ("git reflog", "delete exists expire show"),
    ("git remote", "add get-url prune remove rename set-branches set-head set-url show update"),
    ("git sparse-checkout", "add disable init list reapply set"),
    ("git stash", "apply branch clear drop list pop push show"),
    ("git submodule", "absorbgitdirs add deinit foreach init set-branch set-url status summary sync update"),
    ("git worktree", "add list lock move prune remove repair unlock"),
    ("git add -", "--all --dry-run --force --intent-to-add --interactive --patch --update --verbose"),
    ("git branch -", "--all --contains --copy --delete --edit-description --force --list --merged --move --no-merged --remotes --set-upstream-to --show-current --sort --unset-upstream --verbose"),
    ("git checkout -", "--detach --force --merge --orphan --ours --patch --theirs --track"),
    ("git cherry-pick -", "--abort --continue --edit --mainline --no-commit --quit --signoff --skip"),
    ("git clean -", "--dry-run --exclude --force --interactive"),
    ("git clone -", "--bare --branch --depth --filter --mirror --no-checkout --origin --recurse-submodules --single-branch --sparse"),
    ("git commit -", "--all --allow-empty --amend --author --date --dry-run --fixup --message --no-edit --no-verify --patch --signoff --squash --verbose"),
    ("git diff -", "--cached --color-words --name-only --name-status --no-index --shortstat --staged --stat --word-diff"),
    ("git fetch -", "--all --depth --dry-run --force --prune --tags --unshallow"),
    ("git log -", "--all --author --decorate --follow --format --graph --grep --merges --name-only --no-merges --oneline --patch --reverse --since --stat --until"),
    ("git merge -", "--abort --continue --ff-only --no-commit --no-edit --no-ff --quit --squash --strategy"),
    ("git pull -", "--all --autostash --ff-only --no-rebase --prune --rebase --tags"),
    ("git push -", "--all --delete --dry-run --follow-tags --force --force-with-lease --no-verify --set-upstream --tags"),
    ("git rebase -", "--abort --autosquash --autostash --continue --edit-todo --interactive --onto --quit --rebase-merges --skip --update-refs"),
    ("git reset -", "--hard --keep --merge --mixed --patch --soft"),
    ("git restore -", "--ours --patch --source --staged --theirs --worktree"),
    ("git revert -", "--abort --continue --mainline --no-commit --no-edit --quit --skip"),
    ("git show -", "--format --name-only --name-status --oneline --stat"),
    ("git stash -", "--all --include-untracked --index --keep-index --message --patch --staged"),
    ("git status -", "--branch --ignored --long --porcelain --short --show-stash"),
    ("git switch -", "--create --detach --discard-changes --force-create --merge --orphan --track"),
    ("git tag -", "--annotate --contains --delete --force --list --message --sign --sort --verify"),
    (
        "cargo",
        "add bench build check clean clippy doc fetch fix fmt help init install metadata new package publish remove run search test tree uninstall update vendor version",
    ),
    (
        "docker",
        "attach build buildx commit compose container context cp create diff events exec export history image images import info inspect kill load login logout logs manifest network pause port ps pull push rename restart rm rmi run save search start stats stop system tag top unpause update version volume wait",
    ),
    ("docker compose", "build config cp create down events exec images kill logs ls pause port ps pull push restart rm run start stop top unpause up version wait watch"),
    ("docker container", "attach commit cp create diff exec export inspect kill logs ls pause port prune rename restart rm run start stats stop top unpause update wait"),
    ("docker image", "build history import inspect load ls prune pull push rm save tag"),
    ("docker network", "connect create disconnect inspect ls prune rm"),
    ("docker system", "df events info prune"),
    ("docker volume", "create inspect ls prune rm"),
    ("dotnet", "add build build-server clean format help list msbuild new nuget pack publish remove restore run sdk sln store test tool vstest watch workload"),
    ("dotnet tool", "install list restore run search uninstall update"),
    ("gh", "alias api attestation auth browse cache codespace completion config extension gist gpg-key issue label org pr project release repo ruleset run search secret ssh-key status variable workflow"),
    ("gh auth", "login logout refresh setup-git status switch token"),
    ("gh issue", "close comment create delete develop edit list lock pin reopen status transfer unlock unpin view"),
    ("gh pr", "checkout checks close comment create diff edit list lock merge ready reopen review status unlock update-branch view"),
    ("gh release", "create delete delete-asset download edit list upload view"),
    ("gh repo", "archive clone create delete deploy-key edit fork list rename set-default sync unarchive view"),
    ("gh run", "cancel delete download list rerun view watch"),
    ("gh workflow", "disable enable list run view"),
    ("npm", "access audit cache ci config dedupe diff doctor exec explain fund help init install link list login logout ls outdated pack ping pkg prefix prune publish query rebuild restart root run search start stop test uninstall unpublish update version view whoami"),
    ("pip", "cache check config debug download freeze hash help index inspect install list search show uninstall wheel"),
    ("pnpm", "add audit config create dedupe deploy dlx exec fetch import init install licenses link list outdated pack patch prune publish rebuild remove run setup start store test unlink update why"),
    ("rustup", "check component default doc help override run self set show target toolchain uninstall update which"),
    ("scoop", "alias bucket cache cat checkup cleanup config create depends download export help hold home import info install list prefix reset search shim status unhold uninstall update virustotal which"),
    ("winget", "configure download export features hash import install list pin repair search settings show source uninstall upgrade validate"),
    ("wsl -", "--cd --default-user --distribution --exec --export --help --import --install --list --mount --set-default --set-version --shutdown --status --system --terminate --unmount --unregister --update --user --version"),
];

use Kind::{Branch, BranchOfRemote, Remote, RemoteBranch, Tag};

/// Which names from the repository a Git command takes.
const REFS: &[(&str, &[Kind])] = &[
    ("branch", &[Branch, RemoteBranch]),
    ("checkout", &[Branch, BranchOfRemote, Tag, RemoteBranch]),
    ("cherry-pick", &[Branch, Tag, RemoteBranch]),
    ("describe", &[Branch, Tag, RemoteBranch]),
    ("diff", &[Branch, Tag, RemoteBranch]),
    ("log", &[Branch, Tag, RemoteBranch]),
    ("merge", &[Branch, Tag, RemoteBranch]),
    ("rebase", &[Branch, Tag, RemoteBranch]),
    ("reset", &[Branch, Tag, RemoteBranch]),
    ("revert", &[Branch, Tag, RemoteBranch]),
    ("show", &[Branch, Tag, RemoteBranch]),
    ("switch", &[Branch, BranchOfRemote]),
    ("tag", &[Tag]),
];

#[derive(Debug, PartialEq, Eq)]
pub enum Source {
    Words(&'static str),
    Refs(&'static [Kind]),
}

/// The word at the end of the line, and where its rest is to be found.
/// `None` leaves Tab to cmd.
pub fn need(line: &str) -> Option<(&str, Source)> {
    // A quote, a redirection, a variable or an escape: cmd's to read.
    if line.contains(['"', '<', '>', '^', '%', '\'']) {
        return None;
    }
    let command = line.rsplit(['&', '|', '(', ')']).next()?;
    let start = command.rfind(char::is_whitespace)?;
    let (before, part) = command.split_at(start);
    let part = part.trim_start();
    let mut words = before.split_whitespace();
    let program = words.next()?.to_ascii_lowercase();
    let program = program.strip_suffix(".exe").unwrap_or(&program);
    let words: Vec<&str> = words.collect();
    if words.contains(&"--") {
        return None;
    }
    let table = |key: String| {
        let row = WORDS.iter().find(|(name, _)| *name == key)?;
        Some((part, Source::Words(row.1)))
    };
    let sub = words.first().copied();
    if part.starts_with('-') {
        let key = sub.map_or(format!("{program} -"), |sub| format!("{program} {sub} -"));
        return table(key);
    }
    let so_far = std::iter::once(program).chain(words.iter().copied());
    if let Some(found) = table(so_far.collect::<Vec<_>>().join(" ")) {
        return Some(found);
    }
    let sub = sub.filter(|_| program == "git")?;
    let last = words.last().copied().unwrap_or_default();
    // the name of a new branch, or a message
    if matches!(
        last,
        "-b" | "-B" | "-c" | "-C" | "-m" | "-M" | "--create" | "--orphan"
    ) {
        return None;
    }
    let plain = words.iter().skip(1).filter(|w| !w.starts_with('-')).count();
    let kinds: &'static [Kind] = match (sub, plain) {
        ("push" | "pull" | "fetch", 0) => &[Remote],
        ("push", _) => &[Branch, Tag],
        ("pull" | "fetch", _) => &[BranchOfRemote],
        ("remote", 1) if words[1] != "add" => &[Remote],
        _ => REFS.iter().find(|(name, _)| *name == sub)?.1,
    };
    Some((part, Source::Refs(kinds)))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Type this after the cursor.
    Write(String),
    /// Several names, and nothing more that they share.
    Choose(Vec<String>),
}

/// What Tab does with the names that start like `part`. `None`: no name does.
pub fn step<'a>(part: &str, names: impl Iterator<Item = &'a str>) -> Option<Step> {
    let found: Vec<&str> = names.filter(|name| name.starts_with(part)).collect();
    let (first, rest) = found.split_first()?;
    if rest.is_empty() {
        return Some(Step::Write(format!("{} ", &first[part.len()..])));
    }
    let shared = rest.iter().fold(first.len(), |len, name| {
        let same = first.char_indices().zip(name.chars());
        let end = same
            .take_while(|((_, a), b)| a == b)
            .last()
            .map_or(0, |((at, c), _)| at + c.len_utf8());
        len.min(end)
    });
    Some(if shared > part.len() {
        Step::Write(first[part.len()..shared].to_string())
    } else {
        Step::Choose(found.into_iter().map(str::to_string).collect())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(line: &str) -> Option<Step> {
        match need(line)? {
            (part, Source::Words(words)) => step(part, words.split_whitespace()),
            (_, Source::Refs(_)) => None,
        }
    }

    fn writes(line: &str) -> String {
        match tab(line) {
            Some(Step::Write(text)) => text,
            other => panic!("{line}: {other:?}"),
        }
    }

    #[test]
    fn a_word_is_finished_or_carried_as_far_as_its_answers_agree() {
        assert_eq!(writes("git stat"), "us ");
        assert_eq!(writes("GIT.exe  comm"), "it ");
        assert_eq!(writes("git commit --am"), "end ");
        assert_eq!(writes("git commit -a --am"), "end ");
        assert_eq!(writes("git ch"), "e");
        assert_eq!(writes("cd x && git remote ren"), "ame ");
        let Some(Step::Choose(names)) = tab("git sta") else {
            panic!("stash and status share no more");
        };
        assert_eq!(names, ["stash", "status"]);
    }

    #[test]
    fn every_other_tab_is_cmds() {
        for line in [
            "",
            "git",
            "gi",
            "cd pro",
            "git add sr",
            "git zz",
            "git checkout -- src",
            "git commit -m \"che",
            "git log > ch",
            "echo %PA",
            "git switch -c ma",
            "notgit che",
        ] {
            assert_eq!(need(line).and_then(|_| tab(line)), None, "{line}");
        }
    }

    #[test]
    fn a_git_command_takes_its_own_kind_of_names() {
        let refs = |line: &str| match need(line) {
            Some((part, Source::Refs(kinds))) => (part.to_string(), kinds.to_vec()),
            other => panic!("{line}: {other:?}"),
        };
        assert_eq!(
            refs("git switch ma"),
            ("ma".into(), vec![Branch, BranchOfRemote])
        );
        assert_eq!(refs("git push "), (String::new(), vec![Remote]));
        assert_eq!(refs("git push -u or"), ("or".into(), vec![Remote]));
        assert_eq!(refs("git push origin m").1, [Branch, Tag]);
        assert_eq!(refs("git remote remove o").1, [Remote]);
        assert_eq!(refs("git branch -d f").1, [Branch, RemoteBranch]);
        assert_eq!(need("git remote add o"), None);
    }

    #[test]
    fn what_names_share_is_cut_between_letters() {
        let of = |part: &str, names: &[&str]| step(part, names.iter().copied());
        let write = |text: &str| Some(Step::Write(text.into()));
        assert_eq!(of("f", &["fix/one", "fix/two", "main"]), write("ix/"));
        assert_eq!(of("", &["فرع-أ", "فرع-ب"]), write("فرع-"));
        assert_eq!(of("x", &["main"]), None);
        let both = Some(Step::Choose(vec!["main".into(), "main2".into()]));
        assert_eq!(of("main", &["main", "main2"]), both);
        assert_eq!(
            of("", &["a", "b"]),
            Some(Step::Choose(vec!["a".into(), "b".into()]))
        );
    }

    #[test]
    fn the_tables_are_sorted_words_without_repeats() {
        for (key, words) in WORDS {
            let words: Vec<_> = words.split_whitespace().collect();
            assert!(words.windows(2).all(|w| w[0] < w[1]), "{key}");
            assert_eq!(WORDS.iter().filter(|(k, _)| k == key).count(), 1);
        }
    }
}
