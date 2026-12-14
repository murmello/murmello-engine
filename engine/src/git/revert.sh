WS=$1 P=$2 MODE=$3 FROM=$4; shift 4
case "$FROM" in HEAD) ;; *[!0-9a-f]*|'') echo "not a file" >&2; exit 2;; esac
repository_at
for F in "$@"; do
  case "$F" in ''|/*|-*) echo "not a file" >&2; exit 2;; esac
  case "/$F/" in */../*|*/./*|*//*|*/.git/*) echo "not a file" >&2; exit 2;; esac
done
if [ "$MODE" = patch ]; then git apply -R --whitespace=nowarn - 2>/dev/null || exit 75; exit 0; fi
HASHEAD=0; git rev-parse -q --verify HEAD >/dev/null 2>&1 && HASHEAD=1
for F in "$@"; do
  if [ "$HASHEAD" = 1 ] && git cat-file -e "$FROM:$F" 2>/dev/null; then
    git checkout -q "$FROM" -- "$F"
  elif git ls-files --error-unmatch -- "$F" >/dev/null 2>&1; then
    git rm -q --cached -f -- "$F"; rm -f -- "$F"
  elif [ -f "$F" ] || [ -L "$F" ]; then
    rm -f -- "$F"
  fi
done
