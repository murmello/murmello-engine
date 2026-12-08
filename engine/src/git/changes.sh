# What the Changes panel shows. The repository's branch, commit and default branch; the base compared with (BASE, else
# the usual one; origin's copy of it when there is one, so a branch that is the base itself shows what isn't pushed) and
# where the branch left it; the usual base and why it is; whether the branch has a copy on origin; whether anything
# isn't committed; the branch's commits since it left the base, newest first.
# Then a line that is MODE, and the changes: one commit's alone (COMMIT), or a run of them from SINCE, its oldest, to
# COMMIT as one; else with ONLY uncommitted what isn't committed yet; else with ONLY turn what differs between two trees
# (FROM_TREE and TO_TREE, read from the object store OBJECTS with ALTERNATES beside it; nothing when none are given);
# else everything since the branch left the base, committed or not. Files git doesn't know yet come last, each as a
# diff from nothing. With WHITESPACE hide, a change that is only of whitespace is left out; those files stay whole.
# MODE diff: git's diff, at most LIMIT bytes of it, with a last line `whole` when that is all of it.
# MODE listed, for a diff that isn't whole: first every file that changed, as `git diff --raw --numstat -z` says them
# (how each changed, then its counts of lines; a file git doesn't know as the numstat of a diff from nothing), and one
# NUL more; then the diff as MODE diff has it, but in two rounds, so that the large files take the room of no small
# one: the files where at most FIRST lines changed, then those where at most MOST did. One where more did is left out.
# MODE stat: the files' line counts only.
# Exit 3: no such base branch; 4: no such commit, or SINCE not before COMMIT. Arguments: folder path base commit mode
# limit since only prhead prbase started from_tree to_tree objects alternates whitespace first most.
WS=$1 P=$2 BASE=$3 COMMIT=$4 MODE=$5 LIMIT=$6 SINCE=$7 ONLY=$8 PRHEAD=$9 PRBASE=${10} STARTED=${11}
FROM_TREE=${12} TO_TREE=${13} OBJECTS=${14} ALTERNATES=${15} WHITESPACE=${16} FIRST=${17} MOST=${18}
EMPTY=4b825dc642cb6eb9a060e54bf8d69288fbee4904
repository_at
TIP=$(git rev-parse -q --verify HEAD 2>/dev/null || true)
HAS=0; [ -z "$TIP" ] || HAS=1
default_branch
BRANCH=$(git symbolic-ref --short -q HEAD 2>/dev/null || true)
NL='
'
TAB=$(printf '\t')
# A name that could be a branch's: nothing git would read as an option or as a pattern.
plain() { case "$1" in ''|-*|*[[:space:]*?[\\~^:]*) return 1;; esac; }
# Every branch that may be compared with, and the one the repository is on, asked of git once: each ref there is, here
# or on origin, with the ref it follows.
set --
for B in "$BASE" "$PRBASE" "${STARTED#branch:}" "$DEF" "$BRANCH"; do
  if plain "$B"; then set -- "$@" "refs/heads/$B" "refs/remotes/origin/$B"; fi
done
REFS=
[ $# = 0 ] || REFS=$(git for-each-ref --format='%(refname)%09%(upstream)' "$@" 2>/dev/null || true)
has_ref() { case "$NL$REFS" in *"$NL$1$TAB"*) return 0;; esac; return 1; }
# Whether the repository still has a branch of that name, its own or origin's.
has_branch() { plain "$1" && { has_ref "refs/remotes/origin/$1" || has_ref "refs/heads/$1"; }; }
# The base compared with when none is asked (USUAL) and why (WHY): the branch the work will land in, the first of these
# that names a branch the repository still has. The base of the open pull request of the branch it is on (PRBASE, known
# for the branch PRHEAD); the branch the agent's worktree started from (STARTED: `branch:` and its name, or `default`
# for the default branch); the default branch.
usual_base() {
  USUAL= WHY=default
  if [ -n "$BRANCH" ] && [ "$PRHEAD" = "$BRANCH" ] && has_branch "$PRBASE"; then
    USUAL=$PRBASE WHY=pull-request; return 0
  fi
  case "$STARTED" in
    branch:*) if has_branch "${STARTED#branch:}"; then USUAL=${STARTED#branch:} WHY=worktree; return 0; fi;;
    default) if has_branch "$DEF"; then USUAL=$DEF WHY=worktree; return 0; fi;;
  esac
  if has_branch "$DEF"; then USUAL=$DEF; fi
}
usual_base
[ -n "$BASE" ] || BASE=$USUAL
REF=
if [ -n "$BASE" ]; then
  has_branch "$BASE" || { echo "no such branch" >&2; exit 3; }
  REF="refs/heads/$BASE"
  if has_ref "refs/remotes/origin/$BASE"; then REF="refs/remotes/origin/$BASE"; fi
fi
# A pull request is of a branch origin has: one that follows a branch there, or has its name there.
PUSHED=0
if [ -n "$BRANCH" ]; then
  case "$NL$REFS" in *"${NL}refs/heads/$BRANCH${TAB}refs/remotes/"*) PUSHED=1;; esac
  if has_ref "refs/remotes/origin/$BRANCH"; then PUSHED=1; fi
fi
MB=
if [ -n "$REF" ] && [ "$HAS" = 1 ]; then MB=$(git merge-base "$REF" HEAD 2>/dev/null || true); fi
SHOW= PARENT=
if [ -n "$COMMIT" ]; then
  case "$COMMIT" in *[!0-9a-f]*) echo "no such commit" >&2; exit 4;; esac
  SHOW=$(git rev-parse -q --verify "$COMMIT^{commit}" 2>/dev/null) || { echo "no such commit" >&2; exit 4; }
  OLDEST=$SHOW
  if [ -n "$SINCE" ]; then
    case "$SINCE" in *[!0-9a-f]*) echo "no such commit" >&2; exit 4;; esac
    OLDEST=$(git rev-parse -q --verify "$SINCE^{commit}" 2>/dev/null) || { echo "no such commit" >&2; exit 4; }
    git merge-base --is-ancestor "$OLDEST" "$SHOW" 2>/dev/null || { echo "no such commit" >&2; exit 4; }
  fi
  PARENT=$(git rev-parse -q --verify "$OLDEST^" 2>/dev/null || echo $EMPTY)
fi
if [ "$ONLY" = uncommitted ]; then
  if [ "$HAS" = 1 ]; then FROM=HEAD; else FROM=$EMPTY; fi
elif [ -n "$MB" ]; then FROM=$MB; elif [ "$HAS" = 1 ]; then FROM=HEAD; else FROM=$EMPTY; fi
printf 'branch\t%s\n' "$BRANCH"
printf 'head\t%s\n' "$TIP"
printf 'default\t%s\n' "$DEF"
printf 'base\t%s\n' "$BASE"
printf 'usual\t%s\n' "$USUAL"
printf 'why\t%s\n' "$WHY"
printf 'pushed\t%s\n' "$PUSHED"
printf 'top\t%s\n' "$TOP"
printf 'mergebase\t%s\n' "$MB"
printf 'commit\t%s\n' "$SHOW"
if [ -n "$(git status --porcelain 2>/dev/null | head -n 1)" ]; then printf 'uncommitted\t1\n'; else printf 'uncommitted\t0\n'; fi
if [ -n "$MB" ]; then git log --no-color --format='commit%x09%H%x1f%h%x1f%an%x1f%at%x1f%s' -n 200 "$MB..HEAD" 2>/dev/null || true; fi
if [ "$WHITESPACE" = hide ]; then W=-w; else W=; fi
# git's diff of what is shown, in the words "$@": what it prints, then `--` and any pathspecs, for some files alone or
# for all but some.
shown() {
  if [ -n "$SHOW" ]; then
    git -c core.quotepath=off diff "$PARENT" "$SHOW" --no-color --no-ext-diff --no-textconv -M $W "$@" || true
  elif [ "$ONLY" != turn ]; then
    git -c core.quotepath=off diff "$FROM" --no-color --no-ext-diff --no-textconv -M $W "$@" || true
  elif [ -n "$FROM_TREE" ] && [ -n "$TO_TREE" ]; then
    GIT_OBJECT_DIRECTORY=$OBJECTS GIT_ALTERNATE_OBJECT_DIRECTORIES=$ALTERNATES \
      git -c core.quotepath=off diff "$FROM_TREE" "$TO_TREE" --no-color --no-ext-diff --no-textconv -M $W "$@" || true
  fi
}
# The files git doesn't know yet that are shown, a path a line: the first 400, but for a link, what is no file, and a
# name git writes between quotes. None where a commit's changes or the turn's are shown. (Inside `$( )` a `case`
# pattern opens with a parenthesis: the sh of macOS takes one that only closes for the end of the `$( )`.)
OTHERS=
if [ -z "$SHOW" ] && [ "$ONLY" != turn ]; then
  OTHERS=$(git -c core.quotepath=off ls-files --others --exclude-standard 2>/dev/null | head -n 400 |
    while IFS= read -r f; do
      case "$f" in ('"'*) continue;; esac
      [ -f "$f" ] && [ ! -L "$f" ] || continue
      printf '%s\n' "$f"
    done)
fi
others() { [ -z "$OTHERS" ] || printf '%s\n' "$OTHERS"; }
# One of them as a diff from nothing, in git's words "$@" after its path. Exit 1 says it differs, as it always does.
other() {
  f=$1; shift
  git -c core.quotepath=off diff --no-index --no-color --no-ext-diff --no-textconv "$@" -- /dev/null "$f"
}
# The lines of each file named on input, as `path<TAB>count`. One `git grep` counts them all: it takes a file for text
# or not as `git diff` does, and says nothing of one that isn't text or is empty.
counted() {
  set --
  while IFS= read -r f; do set -- "$@" "$f"; done
  [ $# = 0 ] ||
    git --literal-pathspecs grep --no-index --no-color --no-full-name -I -c -z -e '' -- "$@" | tr '\0' "$TAB" || true
}
# git's diff of the files named on input, a path a line, each read as the pathspec "$1" says: those alone, or all
# but those.
picked() {
  magic=$1; set --
  while IFS= read -r f; do set -- "$@" ":($magic)$f"; done
  shown -U3 -- "$@"
}
# The diff, the files git knows before those it doesn't. All of it in one round, unless MODE listed found files to keep
# for a second one: those git knows in LARGE, a path a line, with LATER the ones of them the second round takes; those
# it doesn't in OVER, a line each, `later` or `never`, a tab and the path. Once LIMIT is reached the closed pipe ends
# git (exit 141): no more are started, and `whole` is never read.
LARGE= LATER= OVER=
patches() {
  if [ -z "$LARGE" ]; then shown -U3 --; else printf '%s' "$LARGE" | picked top,literal,exclude; fi
  others | while IFS= read -r f; do
    case "$OVER" in *"$TAB$f$NL"*) continue;; esac
    other "$f" || [ $? != 141 ] || break
  done
  [ -z "$LATER" ] || printf '%s' "$LATER" | picked top,literal
  [ -z "$OVER" ] || others | while IFS= read -r f; do
    case "$OVER" in *"${NL}later$TAB$f$NL"*) other "$f" || [ $? != 141 ] || break;; esac
  done
  printf 'whole\n'
}
printf '%s\n' "$MODE"
case "$MODE" in
  stat)
    { shown --numstat --; others | while IFS= read -r f; do other "$f" --numstat || true; done; } | head -c "$LIMIT";;
  listed)
    # git's list goes out as it is printed (on 3), and its records are read here, a line each, for the files where
    # more than FIRST lines changed: each by its path, a renamed one by both its names, which are the two records
    # after its counts. The paths after a `:` record, and those of a renamed file kept in the first round, are passed
    # over, and so is a line whose counts aren't numbers (the rest of a path that holds a newline).
    exec 3>&1
    shown --raw --numstat -z -- | tee /dev/fd/3 | tr '\0' '\n' | {
      skip=0 take=0
      while IFS= read -r L; do
        if [ "$take" -gt 0 ]; then
          take=$((take - 1)); LARGE=$LARGE$L$NL
          [ "$N" -gt "$MOST" ] || LATER=$LATER$L$NL
          continue
        fi
        if [ "$skip" -gt 0 ]; then skip=$((skip - 1)); continue; fi
        case "$L" in
          :*" "[RC]*) skip=2; continue;;
          :*) skip=1; continue;;
          [0-9]*"$TAB"[0-9]*"$TAB"*) A=${L%%"$TAB"*}; L=${L#*"$TAB"}; D=${L%%"$TAB"*}; F=${L#*"$TAB"};;
          -"$TAB"-"$TAB"*) A=0 D=0 F=${L#-"$TAB"-"$TAB"};;
          *) continue;;
        esac
        case "$A$D" in *[!0-9]*) continue;; esac
        N=$((A + D))
        if [ "$N" -le "$FIRST" ]; then [ -n "$F" ] || skip=2
        elif [ -z "$F" ]; then take=2
        else
          LARGE=$LARGE$F$NL
          [ "$N" -gt "$MOST" ] || LATER=$LATER$F$NL
        fi
      done
      # Then the files git doesn't know, each as a record of the list, and which round each is for. One that
      # `git grep` says nothing of has no lines to count: it isn't text, or it is empty.
      COUNTS=$NL$(others | counted)$NL
      OVER=$NL$(others | while IFS= read -r f; do
        case "$COUNTS" in
          (*"$NL$f$TAB"*) N=${COUNTS#*"$NL$f$TAB"}; N=${N%%"$NL"*}; D=0;;
          (*) if [ -s "$f" ]; then N=- D=-; else N=0 D=0; fi;;
        esac
        printf '%s\t%s\t\0/dev/null\0%s\0' "$N" "$D" "$f" >&3
        if [ "$N" = - ] || [ "$N" -le "$FIRST" ]; then :
        elif [ "$N" -le "$MOST" ]; then printf 'later\t%s\n' "$f"
        else printf 'never\t%s\n' "$f"; fi
      done)$NL
      printf '\0'
      patches | head -c "$LIMIT"
    };;
  *) patches | head -c "$LIMIT";;
esac
