WS=$1 P=$2 OP=$3 A=${4-} B=${5-} C=${6-} D=${7-} E=${8-}
export GIT_TERMINAL_PROMPT=0 GCM_INTERACTIVE=never GH_PROMPT_DISABLED=1 GH_NO_UPDATE_NOTIFIER=1
[ -n "${GIT_SSH_COMMAND:-}" ] || export GIT_SSH_COMMAND="ssh -o BatchMode=yes"
PATH="$PATH:/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin"
repository_at
here() { command -v gh >/dev/null 2>&1 || return 91; }
ready() { here || return 91; gh auth status >/dev/null 2>&1 || return 92; }
number() { case "$1" in *[!0-9]*) echo "no such pull request" >&2; exit 2;; esac; }
case "$OP" in
  ready)
    S=0; ready || S=$?
    case $S in 0) echo ready;; 91) echo missing;; *) echo signed-out;; esac;;
  view|base)
    here || exit 91
    number "$A"
    git symbolic-ref --short -q HEAD 2>/dev/null || echo
    if [ "$OP" = base ]; then OUT=$(gh pr view --json state,baseRefName --jq '.state + "\t" + .baseRefName' 2>&1)
    else OUT=$(gh pr view ${A:+"$A"} --json number,title,url,state,isDraft,baseRefName,headRefName,headRepositoryOwner,mergeable,reviewDecision,statusCheckRollup,reviews,comments,additions,deletions,changedFiles,author,body,createdAt,mergedAt,mergedBy,mergeCommit 2>&1)
    fi || {
      case "$OUT" in
        *"no pull requests found"*|*"no open pull requests"*|*"not on any branch"*) echo none; exit 0;;
      esac
      gh auth status >/dev/null 2>&1 || exit 92
      case "$OUT" in
        *"no git remotes"*|*"none of the git remotes"*|*"not a GitHub"*) echo elsewhere; exit 0;;
      esac
      printf '%s\n' "$OUT" >&2; exit 1
    }
    printf '%s\n' "$OUT";;
  list)
    here || exit 91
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
