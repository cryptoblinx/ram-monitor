# Design notes

ram-monitor is a small, read-only Windows console tool. These notes record the decisions and the
rules behind its numbers.

## Goals

- Show what uses RAM and what is wasted when many Claude Code sessions are open.
- Be as light as possible: one small executable, about 10 MB of RAM, almost no CPU, no network.
- Never change anything on the machine.

## Facts that shape the design

1. Local (stdio) MCP servers are started per session, at session start, and live until that
   session is closed. Finishing a task does not stop them, so an idle session keeps all its
   connector RAM. Remote (HTTP) connectors cost no local RAM.
2. A session is a `claude.exe` under a `claude-code` folder, started with `--resume <id>` or
   `--session-id <id>`. The desktop app is a different `claude.exe`. Connector processes are the
   session's descendants (`npx`, `uvx`, `node`, `python`; each `npx` adds a wrapper process).
3. Transcripts live in `~/.claude/projects/<project>/<sessionId>.jsonl`, subagents in a
   `subagents` folder next to them. A tool call has `name: mcp__<server>__<tool>`, which is how
   "used" and "unused" is decided.
4. Transcript history can be gigabytes. The monitor therefore reads only the live sessions' files
   and keeps a byte offset per file, parsing only new bytes.
5. A session that dies abruptly can leave its connector processes behind (orphans).
6. Docker's WSL virtual machine is often the largest single consumer. Windows does not let a
   normal program read its memory, so memory comes from the Windows process list
   (`NtQuerySystemInformation`), which needs no handle to the process.
7. Working sets cannot be added up: pages shared between programs are counted once per process.
   On the machine this was built on, the working sets added up to 19.9 GB while Windows reported
   17.2 GB in use. Each program is therefore charged with its private working set (the "Memory"
   column of Task Manager; `WorkingSetPrivateSize`, the first eight bytes of the block the public
   headers call `Reserved1` in `SYSTEM_PROCESS_INFORMATION`). What is left of the memory in use
   is shown as one line, "Inside Windows": kernel, drivers and shared memory. A live test fails
   if the private figure is not strictly smaller than the working set, which is what a moved
   field would look like.
8. Command lines can contain API keys. They are used in memory only to classify a process and
   are never stored, logged or printed.

## Waste buckets

Each session falls in at most one bucket, in this order, so nothing is counted twice:

| Bucket | Rule | Counted RAM |
|---|---|---|
| Idle sessions | No transcript write for more than N hours (default 3) | the whole session |
| Untouched sessions | Open 15+ minutes and no write since it started (a write within 2 minutes of the start is the resume itself) | the whole session |
| Unused connectors | Active session, connector with 0 calls | that connector |
| Orphaned processes | A known connector whose parent died with no Claude process above it | that process |

Connectors started by another live application are not orphans. A session younger than 5 minutes
is "loading" and never judged. Sessions with the same title are numbered by age (#1 is the
oldest). Worktree projects are shown as "project (worktree)".

Session origin is shown as "task" (started by a scheduled task, from the desktop app's record),
"at startup" (the process started within 2 minutes of the desktop app) or "later".

## Connector recognition

A table of well-known public MCP servers maps command-line fragments to a name and to the server
name used in transcripts. The first match wins, so specific entries precede generic ones. Helper
processes that can host a connector but match nothing are summed into one row per session,
"other connectors (unrecognised)", which is informational and never counted as waste.

## Grouping

Processes that are not connectors are grouped by name or path: Windows system processes,
browsers, Edge, Defender, Ollama (including its model runner), Docker UI, the WSL virtual
machine, the Claude app, Claude session engines, terminals, Node, Python and uv. WebView2 is split
by host app, read from `--webview-exe-name=` and, as a fallback, from the `--user-data-dir`
folder (`...\EBWebView`). Everything else is "Other".

A program with no visible window (what Task Manager lists under "Apps") is listed under "Hidden:
no window" when it is a user program of 20 MB or more in a group where that is meaningful.

## Architecture

| Module | Role |
|---|---|
| `main.rs` | Arguments and modes |
| `collect.rs` | The only module that reads the system |
| `snapshot.rs` | Pure: builds the snapshot from a list of processes |
| `classify.rs` | Pure: connector table, groups, command-line parsing |
| `transcripts.rs` | Incremental counter of tool calls in transcripts |
| `records.rs` | Title and scheduled task from the desktop app's session records |
| `docker.rs` | Background `docker stats` reader |
| `windows_info.rs` | The only `unsafe` code: visible windows and per-process memory |
| `view.rs` | Screen layout as plain data, testable as text |
| `tui.rs` | Drawing and keys (crossterm) |

Everything except `collect.rs`, `windows_info.rs` and `tui.rs` is pure and unit-tested. The release
profile uses `opt-level = "z"`, LTO, `panic = "abort"` and stripping. Because aborting skips
destructors, a panic hook restores the terminal first.

## Ideas not done

- Pause the 5-second reading while the window is minimised.
- A single-instance guard.
- Optional connector table loaded from a file.
