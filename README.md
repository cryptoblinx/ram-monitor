# ram-monitor

A tiny console monitor for Windows that shows **where your RAM goes when you run many Claude Code
sessions**.

Every Claude Code session starts its own copy of each local MCP connector (Node or Python
processes) and keeps it until the session is closed. With a handful of sessions open, that adds
up to gigabytes, and most of it is connectors nobody ever called. ram-monitor shows, per session:

- the label, project, idle time and RAM of the session;
- the MCP connectors the session started, their RAM, and whether they were ever called
  (read from the session transcripts under `~/.claude/projects`);
- orphaned connector processes that outlived their session;
- "waste" totals: unused connectors, idle sessions, untouched sessions, orphans;
- the rest of the machine grouped by app: browsers, Docker / WSL virtual machine (with RAM per
  container), Defender, Ollama, WebView2 split by host app, terminals, Windows itself and more.

It is read-only. It never closes or changes anything.

The binary is about 0.5 MB, uses about 10 MB of RAM at rest, opens no ports and makes no network
connections.

## Download

Grab `ram-monitor.exe` from the [latest release](https://github.com/cryptoblinx/ram-monitor/releases/latest)
(Windows x64, about 0.5 MB, SHA-256 attached), or build it yourself as shown below.

## Sample screen

This is the layout rendered from synthetic test data (not a real machine), with one session and the Docker group opened:

```text
MEMORY  20.4 GB in use of 31.6 GB (64%)   11.2 GB available
███████████████████████████████████████████████████████████████░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░

WASTED MEMORY   3.0 GB  (closing what is marked would free it)
  Unused connectors         2.3 GB  loaded in active sessions, 0 calls
  Idle sessions                  0  more than 3 h without activity
  Untouched sessions        712 MB  open 15+ min, no activity since they started
  Orphaned processes         12 MB  1 process with no session or app

CLAUDE SESSIONS (3)
+ Refactor the billing module                  active   later         954 MB  1 unused
- Write the release notes                      active   later         954 MB  untouched  1 unused
    my-app · open for 59 min · last activity 3 min ago
    opened after the app started · nobody has written to it since it started
      desktop-commander                277 MB   unused
      obsidian                          57 MB   4 calls
+ Explain the build error                      active   at startup    954 MB  1 unused

HIDDEN: NO WINDOW
  Yours, with no visible window: tray or background. Closing the window does not always quit them.
  SyncTool ×2                   Other                                              130 MB  no parent
  TrayHelper                    Other                                               79 MB

WHAT IS USING THE MEMORY
+ Other                                                             ████░░░░░░░░░░    1.4 GB    3
+ Claude app (window)                                               ██████░░░░░░░░    2.1 GB    3
- Docker / WSL (virtual machine)                                    ██████░░░░░░░░    2.1 GB    3
      vmmemWSL                         2.1 GB
      Docker containers, real RAM
        web-1                              1.1 GB
        worker-1                           978 MB
        db-1                               243 MB
      They add up to 2.3 GB · Windows counts the virtual machine as 2.1 GB
  Inside Windows (kernel, drivers, shared memory)                   ██████████████    5.1 GB
 ↑↓ move · Enter open · r refresh · q quit                                    2 s ago · monitor 9 MB
```

## Build

You need Rust (edition 2024, so a recent stable toolchain) on Windows.

```powershell
cargo build --release
```

The executable is `target\release\ram-monitor.exe`. Copy it anywhere you like.

## Usage

```text
ram-monitor [--idle-hours N] [--once | --frame [--open]]
```

| Option | What it does |
|---|---|
| (none) | Live screen. Reads the system every 5 s and redraws every second. |
| `--once` | Prints one snapshot as JSON and exits. |
| `--frame` | Prints the screen as plain text and exits (works with redirection). |
| `--open` | With `--frame`: print everything expanded. |
| `--idle-hours N` | Hours without activity before a session counts as idle (default 3). |

Keys in the live screen:

| Key | Action |
|---|---|
| Up / Down, `k` / `j` | Move the selection |
| Enter or Space | Open or close the selected session or group |
| PageUp / PageDown, Home / End | Jump |
| `r` | Refresh now |
| `q`, Esc, Ctrl+C | Quit |

The terminal is restored on quit, on error and on panic. For the lowest footprint, run it in the
classic console host (`conhost.exe ram-monitor.exe`) instead of Windows Terminal.

## How it reads data

- **Processes**: the process list through the `sysinfo` crate, and each program's memory from
  Windows' own process list. Every program is charged with its **private working set**, the same
  figure as the "Memory" column of Task Manager. Full working sets count the pages programs share
  (system DLLs, mapped files) once per process, so adding them up gives more than the PC has in
  use and makes groups of many small processes look several times bigger than they are. That list
  also covers the processes Windows will not let a normal program open (the WSL virtual machine
  and Defender would otherwise read as 0 MB). Visible top-level windows come from the Win32 API.
- **What no program owns**: the line "Inside Windows" under the groups is the memory in use minus
  every program's private memory: the kernel, drivers, and memory several programs share. With
  it, the rows add up to the "in use" figure of the header.
- **Sessions**: a session is a `claude.exe` that lives under a `claude-code` folder and was
  started with `--resume <id>` or `--session-id <id>`. Its connectors are its descendants.
- **Connector use**: the transcripts `~/.claude/projects/<project>/<id>.jsonl` (and the
  `subagents` folder next to them) are scanned for `"name":"mcp__<server>__<tool>"`. Each file is
  read once and then only its new bytes, so even very large transcripts stay cheap. Only the
  live sessions' files are read, never your history.
- **Titles and scheduled tasks**: when the Claude desktop app is installed, its local session
  record is read for two fields only: the title and whether a scheduled task started the session.
  Without the app, labels fall back to the project name.
- **Docker containers**: while Docker is running, a background thread runs
  `docker stats --no-stream` every 30 s (20 s timeout, no console window).

Connectors are recognised from a table of well-known public MCP servers (desktop-commander,
pdf-viewer, obsidian, remotion, playwright, github, memory, fetch, filesystem). Helper processes
(node, python, npx, uv) inside a session that are not in the table appear under one generic row,
"other connectors (unrecognised)". That row shows their RAM but is never counted as waste, because
the monitor cannot tell a connector from any other helper. To teach it a new connector, add an
entry to `CONNECTORS` in `src/classify.rs`.

See [docs/design.md](docs/design.md) for the rules behind the waste numbers.

## Privacy

- It reads only the process list and your local Claude Code transcripts and session records.
- It never sends anything anywhere. The only program it starts is `docker stats`, and only when
  Docker is running.
- Command lines can contain secrets, so they are read in memory, only for the few programs that
  need classifying (Node, Python and similar launchers, `claude.exe`, WebView2), only to classify
  them, and are never stored, logged or printed.
- Transcript contents are not parsed or kept; only counts of tool calls per connector are.
- The screen shows session titles from the desktop app. Keep that in mind before sharing a
  screenshot.

## Known limits

- Windows only.
- A session younger than 5 minutes is never judged (its connectors are still loading).
- "Orphan" detection only covers connectors in the table.
- Idle time comes from the transcript's last write, so a session that is busy but writes nothing
  looks idle.
- Session titles need the Claude desktop app's local records; their location is not a public
  interface and may change.
- Docker container figures can add up to more than the virtual machine's size, because Windows
  only counts the VM's resident memory.
- "Inside Windows" is one number: the monitor cannot say which driver or which shared memory it
  is. A tool such as RAMMap can.
- There is no single-instance guard: starting it twice shows two screens.

## Development

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

## License

MIT. See [LICENSE](LICENSE).
