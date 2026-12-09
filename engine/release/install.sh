#!/bin/sh
# Installs Murmello's engine for the person who runs this, or puts a newer release in its place:
#
#   sh install.sh <release>
#
# <release> is a folder, or an address on the web, that holds release.json and the archives it names (what
# package.mjs makes); MURMELLO_RELEASES names it when no argument does. No app is needed, and nothing is put outside
# the person's own folders:
#
#   ~/.murmello/engine/versions/<version>/   the release: the engine's program, the drivers, the command line
#   ~/.murmello/engine/current               a link to the release in use
#   ~/.murmello/bin/murmello                 the command: a link to that release's program
#   ~/.local/bin/murmello                    a link to the command, so it is on PATH
#
# MURMELLO_HOME moves ~/.murmello. MURMELLO_BIN moves the folder on PATH; empty, no link is made there. An engine
# that is running is restarted onto the new release (murmello engine restart): its agents' sessions and terminals
# run on. A release no process runs from any more is removed.
set -eu

say() { printf '%s\n' "$*"; }
fail() { say "murmello: $*" >&2; exit 1; }

releases=${1:-${MURMELLO_RELEASES:-}}
[ -n "$releases" ] || fail "no release is named: give a folder or an address, or set MURMELLO_RELEASES"
releases=${releases%/}
home=${MURMELLO_HOME:-$HOME/.murmello}
bin=${MURMELLO_BIN-$HOME/.local/bin}

case "$(uname -s)" in
  Darwin) os=darwin ;;
  Linux) os=linux ;;
  *) fail "the engine runs on macOS and Linux" ;;
esac
case "$(uname -m)" in
  arm64 | aarch64) arch=arm64 ;;
  x86_64 | amd64) arch=x64 ;;
  *) fail "there is no build for $(uname -m)" ;;
esac
target="$os-$arch"

case "$releases" in
  http://* | https://*)
    command -v curl >/dev/null 2>&1 || fail "fetching a release needs curl"
    fetch() { curl -fsSL --retry 2 --connect-timeout 10 -o "$2" "$releases/$1"; }
    ;;
  *)
    [ -d "$releases" ] || fail "there is no release at $releases"
    fetch() { cp "$releases/$1" "$2"; }
    ;;
esac
sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

tmp=$(mktemp -d)
staged=
trap 'rm -rf "$tmp" ${staged:+"$staged"}' EXIT

fetch release.json "$tmp/release.json" 2>/dev/null || fail "there is no release at $releases"
# Read without a JSON tool: with its spaces gone, the list is flat enough for sed.
flat=$(tr -d '\n\r\t ' < "$tmp/release.json")
version=$(printf '%s' "$flat" | sed -n 's/.*"version":"\([^"]*\)".*/\1/p')
entry=$(printf '%s' "$flat" | sed -n "s/.*\"$target\":{\([^}]*\)}.*/\1/p")
file=$(printf '%s' "$entry" | sed -n 's/.*"file":"\([^"]*\)".*/\1/p')
want=$(printf '%s' "$entry" | sed -n 's/.*"sha256":"\([^"]*\)".*/\1/p')
[ -n "$version" ] || fail "$releases/release.json is not a release's list"
[ -n "$file" ] && [ -n "$want" ] || fail "release $version has no build for $target"
# Both become file names here: nothing but what a name holds, and no name that starts with a dot.
case "$version$file" in *[!A-Za-z0-9._+-]*) fail "release.json names something that is not a file's name" ;; esac
case "$version" in .*) fail "release.json names something that is not a version" ;; esac
case "$file" in .*) fail "release.json names something that is not a file's name" ;; esac

fetch "$file" "$tmp/$file" || fail "$file could not be fetched from $releases"
[ "$(sha256 "$tmp/$file")" = "$want" ] || fail "$file is damaged (its checksum is not the list's); try again"

mkdir -p "$home/engine/versions" "$home/bin"
# With its links followed, as the processes that run from a release name it (the engine names its own files so).
home=$(cd "$home" && pwd -P)
versions="$home/engine/versions"
# Unpacked beside where it goes, checked to run, then moved in whole: never a half-written release.
staged="$versions/.$version.$$"
mkdir "$staged"
tar -xzf "$tmp/$file" -C "$staged"
"$staged/murmello-engine" --version >/dev/null 2>&1 || fail "this release's engine does not run on this computer"
if [ -d "$versions/$version" ]; then
  # The same version again, built anew: what still runs from the old files keeps them until it ends.
  mv "$versions/$version" "$versions/.$version.old.$$"
  mv "$staged" "$versions/$version"
  rm -rf "$versions/.$version.old.$$"
else
  mv "$staged" "$versions/$version"
fi
staged=
ln -sfn "versions/$version" "$home/engine/current"
ln -sfn ../engine/current/murmello-engine "$home/bin/murmello"

if [ -n "$bin" ]; then
  mkdir -p "$bin"
  if [ -L "$bin/murmello" ] || [ ! -e "$bin/murmello" ]; then
    ln -sfn "$home/bin/murmello" "$bin/murmello"
  else
    say "$bin/murmello is another program, and was left as it is. This engine's command is $home/bin/murmello."
  fi
fi
# An address on the web stays where it is, so murmello engine update looks there again; a folder is a one-time source.
case "$releases" in http://* | https://*) printf '%s\n' "$releases" > "$home/releases" ;; esac

say "Murmello's engine $version is installed in $home."
"$home/bin/murmello" engine restart --if-running || fail "the running engine could not be restarted onto $version"

# A release that nothing runs from any more is removed: an agent's host started before this one keeps its own.
running=$(ps ax -o args= 2>/dev/null || true)
for old in "$versions"/*; do
  [ -d "$old" ] || continue
  [ "$old" = "$versions/$version" ] && continue
  case "$running" in *"$old/"*) ;; *) rm -rf "$old" ;; esac
done

if [ -n "$bin" ]; then
  case ":$PATH:" in *":$bin:"*) ;; *) say "Add $bin to your PATH to call it as murmello." ;; esac
fi
command -v node >/dev/null 2>&1 || say "Its coding sessions run on Node.js 22 or later, which is not on this PATH."
say "murmello engine start starts it; murmello help says what it does."
