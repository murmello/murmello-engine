export GIT_OPTIONAL_LOCKS=0
repository_at() {
  WSREAL=$(cd "$WS" && pwd -P)
  if [ "$P" = . ]; then repo=$WS; else
    case "/$P/" in */../*|*/./*|*//*) echo "not a path in the folder" >&2; exit 2;; esac
    repo="$WS/$P"
  fi
  real=$(cd -- "$repo" 2>/dev/null && pwd -P) || { echo "no such folder" >&2; exit 2; }
  case "$real/" in "$WSREAL/"*) ;; *) echo "not a path in the folder" >&2; exit 2;; esac
  if [ "$P" = . ]; then
    TOP=$(git -C "$repo" rev-parse --show-toplevel 2>/dev/null) || { echo "not a repository" >&2; exit 2; }
  else [ -e "$repo/.git" ] || { echo "not a repository" >&2; exit 2; }; TOP=$real; fi
  cd "$repo"
}
default_branch() {
  DEF=$(git symbolic-ref -q --short refs/remotes/origin/HEAD 2>/dev/null || true); DEF=${DEF#origin/}
  if [ -z "$DEF" ]; then for B in main master trunk; do
    if git show-ref -q --verify "refs/heads/$B" || git show-ref -q --verify "refs/remotes/origin/$B"; then DEF=$B; break; fi
  done; fi
}
branch_listing() {
  printf 'current\t%s\n' "$(git symbolic-ref --short -q HEAD 2>/dev/null || true)"
  printf 'default\t%s\n' "$DEF"
  printf 'refs\n'
  git for-each-ref --sort=-committerdate --format='%(refname)%09%(upstream:short)%09%(upstream:track,nobracket)' refs/heads refs/remotes/origin 2>/dev/null | head -n 1000
}
