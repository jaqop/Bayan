# Tabs for an agent

Claude Code, or another agent that speaks MCP, can open tabs of its own in the
Bayan window it runs in: start a server in one, a build in the next, and read
what they print while you watch. It is off until you turn it on.

## Turn it on

1. Open the command palette (Ctrl+Shift+P) and choose `ربط Claude Code ببيان`
   ("Connect Claude Code to Bayan"). It turns the setting on and writes this at
   the prompt, with the path of your copy of Bayan. Press Enter:

   ```
   claude mcp add --scope user bayan -- "C:\...\bayan.exe" --mcp
   ```

2. Start Claude Code in a tab of Bayan and ask, for example, "run the
   development server in its own tab".
3. The first time it wants a tab, a card asks whether to let it. Enter allows
   it, Esc refuses. The yes ends with that run of Claude Code.

The setting is **Agents open their own tabs**, under Behavior, or
`"agent_tabs": true` in `config.json`. Turning it off cuts off every agent at
once; their tabs stay open.

Another agent needs the same program: `bayan.exe` with the one argument
`--mcp`, over stdio. It has to be a Windows program started from a tab of
Bayan. Claude Code inside WSL is not seen as one.

## What it can do

| Tool | What it does |
|---|---|
| `open_tab` | Opens a tab behind yours, with your usual shell, in the agent's folder or one it names |
| `run_command` | Types a command, waits up to 50 seconds, returns what it printed and the exit code (cmd does not tell one) |
| `read_tab` | Reads the last lines of a tab, and whether a command still runs |
| `send_text`, `send_key` | Answers a program that asks something, or stops it with Ctrl+C |
| `list_tabs`, `close_tab` | Lists its tabs, closes one |

The tabs carry the agent's name and stand in the group of the tab it runs in.
You can look at them, type in them and close them like any other.

## What it cannot do

- See or use a tab it did not open, or a pane you split off inside one of its
  tabs.
- Connect from another Windows account, from the network, or from a program
  that was not started in this window.
- Work in an administrator window. There the setting does nothing.
- Hold more than 8 tabs at a time, or send more than one line of text at once.

The commands in its tabs run as you, as those Claude Code runs by itself do.
Claude Code's own questions before a tool runs still apply.
