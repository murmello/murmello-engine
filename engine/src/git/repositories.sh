# The repositories in the agent's folder (caches aside), one line each: path, branch, 1 if it has uncommitted changes,
# its origin's URL, and how far it is ahead of and behind origin's copy of its branch as last fetched. A folder that is
# inside a repository has that repository as `.`. Argument: folder.
WS=$1
cd "$WS"
{ if [ ! -e .git ] && git rev-parse --show-toplevel >/dev/null 2>&1; then printf './.git\n'; fi
  find . -mindepth 1 -maxdepth 8 \( -name node_modules -o -name .venv -o -name __pycache__ -o -name .cache -o -name dist -o -name target -o -name .next -o -name .turbo -o -name .pytest_cache -o -name .mypy_cache -o -name .ruff_cache -o -name .gradle \) -prune -o -name .git -print -prune 2>/dev/null; } | sort | while IFS= read -r found; do
  d=${found%/.git}; d=${d#./}
  case "$d" in .git|'') d=.;; esac
  case "$d" in *"$(printf '\t')"*) continue;; esac
  branch=$(git -C "$d" symbolic-ref --short -q HEAD 2>/dev/null || true)
  dirty=0
  if [ -n "$(git -C "$d" status --porcelain 2>/dev/null | head -n 1)" ]; then dirty=1; fi
  origin=$(git -C "$d" config --get remote.origin.url 2>/dev/null || true)
  ahead=; behind=
  if [ -n "$branch" ] && [ -n "$origin" ]; then
    if git -C "$d" rev-parse -q --verify "refs/remotes/origin/$branch" >/dev/null 2>&1; then
      counts=$(git -C "$d" rev-list --left-right --count "refs/remotes/origin/$branch...HEAD" 2>/dev/null || true)
      behind=$(printf '%s' "$counts" | cut -f1); ahead=$(printf '%s' "$counts" | cut -f2)
    else
      ahead=$(git -C "$d" rev-list --count HEAD --not --remotes=origin 2>/dev/null || true); behind=0
    fi
  fi
  printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$d" "$branch" "$dirty" "$origin" "$ahead" "$behind"
done
