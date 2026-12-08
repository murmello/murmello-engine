# Everything staged and committed with the message on stdin, as NAME and EMAIL when the repository names no one; prints
# the commit. Exit 78: nothing to commit; 79: git refused (a hook, a conflict). Arguments: folder path name email.
WS=$1 P=$2 NAME=$3 EMAIL=$4
unset GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL
repository_at
git add -A
if git diff --cached --quiet 2>/dev/null; then exit 78; fi
if [ -n "$(git config user.email 2>/dev/null || true)" ]; then git commit -q -F - >&2 || exit 79
else git -c user.name="$NAME" -c user.email="$EMAIL" commit -q -F - >&2 || exit 79; fi
git rev-parse HEAD
