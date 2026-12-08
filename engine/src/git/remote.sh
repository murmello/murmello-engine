# Fetches, pulls or pushes the branch a repository is on (OP: fetch, pull or push), with the person's own git and the
# credentials it already has (a credential helper, an SSH key, the GitHub CLI's): it never asks for any, so one that
# would have to fails at once. Then the branches as branches.sh lists them.
#  - fetch: every remote, pruning branches gone from them.
#  - pull: the branch it follows, rebased onto (nothing tracked may be uncommitted; one that stops at a conflict is
#    undone); with none followed, origin's of the same name.
#  - push: to the branch it follows, else to origin's of the same name, which it then follows.
# Exit 3: nothing to pull from; 83: something isn't committed; 84: it stopped at a conflict, and was undone; 86: the
# folder is on no branch; 87: the remote has commits this lacks (pull first); 88: no remote; 89: the remote refused
# who the person is (or wanted to be told). Arguments: folder path op.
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
