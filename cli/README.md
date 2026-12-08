# @murmello/cli

`murmello`: the Murmello engine on this computer from the command line, and as an MCP server. A person or a script can
make, message, read and wait for agents; any MCP client, another coding agent included, can do the same.

## Building and running it

It isn't installed anywhere yet. From the repository, with Node 22 or later:

```sh
npm install
npm run build -w cli          # bundles cli/src to cli/dist/murmello.mjs
node cli/dist/murmello.mjs status
```

It finds the engine as the app does, from `engine.json` in the engine's data folder (`MURMELLO_ENGINE_DATA` where set).
`MURMELLO_ENGINE_URL` with `MURMELLO_ENGINE_TOKEN` name another address and token, such as another computer's engine
reached through a forwarded port with the token in its `remote.json`, held to that computer's level.

## Commands

An agent is named by its id, or by a name or id prefix that matches one agent. Every command takes `--json`, and then
prints one JSON document. Exit codes: 0 done, 1 refused or not done (a wait that timed out), 2 the command was wrong,
3 no engine found.

- `murmello status`: the engine's version and address, who the caller is and what it may do, agents by state.
- `murmello ls`: the agents: id, name, runtime, state, what each is doing or waits for, folder.
- `murmello runtimes`: the coding agents the engine drives, whether each is installed and usable, their modes.
- `murmello new <folder> [--runtime <id>] [--name <name>] [--worktree] [--mode <id>] [--model <id>] [--message <text>]`:
  makes an agent and prints its id; `--message` sends its first message, which starts it.
- `murmello send <agent> <text…> [--when now|idle]`: sends a message (`-` reads it from stdin), says how it was delivered.
- `murmello read <agent> [-n <count>] [--since <n>]`: the conversation's latest entries as text.
- `murmello wait <agent> [--until idle|waiting|ended] [--timeout <seconds>]`: returns when the agent gets there.
- `murmello inbox`: what waits for the person.
- `murmello end <agent>`, `murmello rm <agent>`: ends an agent; deletes an ended one for good.
- `murmello remote [off|view|control|full]`: what your other computers may do on this one through the app; with a level,
  sets it (the owner's alone, so it is run on the computer itself).
- `murmello mcp`: the MCP server, on stdio.
- `murmello help [command]`, `murmello --version`.

## As an MCP server

`murmello mcp` offers `list_agents`, `read_agent`, `send_message`, `wait_for_agent`, `create_agent` and `list_inbox`.
No tool answers an approval or a question: those stay with the person. Add it to a client as a stdio server, for
instance in a `.mcp.json`:

```json
{
  "mcpServers": {
    "murmello": { "command": "node", "args": ["/full/path/to/murmello/cli/dist/murmello.mjs", "mcp"] }
  }
}
```

Give it `MURMELLO_ENGINE_URL` and `MURMELLO_ENGINE_TOKEN` (in the server's `env`) to reach another engine.
