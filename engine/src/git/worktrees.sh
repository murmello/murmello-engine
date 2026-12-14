WS=$1 P=$2 OP=$3 A=${4-} B=${5-} NAME=${6-} EMAIL=${7-}
repository_at
TOP=$(git rev-parse --show-toplevel)
MAIN=$(git worktree list --porcelain | sed -n '1s/^worktree //p')
named() { case "$1" in ''|-*) return 1;; esac; git check-ref-format --branch "$1" >/dev/null 2>&1; }
listed() {
  REAL=$(cd -- "$A" 2>/dev/null && pwd -P) || { echo "no such worktree" >&2; exit 3; }
  git worktree list --porcelain | grep -qxF "worktree $REAL" || git worktree list --porcelain | grep -qxF "worktree $A" || { echo "no such worktree" >&2; exit 3; }
}
about() {
  [ -d "$1" ] || return 0
  S=$(git -C "$1" status --porcelain 2>/dev/null || true)
  if [ -z "$S" ]; then N=0; else N=$(printf '%s\n' "$S" | wc -l | tr -d ' '); fi
  AHEAD=
  [ -z "$BASE" ] || AHEAD=$(git -C "$1" rev-list --count HEAD --not $BASE 2>/dev/null || true)
  LOOSE=0
  git -C "$1" symbolic-ref -q HEAD >/dev/null 2>&1 || LOOSE=$(git -C "$1" rev-list --count HEAD --not --branches --remotes --tags 2>/dev/null || echo 0)
  AT=$(git -C "$1" log -1 --format=%ct 2>/dev/null || true)
  printf 'about\t%s\t%s\t%s\t%s\t%s\n' "$1" "$N" "$AHEAD" "$LOOSE" "$AT"
  [ -z "$S" ] || printf '%s\n' "$S" | head -n 20 | while IFS= read -r L; do printf 'file\t%s\t%s\n' "$1" "$L"; done
}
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
