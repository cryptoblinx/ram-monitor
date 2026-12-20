//! Pure classification helpers (no I/O): which display group a process belongs to,
//! and which MCP connector a process is. Command lines are only ever inspected here,
//! in memory; they are never stored or served.

pub const G_WSL: &str = "Docker / WSL (virtual machine)";
pub const G_DOCKER_UI: &str = "Docker Desktop (UI)";
pub const G_APP: &str = "Claude app (window)";
pub const G_SESSIONS: &str = "Claude sessions (engine)";
pub const G_BROWSERS: &str = "Browsers (Chrome, Brave, Firefox)";
pub const G_EDGE: &str = "Edge (browser)";
/// WebView2 processes whose host app could not be worked out.
pub const G_WEBVIEW_OTHER: &str = "WebView2 · other apps";
pub const G_DEFENDER: &str = "Antivirus (Defender)";
pub const G_OLLAMA: &str = "Ollama";
pub const G_NODE: &str = "Node (other)";
pub const G_PYTHON: &str = "Python / uv / bun (other)";
pub const G_SHELLS: &str = "Terminals and shells";
pub const G_WINDOWS: &str = "Windows (system)";
pub const G_OTHER: &str = "Other";

/// Label of the per-session bucket for helper processes (node, python, npx...) that look like
/// connector servers but are not in the [`CONNECTORS`] table.
pub const OTHER_CONNECTORS: &str = "other connectors (unrecognised)";

/// A local (stdio) MCP connector recognised from a process command line.
pub struct ConnectorSpec {
    /// Name shown to the user.
    pub label: &'static str,
    /// Lowercase substrings that identify it in a command line (or process name).
    pub needles: &'static [&'static str],
    /// Substring of the server name used in transcripts (`mcp__<server>__<tool>`).
    pub transcript_key: &'static str,
}

/// Well-known public MCP servers. The first entry whose needle appears in a command line wins,
/// so specific entries come before generic ones (an Obsidian vault served through the
/// filesystem server is "obsidian", not "filesystem").
pub const CONNECTORS: &[ConnectorSpec] = &[
    ConnectorSpec {
        label: "desktop-commander",
        needles: &["desktop-commander"],
        transcript_key: "desktop-commander",
    },
    ConnectorSpec {
        label: "pdf-viewer",
        needles: &["server-pdf"],
        transcript_key: "pdf-viewer",
    },
    ConnectorSpec {
        label: "obsidian",
        needles: &["obsidian"],
        transcript_key: "obsidian",
    },
    ConnectorSpec {
        label: "remotion",
        needles: &["remotion"],
        transcript_key: "remotion",
    },
    ConnectorSpec {
        label: "playwright",
        needles: &["playwright"],
        transcript_key: "playwright",
    },
    ConnectorSpec {
        label: "github",
        needles: &["server-github", "github-mcp"],
        transcript_key: "github",
    },
    ConnectorSpec {
        label: "memory",
        needles: &["server-memory"],
        transcript_key: "memory",
    },
    ConnectorSpec {
        label: "fetch",
        needles: &["mcp-server-fetch", "server-fetch"],
        transcript_key: "fetch",
    },
    ConnectorSpec {
        label: "filesystem",
        needles: &["server-filesystem"],
        transcript_key: "filesystem",
    },
];

/// True when `server` (a name from a transcript) belongs to one of the known connectors.
pub fn is_known_server(server: &str) -> bool {
    CONNECTORS.iter().any(|c| server.contains(c.transcript_key))
}

/// Executables that can host an MCP server (the launcher or the server itself).
const CONNECTOR_HOSTS: &[&str] = &[
    "node.exe",
    "python.exe",
    "pythonw.exe",
    "uv.exe",
    "uvx.exe",
    "npx.exe",
    "cmd.exe",
];

pub fn can_host_connector(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    CONNECTOR_HOSTS.contains(&n.as_str())
}

pub fn connector_for(name: &str, cmd: &str) -> Option<&'static ConnectorSpec> {
    if !can_host_connector(name) {
        return None;
    }
    let name = name.to_ascii_lowercase();
    let cmd = cmd.to_ascii_lowercase();
    CONNECTORS.iter().find(|c| {
        c.needles
            .iter()
            .any(|n| cmd.contains(n) || name.contains(n))
    })
}

/// Display group for a process that is not an MCP connector. `None` means "Other".
pub fn group_for(name: &str, exe: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    let n = lower.strip_suffix(".exe").unwrap_or(&lower);
    let exe = exe.to_ascii_lowercase();

    if n.starts_with("vmmem") {
        return Some(G_WSL);
    }
    if n == "docker desktop" || n.starts_with("com.docker") || n == "docker-agent" || n == "dockerd"
    {
        return Some(G_DOCKER_UI);
    }
    if n == "claude" {
        return Some(if exe.contains("claude-code") {
            G_SESSIONS
        } else {
            G_APP
        });
    }
    match n {
        "chrome" | "brave" | "firefox" | "opera" | "vivaldi" => return Some(G_BROWSERS),
        "msedge" => return Some(G_EDGE),
        // Normally split by host app (see `webview_host`); this is the fallback.
        "msedgewebview2" => return Some(G_WEBVIEW_OTHER),
        "msmpeng" | "nissrv" | "mpdefendercoreservice" => return Some(G_DEFENDER),
        "node" => return Some(G_NODE),
        "python" | "pythonw" | "uv" | "uvx" | "bun" => return Some(G_PYTHON),
        "bash" | "sh" | "conhost" | "cmd" | "powershell" | "pwsh" | "windowsterminal"
        | "openconsole" => return Some(G_SHELLS),
        "svchost"
        | "system"
        | "registry"
        | "memory compression"
        | "explorer"
        | "dwm"
        | "csrss"
        | "lsass"
        | "services"
        | "wininit"
        | "winlogon"
        | "runtimebroker"
        | "startmenuexperiencehost"
        | "searchhost"
        | "shellexperiencehost"
        | "secure system"
        | "audiodg"
        | "fontdrvhost"
        | "sihost"
        | "taskhostw"
        | "ctfmon" => return Some(G_WINDOWS),
        _ => {}
    }
    // Ollama runs each model in a `llama-server.exe` that lives in its own folder.
    if n.starts_with("ollama") || exe.contains("\\ollama\\") {
        return Some(G_OLLAMA);
    }
    None
}

/// Programs whose command line is read (in memory, to classify them) and never stored or shown.
pub fn needs_cmdline(name: &str) -> bool {
    can_host_connector(name)
        || name.eq_ignore_ascii_case("claude.exe")
        || name.eq_ignore_ascii_case("msedgewebview2.exe")
}

/// The value of a `--flag=value` option in a joined command line. The value ends at the next
/// ` --option` (or the end), so paths with spaces survive; surrounding quotes are removed.
fn flag_value<'a>(cmd: &'a str, flag: &str) -> Option<&'a str> {
    let start = cmd.find(flag)? + flag.len();
    let rest = &cmd[start..];
    let end = rest.find(" --").unwrap_or(rest.len());
    let value = rest[..end].trim().trim_matches('"');
    (!value.is_empty()).then_some(value)
}

fn capitalised(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
}

/// A readable name for the app that owns a WebView2, from its executable or package folder name.
fn friendly_host(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let key = lower.strip_suffix(".exe").unwrap_or(&lower);
    match key {
        "ms-teams" | "msteams" => "Teams".to_string(),
        "searchhost" | "microsoftwindows.client.cbs" => "Windows Search".to_string(),
        "widgets" | "widgetservice" | "microsoftwindows.client.webexperience" => {
            "Widgets".to_string()
        }
        "phoneexperiencehost" | "microsoft.yourphone" => "Phone Link".to_string(),
        "olk" | "outlook" => "Outlook".to_string(),
        _ => capitalised(
            raw.strip_suffix(".exe")
                .or_else(|| raw.strip_suffix(".EXE"))
                .unwrap_or(raw),
        ),
    }
}

/// Which app a `msedgewebview2.exe` belongs to. It reads `--webview-exe-name=<app>.exe` and, when a
/// helper process lacks it, falls back to the app folder in `--user-data-dir=...\EBWebView`.
pub fn webview_host(cmd: &str) -> Option<String> {
    if let Some(exe) = flag_value(cmd, "--webview-exe-name=") {
        return Some(friendly_host(exe));
    }
    let dir = flag_value(cmd, "--user-data-dir=")?;
    let segments: Vec<&str> = dir.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
    let at = segments
        .iter()
        .position(|s| s.eq_ignore_ascii_case("ebwebview"))?;
    const GENERIC: &[&str] = &[
        "localstate",
        "localcache",
        "local",
        "roaming",
        "microsoft",
        "default",
        "appdata",
    ];
    let folder = segments[..at]
        .iter()
        .rev()
        .take(3)
        .find(|s| !GENERIC.contains(&s.to_ascii_lowercase().as_str()))?;
    // Store apps live in "<Package>_<publisher hash>".
    let package = folder.split_once('_').map_or(*folder, |(name, _)| name);
    Some(friendly_host(package))
}

/// Groups where a program without a window is worth pointing out (user apps).
/// Windows itself, shells, Edge/WebView2, Docker and the Claude/connector groups are left out:
/// there "no window" is normal and would only be noise.
pub fn watches_for_hidden(group: &str) -> bool {
    matches!(group, G_OTHER | G_BROWSERS | G_OLLAMA)
}

/// True for programs that live under the Windows folder (WMI, search indexer...): services,
/// not user apps.
pub fn is_system_exe(exe: &str) -> bool {
    exe.to_ascii_lowercase().contains("\\windows\\")
}

/// Extracts the session id from a Claude Code command line (`--resume <id>` or `--session-id <id>`).
pub fn parse_session_id(cmd: &str) -> Option<String> {
    for flag in ["--resume", "--session-id"] {
        let mut from = 0;
        while let Some(pos) = cmd[from..].find(flag) {
            let after = &cmd[from + pos + flag.len()..];
            let candidate: String = after
                .trim_start_matches(|c: char| c.is_whitespace() || c == '"' || c == '=')
                .chars()
                .take(36)
                .collect();
            if is_uuid(&candidate) {
                return Some(candidate.to_ascii_lowercase());
            }
            from += pos + flag.len();
        }
    }
    None
}

fn is_uuid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    let lens = [8, 4, 4, 4, 12];
    parts.len() == 5
        && parts
            .iter()
            .zip(lens)
            .all(|(p, l)| p.len() == l && p.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Turns a transcript folder name (`C--Users-alice-my-app`) into a short project label.
/// Claude Code names the folder after the project path, with every separator turned into `-`.
pub fn project_label(dir_name: &str) -> String {
    let rest = strip_home(dir_name).unwrap_or_else(|| strip_drive(dir_name));
    // A git worktree of a project: "<path>--claude-worktrees-<branch>" -> "<project> (worktree)".
    match rest.split_once("--claude-worktrees-") {
        Some((project, _)) => {
            format!(
                "{} (worktree)",
                project.rsplit('-').next().unwrap_or(project)
            )
        }
        None => rest.to_string(),
    }
}

/// `X--` at the start of a folder name is the drive letter.
fn strip_drive(name: &str) -> &str {
    let b = name.as_bytes();
    if b.len() > 3 && b[0].is_ascii_alphabetic() && &b[1..3] == b"--" {
        &name[3..]
    } else {
        name
    }
}

/// `C--Users-<account>-<project>` -> `<project>` (an account name with a hyphen is not handled).
fn strip_home(name: &str) -> Option<&str> {
    let rest = strip_drive(name).strip_prefix("Users-")?;
    let (_, project) = rest.split_once('-')?;
    (!project.is_empty()).then_some(project)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_connectors_by_command_line() {
        let c = connector_for(
            "node.exe",
            "node C:\\x\\@wonderwhy-er\\desktop-commander\\dist\\index.js",
        )
        .unwrap();
        assert_eq!(c.label, "desktop-commander");
        let c = connector_for("NODE.EXE", "node .../server-pdf/dist/index.js --stdio").unwrap();
        assert_eq!(c.label, "pdf-viewer");
        let c = connector_for("node.exe", "node @playwright/mcp/cli.js").unwrap();
        assert_eq!(c.label, "playwright");
    }

    #[test]
    fn a_specific_connector_wins_over_the_generic_filesystem_one() {
        let vault = "node server-filesystem/dist/index.js C:\\Users\\alice\\notes\\obsidian-vault";
        assert_eq!(connector_for("node.exe", vault).unwrap().label, "obsidian");
        let plain = "node server-filesystem/dist/index.js C:\\Users\\alice\\docs";
        assert_eq!(
            connector_for("node.exe", plain).unwrap().label,
            "filesystem"
        );
    }

    #[test]
    fn transcript_server_names_are_matched_against_the_table() {
        assert!(is_known_server("obsidian-brain"));
        assert!(is_known_server("plugin_pdf-viewer_pdf"));
        assert!(!is_known_server("my-private-server"));
    }

    #[test]
    fn ignores_processes_that_cannot_host_connectors() {
        assert!(connector_for("chrome.exe", "chrome desktop-commander").is_none());
        assert!(connector_for("node.exe", "node server.js").is_none());
    }

    #[test]
    fn groups_known_programs_and_leaves_the_rest() {
        assert_eq!(group_for("vmmemWSL", ""), Some(G_WSL));
        assert_eq!(
            group_for(
                "claude.exe",
                "C:\\Program Files\\WindowsApps\\Claude\\app\\claude.exe"
            ),
            Some(G_APP)
        );
        assert_eq!(
            group_for("claude.exe", "C:\\x\\claude-code\\2.1\\claude.exe"),
            Some(G_SESSIONS)
        );
        assert_eq!(group_for("svchost.exe", ""), Some(G_WINDOWS));
        assert_eq!(group_for("MsMpEng.exe", ""), Some(G_DEFENDER));
        assert_eq!(group_for("SyncTool.exe", ""), None);
        // Ollama's model runner is part of Ollama, not a mystery program.
        let runner =
            "C:\\Users\\x\\AppData\\Local\\Programs\\Ollama\\lib\\ollama\\llama-server.exe";
        assert_eq!(group_for("llama-server.exe", runner), Some(G_OLLAMA));
        assert_eq!(
            group_for("llama-server.exe", "C:\\tools\\llama.cpp\\llama-server.exe"),
            None
        );
    }

    const TEAMS_DIR: &str = "C:\\Users\\x\\AppData\\Local\\Packages\\MSTeams_8wekyb3d8bbwe\\LocalCache\\Microsoft\\MSTeams\\EBWebView";
    const SEARCH_DIR: &str = "C:\\Users\\x\\AppData\\Local\\Packages\\MicrosoftWindows.Client.CBS_cw5n1h2txyewy\\LocalState\\EBWebView";

    #[test]
    fn webview_host_comes_from_the_exe_name_flag_first() {
        let cmd = format!(
            "msedgewebview2.exe --embedded-browser-webview=1 --webview-exe-name=ms-teams.exe --user-data-dir={TEAMS_DIR} --lang=en-US"
        );
        assert_eq!(webview_host(&cmd).as_deref(), Some("Teams"));
        let cmd =
            "msedgewebview2.exe --type=gpu-process --webview-exe-name=SearchHost.exe --lang=en-US";
        assert_eq!(webview_host(cmd).as_deref(), Some("Windows Search"));
        assert_eq!(
            webview_host("x --webview-exe-name=Slack.exe --y").as_deref(),
            Some("Slack")
        );
    }

    #[test]
    fn webview_host_falls_back_to_the_app_folder_when_the_flag_is_missing() {
        // crashpad-handler has no --webview-exe-name but still has the data folder
        let cmd = format!("msedgewebview2.exe --user-data-dir={TEAMS_DIR} --database=x");
        assert_eq!(webview_host(&cmd).as_deref(), Some("Teams"));
        let cmd = format!("crashpad_handler --user-data-dir={SEARCH_DIR}");
        assert_eq!(webview_host(&cmd).as_deref(), Some("Windows Search"));
        let cmd =
            "x --user-data-dir=C:\\Users\\x\\AppData\\Local\\Some App\\EBWebView\\Default --y";
        assert_eq!(
            webview_host(cmd).as_deref(),
            Some("Some App"),
            "folder names with spaces work"
        );
        let cmd = "x --user-data-dir=C:\\Users\\x\\AppData\\Local\\Packages\\Cool.App_abc123\\LocalState\\EBWebView";
        assert_eq!(
            webview_host(cmd).as_deref(),
            Some("Cool.App"),
            "package suffix is dropped"
        );
    }

    #[test]
    fn webview_host_is_none_when_nothing_identifies_the_app() {
        assert_eq!(webview_host("msedgewebview2.exe --type=renderer"), None);
        assert_eq!(
            webview_host("x --user-data-dir=C:\\temp\\profile"),
            None,
            "no EBWebView folder"
        );
        assert_eq!(
            webview_host("x --webview-exe-name= --y"),
            None,
            "an empty value names nothing"
        );
        assert_eq!(webview_host(""), None);
    }

    #[test]
    fn edge_browser_and_webview_are_different_groups() {
        assert_eq!(group_for("msedge.exe", ""), Some(G_EDGE));
        assert_eq!(group_for("msedgewebview2.exe", ""), Some(G_WEBVIEW_OTHER));
        assert!(
            needs_cmdline("msedgewebview2.exe")
                && needs_cmdline("claude.exe")
                && needs_cmdline("node.exe")
        );
        assert!(!needs_cmdline("chrome.exe") && !needs_cmdline("svchost.exe"));
    }

    #[test]
    fn only_user_app_groups_are_watched_for_hidden_programs() {
        for g in [G_OTHER, G_BROWSERS, G_OLLAMA] {
            assert!(watches_for_hidden(g), "{g}");
        }
        for g in [
            G_WINDOWS,
            G_SHELLS,
            G_EDGE,
            G_WSL,
            G_APP,
            G_SESSIONS,
            "Connector: pdf-viewer",
        ] {
            assert!(!watches_for_hidden(g), "{g}");
        }
    }

    #[test]
    fn windows_folder_programs_are_system_and_user_apps_are_not() {
        assert!(is_system_exe("C:\\WINDOWS\\System32\\wbem\\WmiPrvSE.exe"));
        assert!(is_system_exe("c:\\windows\\system32\\searchindexer.exe"));
        assert!(!is_system_exe(
            "C:\\Users\\x\\AppData\\Local\\Programs\\SyncTool\\SyncTool.exe"
        ));
        assert!(!is_system_exe(
            "C:\\Program Files\\NVIDIA Corporation\\nvcontainer.exe"
        ));
        assert!(!is_system_exe(""));
    }

    #[test]
    fn parses_session_ids_from_both_flags() {
        let id = "6d4447d8-bde3-4e76-9e35-5457c6afcef2";
        assert_eq!(
            parse_session_id(&format!("claude.exe --verbose --resume {id} --model x")).as_deref(),
            Some(id)
        );
        assert_eq!(
            parse_session_id(&format!("claude.exe --session-id \"{id}\"")).as_deref(),
            Some(id)
        );
        assert_eq!(parse_session_id("claude.exe --ant-search-server"), None);
        assert_eq!(parse_session_id("claude.exe --resume not-a-uuid"), None);
    }

    #[test]
    fn shortens_project_folder_names() {
        assert_eq!(project_label("C--Users-alice-my-app"), "my-app");
        assert_eq!(project_label("D--Users-alice-notes"), "notes");
        assert_eq!(project_label("C--Users-alice"), "Users-alice");
        assert_eq!(project_label("C--work-api"), "work-api", "no Users folder");
        assert_eq!(project_label("plain"), "plain");
        assert_eq!(
            project_label("C--Users-alice-code-shop--claude-worktrees-fix-login-60dd52"),
            "shop (worktree)"
        );
        assert_eq!(
            project_label("C--Users-alice-web--worktrees-feature-x"),
            "web--worktrees-feature-x",
            "other worktree layouts are left as they are"
        );
    }
}
