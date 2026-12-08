# A repository's worktrees (OP: list, add, remove or size), each as git lists them (`git worktree list --porcelain`),
# after a line naming the repository's main folder, and then what each holds, a line a fact, tabs between its parts:
#   about PATH UNCOMMITTED AHEAD LOOSE COMMITTED: how many of its files aren't committed; how many commits it holds
#     that the default branch lacks (nothing when the repository has none); on no branch, how many it holds that no
#     branch, tag or remote does; when its last commit was made, in seconds since 1970.
#   file PATH LINE: the first of its files that aren't committed, each as `git status --porcelain` says it.
#   runs COMMAND FOLDER: every program's working folder, where this computer says (`lsof`).
#  - add A from B: a worktree on branch A, beside the repository in `<repository>.worktrees/<A>` (its slashes made
#    dashes); a branch A the repository has is checked out there, else A is started from B (its own, else origin's).
#  - remove A, B saying what becomes of what isn't committed there: the worktree at path A, never the main one nor
#    the one the agent's folder is in. Nothing in it may be uncommitted, unless B is `commit` (it is committed to the
#    worktree's branch first, with the message on stdin, as NAME and EMAIL when the repository names no one) or
#    `discard` (it goes with the folder). One whose folder is gone already is only forgotten.
#  - size A: prints the kilobytes the worktree at path A takes on disk, and nothing else.
# Exit 3: no such branch, or no such worktree; 79: git refused the commit; 80: its folder is taken; 81: the branch is
# checked out in another folder; 83: something in it isn't committed; 85: not a branch's name; 86: it is the main one
# or the agent's own, or it is on no branch and was to be committed.
# Arguments: folder path op a b name email.
WS=$1 P=$2 OP=$3 A=${4-} B=${5-} NAME=${6-} EMAIL=${7-}
repository_at
TOP=$(git rev-parse --show-toplevel)
MAIN=$(git worktree list --porcelain | sed -n '1s/^worktree //p')
named() { case "$1" in ''|-*) return 1;; esac; git check-ref-format --branch "$1" >/dev/null 2>&1; }
# The worktree at path A as REAL; exit 3 when the repository lists none there.
listed() {
  REAL=$(cd -- "$A" 2>/dev/null && pwd -P) || { echo "no such worktree" >&2; exit 3; }
  git worktree list --porcelain | grep -qxF "worktree $REAL" || git worktree list --porcelain | grep -qxF "worktree $A" || { echo "no such worktree" >&2; exit 3; }
}
# What the worktree in folder $1 holds, against the refs in BASE.
about() {
  [ -d "$1" ] || return 0
  S=$(git -C "$1" status --porcelain 2>/dev/null || true)
  if [ -z "$S" ]; then N=0; else N=$(printf '%s\n' "$S" | wc -l | tr -d ' '); fi
  AHEAD=
  # BASE is a list of refs, split into its words on purpose: no ref holds a space.
  [ -z "$BASE" ] || AHEAD=$(git -C "$1" rev-list --count HEAD --not $BASE 2>/dev/null || true)
  LOOSE=0
  git -C "$1" symbolic-ref -q HEAD >/dev/null 2>&1 || LOOSE=$(git -C "$1" rev-list --count HEAD --not --branches --remotes --tags 2>/dev/null || echo 0)
  AT=$(git -C "$1" log -1 --format=%ct 2>/dev/null || true)
  printf 'about\t%s\t%s\t%s\t%s\t%s\n' "$1" "$N" "$AHEAD" "$LOOSE" "$AT"
  [ -z "$S" ] || printf '%s\n' "$S" | head -n 20 | while IFS= read -r L; do printf 'file\t%s\t%s\n' "$1" "$L"; done
}
# Every program's working folder. Not the engine's own reading: its scripts (this one, and one measuring a worktree)
# run git and du from inside each worktree they read, which is no one working there. Those are the git and du that
# descend from the engine, which started this script, and any that ended before the programs' parents were listed.
runs() {
  LSOF=$(command -v lsof 2>/dev/null || true)
  [ -n "$LSOF" ] || LSOF=/usr/sbin/lsof
  [ -x "$LSOF" ] || return 0
  { (cd / && "$LSOF" -a -d cwd -Fpcn 2>/dev/null || true); ps -axo pid=,ppid= 2>/dev/null | awk '{ print "P", $1, $2 }'; } | awk -v engine="$PPID" '
    $1 == "P" && NF == 3 { parent[$2 + 0] = $3 + 0; next }
    /^p/ { pid = substr($0, 2) + 0; next }
    /^c/ { c = substr($0, 2); next }
    /^n\/./ { n += 1; pids[n] = pid; commands[n] = c; folders[n] = substr($0, 2) }
    END {
      for (i = 1; i <= n; i++) {
        own = 0
        if (commands[i] == "git" || commands[i] == "du") {
          own = !(pids[i] in parent)
          for (at = pids[i]; !own && at > 1; at = (at in parent) ? parent[at] : 0) own = (at == engine + 0)
        }
        if (!own) printf "runs\t%s\t%s\n", commands[i], folders[i]
      }
    }'
}
case "$OP" in
  list) ;;
  add)
    named "$A" || { echo "not a branch's name" >&2; exit 85; }
    DIR="$MAIN.worktrees/$(printf '%s' "$A" | tr '/' '-')"
    [ ! -e "$DIR" ] || { echo "the folder is taken" >&2; exit 80; }
    mkdir -p "$MAIN.worktrees"
    if git show-ref -q --verify "refs/heads/$A"; then
      OUT=$(git worktree add -q "$DIR" "$A" 2>&1) || { case "$OUT" in *"already checked out"*|*"already used by worktree"*) exit 81;; esac; printf '%s\n' "$OUT" >&2; exit 1; }
    else
      if named "$B" && git show-ref -q --verify "refs/heads/$B"; then R=$B
      elif named "$B" && git show-ref -q --verify "refs/remotes/origin/$B"; then R=origin/$B
      else echo "no such branch" >&2; exit 3; fi
      OUT=$(git worktree add -q --no-track -b "$A" "$DIR" "$R" 2>&1) || { printf '%s\n' "$OUT" >&2; exit 1; }
    fi;;
  remove)
    if [ ! -e "$A" ] && git worktree list --porcelain | grep -qxF "worktree $A"; then
      git worktree prune >/dev/null 2>&1 || true
    else
      listed
      [ "$REAL" != "$(cd -- "$MAIN" && pwd -P)" ] || { echo "the main one" >&2; exit 86; }
      [ "$REAL" != "$(cd -- "$TOP" && pwd -P)" ] || { echo "the agent's own" >&2; exit 86; }
      FORCE=
      if [ -n "$(git -C "$REAL" status --porcelain 2>/dev/null | head -n 1)" ]; then
        case "$B" in
          commit)
            git -C "$REAL" symbolic-ref -q HEAD >/dev/null 2>&1 || { echo "on no branch" >&2; exit 86; }
            unset GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL
            git -C "$REAL" add -A
            if [ -n "$(git -C "$REAL" config user.email 2>/dev/null || true)" ]; then git -C "$REAL" commit -q -F - >&2 || exit 79
            else git -C "$REAL" -c user.name="$NAME" -c user.email="$EMAIL" commit -q -F - >&2 || exit 79; fi;;
          discard) FORCE=--force;;
          *) echo "something isn't committed" >&2; exit 83;;
        esac
      fi
      OUT=$(git worktree remove $FORCE "$REAL" 2>&1) || { printf '%s\n' "$OUT" >&2; exit 1; }
      git worktree prune >/dev/null 2>&1 || true
    fi;;
  size)
    listed
    (du -sk -- "$REAL" 2>/dev/null || true) | awk 'NR == 1 { print $1 }'
    exit 0;;
  *) echo "no such operation" >&2; exit 2;;
esac
printf 'here\t%s\n' "$TOP"
git worktree list --porcelain
default_branch
BASE=
if [ -n "$DEF" ]; then for R in "refs/heads/$DEF" "refs/remotes/origin/$DEF"; do
  if git show-ref -q --verify "$R"; then BASE="$BASE $R"; fi
done; fi
# Each worktree is read beside the others, so a list of many answers in the time of its slowest.
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
git worktree list --porcelain | sed -n 's/^worktree //p' > "$T/list"
I=0
while IFS= read -r W; do
  I=$((I + 1))
  about "$W" > "$T/about.$I" 2>/dev/null &
done < "$T/list"
runs > "$T/runs" 2>/dev/null &
wait
cat "$T"/about.* "$T/runs" 2>/dev/null || true
