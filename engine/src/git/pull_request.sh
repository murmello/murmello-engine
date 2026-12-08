# Pull requests, through the GitHub CLI (`gh`) and the sign-in it already has on this computer (OP: ready, view, base,
# list, runs, merge, undraft or open).
#  - ready: whether `gh` is here and signed in, as one line: `ready`, `missing` or `signed-out`.
#  - view A: the branch the repository is on, then pull request number A as `gh pr view --json` prints it, or with no
#    A the one `gh` finds for that branch; `none` when it has none, `elsewhere` when the repository isn't on GitHub.
#  - base: the branch the repository is on, then that pull request's state and the branch it is asked into alone
#    (`OPEN`, a tab, the branch), or `none` or `elsewhere` as view says them: what the Changes panel's usual base is
#    told from.
#  - list A B C: the pull requests of repository A (`host/owner/name`) asked from branch B of one of owner C's
#    repositories, the latest first, as `gh pr list --json` prints them. Only the open ones when B is the default
#    branch, which forks ask theirs from too.
#  - runs A B C D: what a merge started: the workflow runs of repository A on commit B of branch C, begun between the
#    two times D (`from..to`) by the push or by what followed it, as `gh run list --json` prints them. A scheduled run
#    that happened to find that commit at the branch's end is none of them.
#  - merge A B: pull request number B (the branch's own with no B) merged by method A (merge, squash or rebase); exit
#    94 when GitHub refuses it (checks, reviews or conflicts in the way), what it said on stderr.
#  - undraft A: pull request number A (the branch's own with no A), a draft, marked ready for review.
#  - open A into B, titled C with body D (E `1` for a draft): branch A is pushed first when origin lacks it or is
#    behind it, then the request opened: `opened` and its address, or `exists` and the address of the one open already.
# Exit 3: no such branch; 87: origin's A has commits this lacks; 88: no remote; 89: the remote refused who the person
# is; 91: no `gh`; 92: `gh` is signed in to no one. Arguments: folder
# path op a b c d e.
WS=$1 P=$2 OP=$3 A=${4-} B=${5-} C=${6-} D=${7-} E=${8-}
export GIT_TERMINAL_PROMPT=0 GCM_INTERACTIVE=never GH_PROMPT_DISABLED=1 GH_NO_UPDATE_NOTIFIER=1
[ -n "${GIT_SSH_COMMAND:-}" ] || export GIT_SSH_COMMAND="ssh -o BatchMode=yes"
# An app started from the Dock is given a short PATH: where Homebrew and the like put `gh` is looked in too.
PATH="$PATH:/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin"
repository_at
here() { command -v gh >/dev/null 2>&1 || return 91; }
ready() { here || return 91; gh auth status >/dev/null 2>&1 || return 92; }
# A pull request's number, when one is given: digits alone.
number() { case "$1" in *[!0-9]*) echo "no such pull request" >&2; exit 2;; esac; }
case "$OP" in
  ready)
    S=0; ready || S=$?
    case $S in 0) echo ready;; 91) echo missing;; *) echo signed-out;; esac;;
  view|base)
    # Whether `gh` is signed in is asked only once it fails: a read that works costs GitHub one question, not two.
    here || exit 91
    number "$A"
    git symbolic-ref --short -q HEAD 2>/dev/null || echo
    if [ "$OP" = base ]; then OUT=$(gh pr view --json state,baseRefName --jq '.state + "\t" + .baseRefName' 2>&1)
    else OUT=$(gh pr view ${A:+"$A"} --json number,title,url,state,isDraft,baseRefName,headRefName,headRepositoryOwner,mergeable,reviewDecision,statusCheckRollup,reviews,comments,additions,deletions,changedFiles,author,body,createdAt,mergedAt,mergedBy,mergeCommit 2>&1)
    fi || {
      case "$OUT" in
        *"no pull requests found"*|*"no open pull requests"*|*"not on any branch"*) echo none; exit 0;;
      esac
      # Signed in to no one, `gh` knows no host either, and says so as if the repository were elsewhere.
      gh auth status >/dev/null 2>&1 || exit 92
      case "$OUT" in
        *"no git remotes"*|*"none of the git remotes"*|*"not a GitHub"*) echo elsewhere; exit 0;;
      esac
      printf '%s\n' "$OUT" >&2; exit 1
    }
    printf '%s\n' "$OUT";;
  list)
    here || exit 91
    # Kept before the default branch is found, which looks through names in B.
    FROM=$B; default_branch
    S=all; [ "$FROM" != "$DEF" ] || S=open
    OWNER=$C gh pr list -R "$A" --head "$FROM" --state "$S" --limit 30 \
      --json number,title,url,state,isDraft,baseRefName,createdAt,headRepositoryOwner \
      --jq 'map(select(.headRepositoryOwner.login == env.OWNER) | del(.headRepositoryOwner))';;
  runs)
    here || exit 91
    ON=$C gh run list -R "$A" --commit "$B" --created "$D" --limit 100 \
      --json databaseId,workflowName,displayTitle,event,status,conclusion,url,createdAt,startedAt,updatedAt,headBranch \
      --jq 'map(select(.headBranch == env.ON and (.event | IN("push", "workflow_run", "deployment", "deployment_status", "merge_group"))) | del(.headBranch))';;
  merge)
    S=0; ready || S=$?; [ $S = 0 ] || exit $S
    case "$A" in merge|squash|rebase) ;; *) echo "no such method" >&2; exit 2;; esac
    number "$B"
    OUT=$(gh pr merge ${B:+"$B"} "--$A" 2>&1) || { printf '%s\n' "$OUT" >&2; exit 94; };;
  undraft)
    S=0; ready || S=$?; [ $S = 0 ] || exit $S
    number "$A"
    OUT=$(gh pr ready ${A:+"$A"} 2>&1) || { printf '%s\n' "$OUT" >&2; exit 1; };;
  open)
    S=0; ready || S=$?; [ $S = 0 ] || exit $S
    git show-ref -q --verify "refs/heads/$A" || { echo "no such branch" >&2; exit 3; }
    [ -n "$(git remote 2>/dev/null | head -n 1)" ] || exit 88
    OUT=$(git push -q -u origin "refs/heads/$A:refs/heads/$A" 2>&1) || case "$OUT" in
      *"rejected"*|*"non-fast-forward"*) exit 87;;
      *"Authentication failed"*|*"could not read Username"*|*"Permission denied"*|*"terminal prompts disabled"*) printf '%s\n' "$OUT" >&2; exit 89;;
      *) printf '%s\n' "$OUT" >&2; exit 1;;
    esac
    set -- --head "$A" --base "$B" --title "$C" --body "$D"
    [ "$E" != 1 ] || set -- "$@" --draft
    url() { printf '%s\n' "$1" | grep -Eo 'https://[^ ]+/pull/[0-9]+' | tail -n 1; }
    OUT=$(gh pr create "$@" 2>&1) && { printf 'opened\t%s\n' "$(url "$OUT")"; exit 0; }
    case "$OUT" in *"already exists"*) printf 'exists\t%s\n' "$(url "$OUT")"; exit 0;; esac
    printf '%s\n' "$OUT" >&2; exit 1;;
  *) echo "no such operation" >&2; exit 2;;
esac
