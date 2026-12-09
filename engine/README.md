# The Murmello engine

The engine is a program of its own. One runs per person on a computer: it starts the coding agents, keeps their
conversations, terminals and files, and serves the API declared in `contract/` on loopback. The desktop app and the
command line are its clients. It is installed, run and updated without the app, on macOS and Linux.

The engine side of this repository is `engine/` (the program, in Rust), `drivers/` (one driver per coding agent, on
Node), `cli/` (the command line) and `contract/` (the API). None of it reads from `desktop/` or `client/`.

## Install

A release is a folder, or an address on the web, that holds `release.json`, the archives it names and `install.sh`.
Build one from this repository, for the kind of computer you are on:

```sh
npm ci
node engine/release/package.mjs          # into engine/release/dist; a folder as its argument names another
```

Install it, for yourself:

```sh
sh engine/release/dist/install.sh engine/release/dist
```

or, from an address that serves the same files (`MURMELLO_RELEASES` names it when no argument does):

```sh
curl -fsSL <address>/install.sh | sh -s -- <address>
```

The installer checks the archive against the list's checksum and puts everything under your own folders. The engine
drives its coding agents with Node.js 22 or later, found on your `PATH`; operating the engine needs nothing else.

## Run and operate

`murmello engine <command>` is the engine's own program, and needs no Node:

| Command                                     | What it does                                                            |
| ------------------------------------------- | ----------------------------------------------------------------------- |
| `murmello engine start`                     | Starts it in the background; says where it runs when it already does.   |
| `murmello engine stop`                      | Stops it.                                                               |
| `murmello engine restart [--if-running]`    | Stops it and starts it again, on the release installed now.             |
| `murmello engine status [--json]`           | Whether it runs, its version and contract, its data folder and its log. |
| `murmello engine update [--from <release>]` | Installs a newer release in its place and restarts a running engine.    |
| `murmello engine autostart [on\|off]`       | Whether it starts when you log in. Off until you say so.                |
| `murmello engine contract [--conversation]` | Prints the API it speaks: `openapi.json`, or a conversation's frames.   |
| `murmello engine run`                       | Runs it in the foreground until it is told to stop.                     |
| `murmello engine version`                   | Its version and the contract it speaks.                                 |

Exit codes: 0 done, 1 it didn't happen, 2 the command was wrong, 3 no engine runs (`status`).

Stopping or restarting the engine ends nothing its agents run. Each agent's conversation host and each terminal's
holder is a process of its own, which the next engine finds again on its socket.

Nobody supervises the engine. `start` is safe to call at any time, so whoever needs an engine starts it: you, an app
on this computer, an app on another one over SSH. `autostart on` writes one file that runs `murmello engine start` at
your next login (a launchd agent in `~/Library/LaunchAgents` on macOS, a systemd user unit in `~/.config/systemd/user`
on Linux), and `autostart off` removes it; nothing else is asked of the system. An engine that ends unexpectedly is
started again by the next client that needs it, not by the system.

Any other `murmello` command (`ls`, `new`, `send` …) is the command line's, in [cli/README.md](../cli/README.md): the
same program hands over to it.

## Update

```sh
murmello engine update --from <release>
```

runs that release's `install.sh`: the same step as the first install. It puts the new release beside the old one,
moves the links to it, and restarts a running engine onto it, so agents' sessions and terminals run on. A release no
process runs from any more is removed. Without `--from` it looks where `MURMELLO_RELEASES` says, else at the address
the installed release came from; a release installed from a folder remembers no address.

The engine's version is its own, apart from any app's. It states the contract it speaks (`<generation>.<revision>`, in
`GET /v1/engine`, in `engine.json` and in `status`), and each client checks it before using the engine: within a
generation the API only grows, so an engine fits a client built on the same generation at the same revision or an
earlier one. A client says so in words when the engine is too old or too new for it.

## Where things live

Everything is under `~/.murmello` (`MURMELLO_HOME` names another folder):

| Path                                   | What it holds                                                              |
| -------------------------------------- | -------------------------------------------------------------------------- |
| `engine/versions/<version>/`           | A release: `murmello-engine`, `drivers/main.mjs`, `cli/murmello.mjs`.      |
| `engine/current`                       | A link to the release in use.                                              |
| `bin/murmello`                         | The command: a link to that release's program.                             |
| `releases`                             | The address `update` looks at, when the release came from one.             |
| `data/`                                | What a running engine keeps (`MURMELLO_ENGINE_DATA` names another folder). |
| `data/engine.json`, `data/remote.json` | Where it listens, with a token: the owner's, and other computers'.         |
| `data/engine.log`                      | Its log; past 8 MiB it is put aside as `engine.log.1` at the next start.   |
| `data/engine.lock`                     | Held while it runs: one engine per data folder.                            |

`~/.local/bin/murmello` is a link to the command, so it is on `PATH` (`MURMELLO_BIN` names another folder; empty,
none is made). The sockets of hosts and holders are in the temporary folder of the session that first started the
engine; `data/sockets` remembers which.

## Remove

```sh
murmello engine stop
murmello engine autostart off
rm -rf ~/.murmello/engine ~/.murmello/bin ~/.murmello/releases ~/.local/bin/murmello
```

`~/.murmello/data` is left: it holds the agents and their conversations. Sessions and terminals still running are not
stopped by this; end the agents first to stop them.

## From the sources

```sh
npm run build -w drivers
(cd engine && cargo build)
MURMELLO_ENGINE_DATA=/some/folder engine/target/debug/murmello-engine engine start
```

A build run from the repository finds the drivers and the command line in the repository's own builds. Give it a data
folder of its own and it runs beside an installed engine without touching it; the desktop app run from the sources
does so.

| Variable                           | What it sets                                                                            |
| ---------------------------------- | --------------------------------------------------------------------------------------- |
| `MURMELLO_HOME`                    | The engine's folder, in place of `~/.murmello`.                                         |
| `MURMELLO_ENGINE_DATA`             | Its data folder, in place of `data` in that folder.                                     |
| `MURMELLO_ENGINE_PORT`             | The loopback port it listens on, in place of one the system picks.                      |
| `MURMELLO_REMOTE`                  | The level other computers get when none is kept yet (`off`, `view`, `control`, `full`). |
| `MURMELLO_RELEASES`                | Where `update` and `install.sh` look for a release.                                     |
| `MURMELLO_NODE`                    | The Node.js that runs the drivers and the command line.                                 |
| `MURMELLO_DRIVERS`, `MURMELLO_CLI` | The drivers' program and the command line's, in place of the ones beside the engine.    |
