WS=$1 P=$2 OP=$3
export GIT_TERMINAL_PROMPT=0 GCM_INTERACTIVE=never
[ -n "${GIT_SSH_COMMAND:-}" ] || export GIT_SSH_COMMAND="ssh -o BatchMode=yes"
repository_at
said() {
  case "$1" in
    *"rejected"*"fetch first"*|*"non-fast-forward"*|*"Updates were rejected"*) exit 87;;
    *"Authentication failed"*|*"could not read Username"*|*"Permission denied"*|*"terminal prompts disabled"*|*"Host key verification failed"*) printf '%s\n' "$1" >&2; exit 89;;
    *"does not appear to be a git repository"*|*"No such remote"*|*"No configured push destination"*) exit 88;;
  esac
  printf '%s\n' "$1" >&2; exit 1
}
[ -n "$(git remote 2>/dev/null | head -n 1)" ] || { echo "no remote" >&2; exit 88; }
ON=$(git symbolic-ref --short -q HEAD 2>/dev/null || true)
UP=$(git rev-parse --abbrev-ref --symbolic-full-name '@{upstream}' 2>/dev/null || true)
case "$OP" in
  fetch)
    OUT=$(git fetch -q --all --prune 2>&1) || said "$OUT";;
  pull)
    [ -n "$ON" ] || { echo "on no branch" >&2; exit 86; }
    [ -z "$(git status --porcelain --untracked-files=no 2>/dev/null | head -n 1)" ] || { echo "something isn't committed" >&2; exit 83; }
    if [ -n "$UP" ]; then REMOTE=${UP%%/*} FROM=${UP#*/}; else REMOTE=origin FROM=$ON; fi
    OUT=$(git fetch -q "$REMOTE" 2>&1) || said "$OUT"
    git show-ref -q --verify "refs/remotes/$REMOTE/$FROM" || { echo "nothing to pull from" >&2; exit 3; }
    OUT=$(git rebase -q "$REMOTE/$FROM" 2>&1) || {
      if [ -d "$(git rev-parse --git-path rebase-merge)" ] || [ -d "$(git rev-parse --git-path rebase-apply)" ]; then git rebase --abort >/dev/null 2>&1 || true; exit 84; fi
      said "$OUT"
    };;
  push)
    [ -n "$ON" ] || { echo "on no branch" >&2; exit 86; }
    if [ -n "$UP" ]; then OUT=$(git push -q 2>&1) || said "$OUT"
    else OUT=$(git push -q -u origin "HEAD:refs/heads/$ON" 2>&1) || said "$OUT"; fi;;
  *) echo "no such operation" >&2; exit 2;;
esac
default_branch
branch_listing
