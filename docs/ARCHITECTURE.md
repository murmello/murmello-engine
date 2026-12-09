# Architecture

## One engine per computer

Each computer runs one Murmello engine. It is that person's server: it starts the coding agents, keeps their
conversations, terminals and files, and serves the interface. It is a program of its own, installed, run and updated
without any app ([README.md](../README.md)); the desktop app hosts the interface and is one of the engine's clients.
Nothing in this repository needs an account or a server elsewhere.

```text
desktop app ──hosts──▶ interface ──contract API──▶ engine ──driver──▶ coding agent (the person's own install)
```

The dependency runs one way. This repository holds the engine side (`engine/`, `drivers/`, `cli/`, `contract/`), which
knows no app and builds without one. The desktop app is in a repository of its own
([murmello](https://github.com/murmello/murmello)): it holds the contract at the version it was written against, and
reaches the engine only through it.

## The parts

- **engine** runs agents, owns their state and serves the contract API on the local machine.
- **drivers** speak each coding agent's own protocol (its app server, its SDK or its stream), using the agent installed
  and signed in by the person. A driver translates; it never stores or handles the agent's sign-in.
- **contract** declares the API between the apps and the engine, with a conformance suite any engine must pass, the
  contract's own version, what an app asks through the engine's command before it reaches the API
  (`contract/src/command.ts`), and the client that reaches an engine with it (`contract/src/client`).
- **cli** is `murmello` beyond `murmello engine …`: the agents and their conversations from the command line, and as
  an MCP server.
- **The desktop app**, in its own repository, hosts the interface. The interface knows the engine only through the
  contract, which it reaches at the engine's loopback address. The app's shell holds the window and menus, finds the
  engine or starts it through the engine's own command (so closing the window stops no agent), and adds the engine's
  token to the interface's requests on their way out, so the page never holds it.

## The engine by itself

The engine's program is `murmello-engine`, installed as `murmello`. It is the engine (`murmello engine run`), what
operates it (`murmello engine start`, `stop`, `restart`, `status`, `update`, `autostart`), and the door to the command
line: any other command is handed to `cli/`, on Node. The commands that operate it are in the program itself, so they
work wherever the engine does, with no Node and no `PATH` to find one on: over SSH, from a login item.

A release is one archive per kind of computer (the program, the drivers, the command line), listed with its checksum
in `release.json` beside `install.sh` (`engine/release/`). The installer puts a release under `~/.murmello`, each
version in a folder of its own with a link to the one in use, and is the only way a release gets onto a computer:
by hand, by `murmello engine update`, by the packaged app on its own computer and on a machine it reaches over SSH.
An engine keeps its data, its log and what it announces in `~/.murmello/data`, which is its own and no app's.

One engine runs per data folder: it holds a lock there for as long as it runs. Started in the background it is a
process in a session of its own, with a small environment (who the person is, their `PATH` and locale, what
`MURMELLO_*` says); what its agents see comes from the person's own login shell, so an engine is the same whoever
started it. Nobody supervises it. `murmello engine start` does nothing when an engine already runs, so every client
calls it when it finds none, and the login item (`autostart on`) is that same command run once at login.

Stopping, restarting or updating the engine ends nothing its agents run. Each agent's conversation host and each
terminal's holder is a process group of its own, and the next engine finds them again on their sockets. A release
is removed only once no process runs from it.

## Versions

The contract has a version of its own (`contract/src/version.ts`): a generation, which changes only when an app
built for the last one would break, and a revision, which counts what was added since. The API's document says both
as its version, and the engine reads them from the document it was built with. It states them in `GET /v1/engine`,
in `engine.json` and `remote.json`, and in `murmello engine status`.

A client checks before it uses an engine (`engineFit`): the engine is too old when it states no contract, an earlier
generation, or this generation at an earlier revision than the client was built on; too new when it states a later
generation. The command line refuses with those words. The desktop app says them on the machine's card and doesn't
use that engine; one too old it offers to update, with the release the app carries, at the person's word.

## Other machines

The app reaches other machines over the person's own SSH (their keys, their SSH config, a name on their private
network). A machine that doesn't know those keys is signed in to once with the person's password there, which adds a key
of the app's own to it; the app keeps no password. Over SSH the app does what it does on this computer: it asks the
engine installed there what it is and whether it runs (`murmello engine status`), and starts it when it doesn't
(`murmello engine start`), so agents there run on when the app disconnects. Where no engine is installed, it sends the
release the app carries and runs that release's installer there, for a kind of computer the release has a build for. It
then forwards a loopback port here to that engine's, and adds to the interface's requests the token that engine wrote
for other computers (`remote.json`), never its owner's. Nothing listens on a network, and each agent's requests go to
the engine of the machine it runs on.

## Callers and the remote level

Every request carries a bearer token, and each engine answers three callers, no others:

- **The owner**: the token in `engine.json`, used by the app and the CLI on this computer. It may do everything.
- **An agent's driver**: a token the engine makes as it starts the driver, kept only as its hash, bound to that agent.
  It reads its agent and acts as it (`peer`): sending along its board's lines, saying where its session moved, and
  reading the person's terminals beside it.
- **The person's other computers**: the token in `remote.json`, which the app on another computer reads over SSH. It
  may do what this machine's level allows at the moment of each request.

Both files are readable by the person alone and are written anew, with new tokens, each time the engine starts. The
owner's and the remote token are compared in constant time.

The level is one setting per machine (`GET`/`PUT /v1/remote`), kept in the engine's store:

| Level     | What other computers may do                                                                               |
| --------- | --------------------------------------------------------------------------------------------------------- |
| `off`     | Ask only what this engine is and what its level is, so the other computer can say this one is off to it.  |
| `view`    | Read the agents, their conversations, files and changes, and the events. No terminals and no previews.    |
| `control` | Also message, steer, stop and answer agents; write their files and git; use their terminals and previews. |
| `full`    | Also make, start, restart, fork and end agents, and bring up one never started.                           |

Only the owner sets it, so it is set on the machine itself: on its card in the Machines screen, or with
`murmello remote <off|view|control|full>` on a machine with no screen. It starts at `off`. When the app starts the
engine on another machine, it starts it with `MURMELLO_REMOTE=full`, which the engine keeps as its level only when
none was kept before: the person added that machine to use it.

A lowered level applies at once. Each request is judged by the level as it is then, each frame an app sends into a
conversation is judged as it comes, and every connection another computer holds open (a conversation, the events, a
terminal, a port's stream) is closed with 4403 once the level no longer allows what it was opened for. The owner's and
the drivers' connections are untouched. A port's stream needs `terminal`, as a terminal does: its bytes go both ways to
whatever listens on the port.

An engine kept tokens made through the API before it had a remote level. Opening its store now drops every token that
isn't a driver's, so a script or another computer given one of them is refused until it uses `remote.json`, or the
owner's token on the same computer.

## What lives elsewhere

Murmello's hosted services (accounts, cloud machines, sync between a person's devices) are a separate, private codebase.
They build on this one through the same contract; nothing here depends on them.

## Which Claude Code runs

The engine never runs a `claude` the person installed. The drivers hold a copy of Claude Code: Anthropic's Agent SDK
and, in the package beside it, the Claude Code program made for that SDK, released together under one number. The copy
the drivers were built with is the one in use until a newer release is taken. It is signed in as the person is, and
reads the same settings, since Claude Code keeps both in their home folder.

An engine installed by itself comes with the drivers and without that copy: it fetches the newest release as it
first starts, and its agents can start once that release has passed its check.

A newer release is taken only if it still works with the driver. The engine looks for one a couple of minutes after it
starts and every six hours (`update.auto` in the runtimes' list; `PUT /v1/runtimes/{type}/update`), and when asked
(`POST` on the same path; `murmello update`). The driver fetches the release whole from the npm registry into the
engine's data folder (`runtimes/claude-code/<version>/`) and runs its check there (`murmello-driver check`): a
handshake that sends nothing, then one short turn through the driver itself, on the person's sign-in and the cheapest
model, whose every entry must be one the conversation's schema takes. A release that passes is what sessions started
from then on run. One that fails is removed and held (`update.held`, with why): the copy in use stays until a newer
release, a newer Murmello, or the person asking again. A copy stays on disk while an agent's host started with it runs.

## Sandboxed agents

An agent made with `sandbox: true` is confined by its coding agent's own means, where its driver has them (a runtime
lists `sandbox`). For Claude Code: its shell commands run in Claude Code's sandbox with no way to ask out of it, so
they write only in the agent's folder (and a worktree's repository) and reach only the hosts the person's own Claude
Code settings allow; and neither they nor the file tools reach the engine's data folder, which holds the engine's
address and every agent's access to it. These are given as the starting program's settings, which a repository's own
settings files can't loosen. Where the sandbox can't start, the session doesn't open. Tools served to the agent in the
driver's own process (the engine's tools, MCP servers) are not confined by it.

## Worktrees

The engine makes an agent a worktree when the agent is made with one (`worktree` in a new agent): a checkout of its
folder's repository in the engine's data folder, on a branch of its own, kept for as long as the agent is. It starts
with the files git ignores that `.worktreeinclude` names (the environment files, when the repository has no such file)
and with links to the checkout's own folders that Claude Code's settings name (`worktree.symlinkDirectories`, such as
`node_modules`), so one file and one setting serve the engine's worktrees and Claude Code's alike.

An agent can also move into a worktree mid-conversation, with Claude Code's own worktree tools. The engine then takes
that worktree up as where the agent works (`worktree.adopted` on its record): the driver tells it as the session steps
in or out, and again each time a session opens, since a session started from its folder puts itself back in its
worktree. From then on the same routes show where it stands, bring its base in and land its branch. A worktree taken
up is one of a repository in the agent's folder or around it; the session has to be inside that repository to make
one. Before the session steps into an existing worktree the driver asks the engine, so one another agent works in, or
one of an unrelated repository, is refused with the reason. An agent the engine made a worktree for keeps that one and
is refused a second. When the session leaves, the engine lets the worktree go and the agent works in its folder again.

An agent's record also names the folder its session is in (`directory`) while that is somewhere other than where the
agent works: a coding agent can change its working folder with a shell command, and where that stays, its next
commands run there. The driver reads the folder from what Claude Code tells its hooks, once each round of tool calls
has ended and as a turn opens and ends, and says it to the engine when it has changed. It is there to be shown: the
agent's files and git are still read where it works, and nothing moves a session from outside.

## Conversations

Each agent's conversation is kept by its conversation host (`drivers/src/host.ts`), a process of its own that the
engine starts and relays apps to: an append-only log of numbered events (`events.jsonl`) and a state (`state.json`) in
the agent's folder, spoken to apps as the contract's conversation protocol (`contract/src/conversation.ts`). The host
drives the runtime through its driver, which says what the runtime does as the log's entries.

A `user` or `message` entry carries a `mark`: the runtime's own id for that point of its session (for Claude Code, the
uuid of the message in its transcript; the host makes the uuid of each of the person's messages and gives it to Claude
Code). Marks are what a rewind and a fork are asked by.

A message sent while a turn runs goes into Claude Code's own queue and is read at the turn's next step. Until then the
state lists it (`queued`), and an app can take it back (`unqueue`, Claude Code dropping it from its queue) or have the
turn make way for it (`send-now`, Claude Code's own Send now: the running tool is cut short and the message runs at
once, as the turn goes on; nothing is cancelled). A message the turn ends without reading waits in the conversation
(`held`) and goes as the next turn.

A rewind (`rewind`) takes the conversation back to just before one of the person's messages, and its files too when
asked: Claude Code restores them from the checkpoints it keeps of each edit (every session is opened with file
checkpointing), then the session is reopened at the message before (`resumeSessionAt`), or started anew when it was the
first. Nothing is taken out of the log: a `rewound` entry says which events are no longer part of the conversation, and
everything that reads the log (the host as it starts, its task namer, the apps) leaves them out. Until a turn has gone
on from there, every start of the runtime reopens the session at that point (`resumeAt` in the state), so a restart in
between never brings back what was dropped; after it, the session's own line is the new one.

A message that starts with `/` is one of Claude Code's commands, sent as a turn like any message. A command Claude Code
answers itself (`/usage`, `/context`, `/config` …) runs no model: its answer, a reply no model wrote, is logged as a
`command` entry in place of a `message`, and never streamed as one. A few commands are never offered nor sent (those that
act on Claude Code's terminal or open a web browser on the engine's computer, `withheldCommands`): typed anyway, the
host answers them itself. `/compact` leaves a `compacted` notice. `/clear` is Claude Code's own: it drops what the
session knew and goes on in a new session of its own naming, which the driver takes from the next message that names
one, so the host keeps that session and reopens it on its next start; the log says `cleared`. When skills or plugins
change, Claude Code says its list again, and the host passes it on. Claude Code doesn't keep what a command answered in
its transcript, only the command, so a session read back has the person's command line and no answer.

What Claude Code's own dialogs show is asked for apart from the conversation and never logged: a panel (`panel`: usage,
status, memory, hooks, skills, permissions, plugins, sandbox, output styles), read from its SDK and put into sections of
plain lines by the driver (`runtimes/claude-code/panels.ts`); a side question (`aside`, its `/btw`), which Claude Code
answers from the session it holds without adding to it; and its MCP servers, which can be reconnected, enabled or
disabled (`mcp.act`). Its background tasks (shell commands and subagents sent to the background) are said as `tasks`
whenever one starts, ends or is stopped: Claude Code lists none on request, so the driver keeps them from its task
messages, for as long as its process runs. Each of these answers only the connection that asked, except the MCP list
and the tasks, which go to every app there.

A fork (the engine's `fork`, sent to the host) makes a new agent's conversation from this one: up to and including one
of the runtime's replies, or up to just before one of the person's messages, whose text becomes the new agent's draft.
Claude Code forks its session at that point (every message given a new uuid; file checkpoints aren't copied, so the
new agent can't put its files back to before the fork), and the host writes the events that are still part of the
conversation into the new agent's folder, numbered from 1, their marks as the fork knows them, and whatever was under
way at the cut closed, so the new agent's host opens it idle.

## Forks

An agent's conversation can be forked into a new agent at one of its events (`POST /v1/agents/{id}/fork`). The engine
makes the new agent's own folder, empty, and asks the source's conversation host to copy the conversation up to that
event into it: the log, the state, and a session of the coding agent's own that holds the same history. Forked at a
reply, the copy keeps it; forked at a message of the person's, the copy stops before it and the message comes back as
the new agent's draft. Only once the host says the copy is made does the engine make the new agent's record, copied
from the source (its coding agent, mode, model and effort, its sandbox) and on no board; any failure removes the folder
and leaves no record. A coding agent's session lives with the folder it was started in, so the fork is started in the
same one, as it is: a worktree of the source's is shared, not made again. The new agent starts as one just made does,
its host finding the copy in its folder when its conversation is first opened.

## Folders

Where a new agent works is a folder on the machine it will run on, and that machine's engine is what offers them as
the person types (`GET /v1/folders`), this computer's as much as another's. A path (`~/…` or `/…`) is read live, one
folder at a time, the way a shell completes one. A name (`murmello`, `murm/desk`) is looked up in an index of the
folders under the person's home: matched in any case against each folder's own name and, part by part, its path, those
named exactly so first, then repositories and the shallower.

The engine makes the index the first time folders are asked for, never as it starts, so an engine nobody asks never
reads the person's home (on macOS, reading it is what brings the system's folder-access prompts, which then come while
the person is choosing a folder). It scans breadth-first on a thread of its own, leaving out hidden folders, caches and
build output, `~/Library` on macOS, packages, links and other disks, and anything more than 8 levels under home or 3
under a repository's top, up to 200,000 folders. The index is kept in the engine's data folder (`folders.tsv`), derived
and disposable, so the next engine answers from it at once while it scans again. The system's file events keep it
current: one recursive FSEvents watch on home on macOS, and on Linux an inotify watch on each folder indexed (a
recursive watch there would put one on every folder under home); a folder they name is read again once its events are
quiet. Where the system's limit on watches is reached, home is scanned again when folders are asked for, at most once a
minute.

## Adding a coding agent

Murmello drives Claude Code today, natively through its Agent SDK. Another coding agent is added in one place: a folder
of its own in `drivers/src/runtimes/<id>/`, whose `index.ts` exports a `Runtime` (`drivers/src/runtime.ts`), and its
line in `drivers/src/runtimes/index.ts`. The `Runtime` says what the engine knows of it (its id, its name, the program
to find on the person's `PATH`, the first release of each major its driver speaks, its permission modes and the one it
starts in), how its sign-in refusals read, and how it is launched (the person's own program, speaking its own protocol,
such as an app-server or a local server) with a `ConversationDriver` (`drivers/src/driver.ts`) that turns what it says
into the conversation's entries.

The engine learns its runtimes as it starts, by asking the drivers' program (`murmello-driver runtimes`), and keeps
them for its life; the contract takes any id of the right shape. An agent whose runtime's driver is gone stays listed,
and can't be started.

A driver can also live outside this repository. `drivers.json` in the engine's data folder lists other programs, each as
`{ "command": ["/full/path/to/program", "argument", ...] }`. Each answers what the built-in one does: `runtimes` (one
line of JSON, `{ "runtimes": [{ "type", "name", "program", "drives", "modes", "defaultMode" }] }`), `models <type>
<program>` (`{ "models": [...] }`) and `host <config.json>`, which serves the conversation protocol on the socket the
configuration names. The built-in program is asked first, and an id it already drives stays with it. A program that
fails, is slow or says something else adds no runtimes.

The conversation protocol, the host (approvals, questions, steering, restarts) and the app stay as they are.
