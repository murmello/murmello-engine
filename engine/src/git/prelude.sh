# Shared by every git script: what a repository argument may be, and the repository's default branch.
# Arguments always start with the agent's folder (WS) and the repository's path in it (P, `.` for the folder itself).
export GIT_OPTIONAL_LOCKS=0
# A repository folder in the agent's folder, by its path; exit 2 for anything else. Its top folder is left in TOP.
repository_at() {
  WSREAL=$(cd "$WS" && pwd -P)
  if [ "$P" = . ]; then repo=$WS; else
    case "/$P/" in */../*|*/./*|*//*) echo "not a path in the folder" >&2; exit 2;; esac
    repo="$WS/$P"
  fi
  real=$(cd -- "$repo" 2>/dev/null && pwd -P) || { echo "no such folder" >&2; exit 2; }
  case "$real/" in "$WSREAL/"*) ;; *) echo "not a path in the folder" >&2; exit 2;; esac
  # The folder itself may be inside a repository (an agent working in a subfolder): git finds it from there.
  if [ "$P" = . ]; then
    TOP=$(git -C "$repo" rev-parse --show-toplevel 2>/dev/null) || { echo "not a repository" >&2; exit 2; }
  else [ -e "$repo/.git" ] || { echo "not a repository" >&2; exit 2; }; TOP=$real; fi
  cd "$repo"
}
# The repository's default branch in DEF: what origin's HEAD names, else the first of main, master and trunk it has,
# here or on origin; empty when none.
default_branch() {
  DEF=$(git symbolic-ref -q --short refs/remotes/origin/HEAD 2>/dev/null || true); DEF=${DEF#origin/}
  if [ -z "$DEF" ]; then for B in main master trunk; do
    if git show-ref -q --verify "refs/heads/$B" || git show-ref -q --verify "refs/remotes/origin/$B"; then DEF=$B; break; fi
  done; fi
}
# The branches after the default's line: each ref with its upstream (as `origin/main`) and how far it is ahead of and
# behind it (`ahead 1, behind 2`, `gone`, or nothing), latest first.
branch_listing() {
  printf 'current\t%s\n' "$(git symbolic-ref --short -q HEAD 2>/dev/null || true)"
  printf 'default\t%s\n' "$DEF"
  printf 'refs\n'
  git for-each-ref --sort=-committerdate --format='%(refname)%09%(upstream:short)%09%(upstream:track,nobracket)' refs/heads refs/remotes/origin 2>/dev/null | head -n 1000
}
