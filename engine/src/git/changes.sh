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
plain() { case "$1" in ''|-*|*[[:space:]*?[\\~^:]*) return 1;; esac; }
set --
for B in "$BASE" "$PRBASE" "${STARTED#branch:}" "$DEF" "$BRANCH"; do
  if plain "$B"; then set -- "$@" "refs/heads/$B" "refs/remotes/origin/$B"; fi
done
REFS=
[ $# = 0 ] || REFS=$(git for-each-ref --format='%(refname)%09%(upstream)' "$@" 2>/dev/null || true)
has_ref() { case "$NL$REFS" in *"$NL$1$TAB"*) return 0;; esac; return 1; }
has_branch() { plain "$1" && { has_ref "refs/remotes/origin/$1" || has_ref "refs/heads/$1"; }; }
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
other() {
  f=$1; shift
  git -c core.quotepath=off diff --no-index --no-color --no-ext-diff --no-textconv "$@" -- /dev/null "$f"
}
counted() {
  set --
  while IFS= read -r f; do set -- "$@" "$f"; done
  [ $# = 0 ] ||
    git --literal-pathspecs grep --no-index --no-color --no-full-name -I -c -z -e '' -- "$@" | tr '\0' "$TAB" || true
}
picked() {
  magic=$1; set --
  while IFS= read -r f; do set -- "$@" ":($magic)$f"; done
  shown -U3 -- "$@"
}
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
