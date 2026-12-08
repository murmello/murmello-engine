# One of the branch menu's operations (OP, with A and B), then whether it changed anything (`changed`, 0 or 1) and the
# branches as branches.sh lists them. A branch named to switch to, start from, merge or rebase onto is the repository's
# own, else origin's; one only on origin is switched to as a branch of its own name following it. What isn't committed
# comes along a switch; a merge or a rebase needs none (tracked), and one that stops at a conflict is undone. A switch
# to the branch the folder is on, or a merge or rebase of a branch this one already holds, changes nothing and is
# refused for nothing. A merge's or rebase's commits are by the repository's own author, else NAME and EMAIL.
#  - switch A; create A from B (switched to, following nothing); rename A to B; delete A (never the one checked out
#    here); merge A into this branch; rebase this branch onto A.
# Exit 3: no such branch; 80: the branch exists; 81: it is checked out in another folder; 82: what isn't committed
# would be overwritten; 83: something isn't committed; 84: it stopped at a conflict, and was undone; 85: not a branch's
# name; 86: the folder is on it. Arguments: folder path op a b name email.
WS=$1 P=$2 OP=$3 A=$4 B=$5 NAME=$6 EMAIL=$7
unset GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL
repository_at
if [ -n "$(git config user.email 2>/dev/null || true)" ]; then set --; else set -- -c user.name="$NAME" -c user.email="$EMAIL"; fi
named() { case "$1" in ''|-*) return 1;; esac; git check-ref-format --branch "$1" >/dev/null 2>&1; }
mine() { named "$1" && git show-ref -q --verify "refs/heads/$1"; }
ref() {
  if mine "$1"; then echo "refs/heads/$1"
  elif named "$1" && git show-ref -q --verify "refs/remotes/origin/$1"; then echo "refs/remotes/origin/$1"
  else echo "no such branch" >&2; exit 3; fi
}
elsewhere() {
  HERE=$(pwd -P)
  git worktree list --porcelain 2>/dev/null | { W=; while IFS= read -r line; do
    case "$line" in
      "worktree "*) W=${line#worktree };;
      "branch refs/heads/$1") [ "$(cd "$W" 2>/dev/null && pwd -P || printf '%s' "$W")" = "$HERE" ] || { echo yes; break; };;
    esac
  done; }
}
dirty() { [ -n "$(git status --porcelain --untracked-files=no 2>/dev/null | head -n 1)" ]; }
stopped() { [ -n "$(git ls-files -u 2>/dev/null | head -n 1)" ] || [ -d "$(git rev-parse --git-path rebase-merge)" ] || [ -d "$(git rev-parse --git-path rebase-apply)" ]; }
blocked() { case "$1" in *"would be overwritten"*|*"commit your changes"*) exit 82;; esac; printf '%s\n' "$1" >&2; exit 1; }
ON=$(git symbolic-ref --short -q HEAD 2>/dev/null || true)
DID=1
case "$OP" in
  switch)
    R=$(ref "$A")
    if [ "$A" = "$ON" ]; then DID=0
    else
      if [ "$R" = "refs/heads/$A" ]; then
        [ -z "$(elsewhere "$A")" ] || { echo "checked out in another folder" >&2; exit 81; }
        OUT=$(git switch -q "$A" 2>&1) || blocked "$OUT"
      else
        OUT=$(git switch -q -c "$A" --track "origin/$A" 2>&1) || blocked "$OUT"
      fi
    fi;;
  create)
    named "$A" || { echo "not a branch's name" >&2; exit 85; }
    ! git show-ref -q --verify "refs/heads/$A" || { echo "the branch exists" >&2; exit 80; }
    R=$(ref "$B")
    OUT=$(git switch -q --no-track -c "$A" "$R" 2>&1) || blocked "$OUT";;
  rename)
    mine "$A" || { echo "no such branch" >&2; exit 3; }
    named "$B" || { echo "not a branch's name" >&2; exit 85; }
    ! git show-ref -q --verify "refs/heads/$B" || { echo "the branch exists" >&2; exit 80; }
    [ "$A" = "$ON" ] || [ -z "$(elsewhere "$A")" ] || { echo "checked out in another folder" >&2; exit 81; }
    git branch -m "$A" "$B";;
  delete)
    mine "$A" || { echo "no such branch" >&2; exit 3; }
    [ "$A" != "$ON" ] || { echo "the folder is on it" >&2; exit 86; }
    [ -z "$(elsewhere "$A")" ] || { echo "checked out in another folder" >&2; exit 81; }
    git branch -q -D "$A" >/dev/null;;
  merge|rebase)
    R=$(ref "$A")
    # Nothing to bring in: this branch holds all of A already, and for a rebase its own commits follow A in one line.
    if git merge-base --is-ancestor "$R" HEAD 2>/dev/null && { [ "$OP" = merge ] || [ -z "$(git rev-list --merges "$R"..HEAD 2>/dev/null | head -n 1)" ]; }; then
      DID=0
    else
      ! dirty || { echo "something isn't committed" >&2; exit 83; }
      if [ "$OP" = merge ]; then
        OUT=$(git ${1+"$@"} merge -q --no-edit "$R" 2>&1) || { if stopped; then git merge --abort >/dev/null 2>&1 || true; exit 84; fi; blocked "$OUT"; }
      else
        OUT=$(git ${1+"$@"} rebase -q "$R" 2>&1) || { if stopped; then git rebase --abort >/dev/null 2>&1 || true; exit 84; fi; blocked "$OUT"; }
      fi
    fi;;
  *) echo "no such operation" >&2; exit 2;;
esac
default_branch
printf 'changed\t%s\n' "$DID"
branch_listing
