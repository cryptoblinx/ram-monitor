//! Builds the snapshot shown on screen (or printed as JSON) from a plain list of processes.
//! Nothing here touches the system, so it is fully unit-testable.

use crate::classify::{self, CONNECTORS};
use crate::docker::ContainerMem;
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};

const MB: u64 = 1024 * 1024;
/// A session younger than this is still loading its connectors: never judged.
const NEW_SESSION_SECS: u64 = 300;
/// A session whose process started this soon after the app was opened was restored by the app.
const RESTORE_WINDOW_SECS: u64 = 120;
/// Sessions younger than this are never called "untouched".
const UNTOUCHED_MIN_AGE_SECS: u64 = 900;
/// A transcript write this soon after a session starts is the resume itself, not the user.
const UNTOUCHED_SLACK_SECS: u64 = 120;
const TOP_PROGRAMS: usize = 6;
/// Programs lighter than this are not worth listing as hidden.
const HIDDEN_MIN_MB: u64 = 20;
const HIDDEN_LIMIT: usize = 10;

pub struct ProcInfo {
    pub pid: u32,
    pub ppid: Option<u32>,
    pub name: String,
    pub exe: String,
    pub cmd: String,
    pub mem: u64,
    pub start: u64,
    /// Owns a visible top-level window (what Task Manager shows under "Apps").
    pub has_window: bool,
    /// Runs in a user's Windows session (not in session 0, where services live).
    pub user_session: bool,
}

#[derive(Default)]
pub struct Activity {
    /// Calls per MCP server name, as written in the transcripts.
    pub counts: HashMap<String, u32>,
    pub idle_secs: Option<u64>,
    pub project: Option<String>,
    /// The title the app shows for the session.
    pub title: Option<String>,
    /// Set when the session was started by a scheduled task.
    pub scheduled_task: Option<String>,
}

/// The latest per-container reading from Docker and how old it is.
pub struct DockerInfo {
    pub containers: Vec<ContainerMem>,
    pub age_secs: u64,
}

pub struct Params {
    pub total: u64,
    pub available: u64,
    pub now: u64,
    pub idle_threshold_secs: u64,
    pub monitor_mem: u64,
    pub docker: Option<DockerInfo>,
}

#[derive(Serialize)]
pub struct Snapshot {
    pub at: u64,
    pub total_mb: u64,
    pub used_mb: u64,
    pub available_mb: u64,
    pub monitor_mb: u64,
    /// RAM in use that no program owns: the Windows kernel, drivers, and memory several
    /// programs share. What is left of `used_mb` after every program's private memory.
    pub unattributed_mb: u64,
    pub idle_threshold_h: u64,
    pub waste: Waste,
    pub sessions: Vec<SessionView>,
    pub hidden: Vec<HiddenView>,
    pub groups: Vec<GroupView>,
}

#[derive(Serialize, Default)]
pub struct Waste {
    pub unused_connectors_mb: u64,
    pub idle_sessions_mb: u64,
    pub untouched_sessions_mb: u64,
    pub orphans_mb: u64,
    pub orphan_procs: u32,
    pub total_mb: u64,
}

#[derive(Serialize)]
pub struct SessionView {
    pub label: String,
    pub project: Option<String>,
    /// "loading", "active" or "idle".
    pub state: &'static str,
    /// "scheduled" (started by a scheduled task), "restored" (right after the app opened) or "later".
    pub origin: &'static str,
    pub scheduled_task: Option<String>,
    /// Nothing has been written to it since it started.
    pub untouched: bool,
    pub age_min: u64,
    pub idle_min: Option<u64>,
    pub mb: u64,
    pub connectors: Vec<ConnectorView>,
}

#[derive(Serialize)]
pub struct ConnectorView {
    pub name: &'static str,
    pub mb: u64,
    pub calls: u32,
    pub unused: bool,
}

#[derive(Serialize)]
pub struct GroupView {
    pub name: String,
    pub mb: u64,
    pub procs: u32,
    /// Window/parent tags are meaningful for this group.
    pub tagged: bool,
    pub top: Vec<ProgramView>,
    /// Only on the Docker/WSL group: the RAM each container really uses (empty if unknown).
    pub containers: Vec<ContainerView>,
    /// How old that Docker reading is, in seconds.
    pub containers_age_s: Option<u64>,
}

#[derive(Serialize)]
pub struct ContainerView {
    pub name: String,
    pub mb: u64,
}

#[derive(Serialize)]
pub struct ProgramView {
    pub name: String,
    pub mb: u64,
    pub procs: u32,
    pub windowed: bool,
    pub no_parent: bool,
}

/// A user program running without any visible window.
#[derive(Serialize)]
pub struct HiddenView {
    pub name: String,
    pub group: String,
    pub mb: u64,
    pub procs: u32,
    pub no_parent: bool,
}

enum Owner {
    Session,
    App,
    /// Its parent process died and no Claude process is above it.
    Orphan,
    /// Alive chain that has nothing to do with Claude (e.g. started by another app).
    Unrelated,
}

fn to_mb(bytes: u64) -> u64 {
    bytes / MB
}

fn is_session_engine(p: &ProcInfo) -> bool {
    p.name.eq_ignore_ascii_case("claude.exe") && p.exe.to_ascii_lowercase().contains("claude-code")
}

fn owner_of(
    start: &ProcInfo,
    by_pid: &HashMap<u32, &ProcInfo>,
    roots: &HashMap<u32, String>,
) -> Owner {
    let mut app_seen = false;
    let mut parent_died = false;
    let mut cur = start.ppid;
    for _ in 0..40 {
        let Some(pid) = cur else { break };
        let Some(parent) = by_pid.get(&pid) else {
            parent_died = true;
            break;
        };
        if roots.contains_key(&pid) {
            return Owner::Session;
        }
        if parent.name.eq_ignore_ascii_case("claude.exe") {
            app_seen = true;
        }
        cur = parent.ppid;
    }
    if app_seen {
        Owner::App
    } else if parent_died {
        Owner::Orphan
    } else {
        Owner::Unrelated
    }
}

fn parent_died(p: &ProcInfo, by_pid: &HashMap<u32, &ProcInfo>) -> bool {
    p.ppid
        .is_some_and(|pp| pp != 0 && !by_pid.contains_key(&pp))
}

#[derive(Default)]
struct ProgramAcc {
    mem: u64,
    procs: u32,
    windowed: bool,
    no_parent: bool,
    /// At least one process is a user app (user session, not under the Windows folder).
    user_app: bool,
}

#[derive(Default)]
struct GroupAcc {
    mem: u64,
    procs: u32,
    programs: HashMap<String, ProgramAcc>,
}

fn program_name(name: &str) -> String {
    name.strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".EXE"))
        .unwrap_or(name)
        .to_string()
}

/// The display group of a process: its MCP connector, the app that owns a WebView2, or a known group.
fn group_name(p: &ProcInfo) -> String {
    if let Some(spec) = classify::connector_for(&p.name, &p.cmd) {
        return format!("Connector: {}", spec.label);
    }
    if p.name.eq_ignore_ascii_case("msedgewebview2.exe") {
        return match classify::webview_host(&p.cmd) {
            Some(host) => format!("WebView2 · {host}"),
            None => classify::G_WEBVIEW_OTHER.to_string(),
        };
    }
    classify::group_for(&p.name, &p.exe)
        .unwrap_or(classify::G_OTHER)
        .to_string()
}

fn build_groups(
    procs: &[ProcInfo],
    by_pid: &HashMap<u32, &ProcInfo>,
    docker: Option<&DockerInfo>,
) -> (Vec<GroupView>, Vec<HiddenView>) {
    let mut acc: HashMap<String, GroupAcc> = HashMap::new();
    for p in procs {
        let g = acc.entry(group_name(p)).or_default();
        g.mem += p.mem;
        g.procs += 1;
        let prog = g.programs.entry(program_name(&p.name)).or_default();
        prog.mem += p.mem;
        prog.procs += 1;
        prog.windowed |= p.has_window;
        prog.no_parent |= parent_died(p, by_pid);
        prog.user_app |= p.user_session && !classify::is_system_exe(&p.exe);
    }

    let mut hidden: Vec<HiddenView> = Vec::new();
    let mut groups: Vec<GroupView> = Vec::new();
    for (name, g) in acc {
        let tagged = classify::watches_for_hidden(&name);
        let mut top: Vec<ProgramView> = Vec::new();
        for (prog_name, prog) in g.programs {
            let mb = to_mb(prog.mem);
            if tagged && prog.user_app && !prog.windowed && mb >= HIDDEN_MIN_MB {
                hidden.push(HiddenView {
                    name: prog_name.clone(),
                    group: name.clone(),
                    mb,
                    procs: prog.procs,
                    no_parent: prog.no_parent,
                });
            }
            top.push(ProgramView {
                name: prog_name,
                mb,
                procs: prog.procs,
                windowed: prog.windowed,
                no_parent: prog.no_parent,
            });
        }
        top.sort_by(|a, b| b.mb.cmp(&a.mb).then_with(|| a.name.cmp(&b.name)));
        top.truncate(TOP_PROGRAMS);
        let (containers, containers_age_s) = match docker {
            Some(d) if name == classify::G_WSL && !d.containers.is_empty() => (
                d.containers
                    .iter()
                    .map(|c| ContainerView {
                        name: c.name.clone(),
                        mb: c.mb,
                    })
                    .collect(),
                Some(d.age_secs),
            ),
            _ => (Vec::new(), None),
        };
        groups.push(GroupView {
            name,
            mb: to_mb(g.mem),
            procs: g.procs,
            tagged,
            top,
            containers,
            containers_age_s,
        });
    }
    groups.sort_by(|a, b| b.mb.cmp(&a.mb).then_with(|| a.name.cmp(&b.name)));
    hidden.sort_by(|a, b| b.mb.cmp(&a.mb).then_with(|| a.name.cmp(&b.name)));
    hidden.truncate(HIDDEN_LIMIT);
    (groups, hidden)
}

/// Root process plus every descendant, without crossing into another session.
fn session_members<'a>(
    root: u32,
    by_pid: &HashMap<u32, &'a ProcInfo>,
    children: &HashMap<u32, Vec<u32>>,
    roots: &HashMap<u32, String>,
) -> Vec<&'a ProcInfo> {
    let mut members = Vec::new();
    let mut seen = HashSet::new();
    let mut queue = VecDeque::from([root]);
    while let Some(pid) = queue.pop_front() {
        if !seen.insert(pid) {
            continue;
        }
        if let Some(p) = by_pid.get(&pid) {
            members.push(*p);
        }
        for child in children.get(&pid).into_iter().flatten() {
            if !roots.contains_key(child) {
                queue.push_back(*child);
            }
        }
    }
    members
}

fn calls_for(activity: &Activity, transcript_key: &str) -> u32 {
    activity
        .counts
        .iter()
        .filter(|(server, _)| server.contains(transcript_key))
        .map(|(_, n)| *n)
        .sum()
}

/// Calls to MCP servers that are not in the connector table.
fn unmatched_calls(activity: &Activity) -> u32 {
    activity
        .counts
        .iter()
        .filter(|(server, _)| !classify::is_known_server(server))
        .map(|(_, n)| *n)
        .sum()
}

fn origin_of(root_start: u64, app_start: Option<u64>, scheduled: bool) -> &'static str {
    if scheduled {
        "scheduled"
    } else if app_start.is_some_and(|a| root_start >= a && root_start - a <= RESTORE_WINDOW_SECS) {
        "restored"
    } else {
        "later"
    }
}

pub fn build(
    procs: &[ProcInfo],
    params: &Params,
    activity_of: &mut dyn FnMut(&str) -> Activity,
) -> Snapshot {
    let by_pid: HashMap<u32, &ProcInfo> = procs.iter().map(|p| (p.pid, p)).collect();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for p in procs {
        if let Some(parent) = p.ppid.filter(|pp| by_pid.contains_key(pp)) {
            children.entry(parent).or_default().push(p.pid);
        }
    }
    let roots: HashMap<u32, String> = procs
        .iter()
        .filter(|p| is_session_engine(p))
        .filter_map(|p| classify::parse_session_id(&p.cmd).map(|id| (p.pid, id)))
        .collect();
    // The desktop app is the `claude.exe` that is not a session engine.
    let app_start = procs
        .iter()
        .filter(|p| p.name.eq_ignore_ascii_case("claude.exe") && !is_session_engine(p))
        .map(|p| p.start)
        .min();

    let mut waste = Waste::default();
    for p in procs {
        if classify::connector_for(&p.name, &p.cmd).is_some()
            && matches!(owner_of(p, &by_pid, &roots), Owner::Orphan)
        {
            waste.orphans_mb += to_mb(p.mem);
            waste.orphan_procs += 1;
        }
    }

    let mut sessions: Vec<SessionView> = Vec::new();
    for (root_pid, id) in &roots {
        let Some(root) = by_pid.get(root_pid) else {
            continue;
        };
        let members = session_members(*root_pid, &by_pid, &children, &roots);
        let mem: u64 = members.iter().map(|p| p.mem).sum();
        let activity = activity_of(id);

        let age_secs = params.now.saturating_sub(root.start);
        let state = if age_secs < NEW_SESSION_SECS {
            "loading"
        } else if activity
            .idle_secs
            .is_some_and(|s| s >= params.idle_threshold_secs)
        {
            "idle"
        } else {
            "active"
        };
        let untouched = state == "active"
            && age_secs >= UNTOUCHED_MIN_AGE_SECS
            && activity
                .idle_secs
                .is_some_and(|idle| idle + UNTOUCHED_SLACK_SECS >= age_secs);

        let mut per_connector: HashMap<&'static str, u64> = HashMap::new();
        for m in &members {
            if let Some(spec) = classify::connector_for(&m.name, &m.cmd) {
                *per_connector.entry(spec.label).or_insert(0) += m.mem;
            }
        }
        let mut connectors: Vec<ConnectorView> = per_connector
            .into_iter()
            .map(|(name, bytes)| {
                let key = CONNECTORS
                    .iter()
                    .find(|c| c.label == name)
                    .map_or("", |c| c.transcript_key);
                let calls = calls_for(&activity, key);
                ConnectorView {
                    name,
                    mb: to_mb(bytes),
                    calls,
                    unused: calls == 0 && state != "loading",
                }
            })
            .collect();
        // Helper processes that may be connector servers we have no entry for. They are listed so
        // their RAM is not hidden, but never flagged unused: some are not connectors at all.
        let others: Vec<&&ProcInfo> = members
            .iter()
            .filter(|m| {
                m.pid != *root_pid
                    && classify::can_host_connector(&m.name)
                    && classify::connector_for(&m.name, &m.cmd).is_none()
            })
            .collect();
        if !others.is_empty() {
            connectors.push(ConnectorView {
                name: classify::OTHER_CONNECTORS,
                mb: to_mb(others.iter().map(|m| m.mem).sum()),
                calls: unmatched_calls(&activity),
                unused: false,
            });
        }
        connectors.sort_by(|a, b| b.mb.cmp(&a.mb).then_with(|| a.name.cmp(b.name)));

        // One bucket per session, in this order, so nothing is counted twice.
        if state == "idle" {
            waste.idle_sessions_mb += to_mb(mem);
        } else if untouched {
            waste.untouched_sessions_mb += to_mb(mem);
        } else if state == "active" {
            waste.unused_connectors_mb += connectors
                .iter()
                .filter(|c| c.unused)
                .map(|c| c.mb)
                .sum::<u64>();
        }

        sessions.push(SessionView {
            label: activity
                .title
                .clone()
                .or_else(|| activity.project.clone())
                .unwrap_or_else(|| "session".to_string()),
            project: activity.project.clone(),
            state,
            origin: origin_of(root.start, app_start, activity.scheduled_task.is_some()),
            scheduled_task: activity.scheduled_task.clone(),
            untouched,
            age_min: age_secs / 60,
            idle_min: activity.idle_secs.map(|s| s / 60),
            mb: to_mb(mem),
            connectors,
        });
    }
    sessions.sort_by(|a, b| b.mb.cmp(&a.mb).then_with(|| a.label.cmp(&b.label)));
    waste.total_mb = waste.unused_connectors_mb
        + waste.idle_sessions_mb
        + waste.untouched_sessions_mb
        + waste.orphans_mb;

    let (groups, hidden) = build_groups(procs, &by_pid, params.docker.as_ref());
    let used = params.total.saturating_sub(params.available);
    let owned_by_programs: u64 = procs.iter().map(|p| p.mem).sum();
    Snapshot {
        at: params.now,
        total_mb: to_mb(params.total),
        used_mb: to_mb(used),
        available_mb: to_mb(params.available),
        monitor_mb: to_mb(params.monitor_mem),
        unattributed_mb: to_mb(used.saturating_sub(owned_by_programs)),
        idle_threshold_h: params.idle_threshold_secs / 3600,
        waste,
        sessions,
        hidden,
        groups,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP_EXE: &str = "C:\\Program Files\\WindowsApps\\Claude_1\\app\\claude.exe";
    const ENGINE_EXE: &str = "C:\\Users\\x\\claude-code\\2.1\\claude.exe";
    const ID: &str = "6d4447d8-bde3-4e76-9e35-5457c6afcef2";

    fn proc_(pid: u32, ppid: Option<u32>, name: &str, exe: &str, cmd: &str, mb: u64) -> ProcInfo {
        ProcInfo {
            pid,
            ppid,
            name: name.into(),
            exe: exe.into(),
            cmd: cmd.into(),
            mem: mb * MB,
            start: 0,
            has_window: false,
            user_session: true,
        }
    }

    fn fixture() -> Vec<ProcInfo> {
        vec![
            proc_(1, None, "claude.exe", APP_EXE, "", 100),
            proc_(
                2,
                Some(1),
                "claude.exe",
                ENGINE_EXE,
                &format!("claude.exe --resume {ID}"),
                300,
            ),
            proc_(3, Some(2), "node.exe", "", "node server-pdf/index.js", 100),
            proc_(
                4,
                Some(2),
                "node.exe",
                "",
                "node server-filesystem/index.js",
                50,
            ),
            // Parent 999 does not exist any more: a real orphan.
            proc_(5, Some(999), "node.exe", "", "node server-pdf/index.js", 80),
            proc_(
                6,
                Some(1),
                "node.exe",
                "",
                "node desktop-commander/index.js",
                90,
            ),
            // Started by another live app (not Claude): not an orphan.
            proc_(
                7,
                Some(8),
                "node.exe",
                "",
                "node mcp-server-fetch/index.js",
                4,
            ),
            proc_(8, None, "SomeApp.exe", "", "", 50),
        ]
    }

    fn params(now: u64) -> Params {
        Params {
            total: 1000 * MB,
            available: 400 * MB,
            now,
            idle_threshold_secs: 3 * 3600,
            monitor_mem: 5 * MB,
            docker: None,
        }
    }

    fn activity(idle: u64) -> impl FnMut(&str) -> Activity {
        move |id| {
            assert_eq!(id, ID);
            Activity {
                counts: HashMap::from([("filesystem".to_string(), 4)]),
                idle_secs: Some(idle),
                project: Some("my-app".into()),
                ..Activity::default()
            }
        }
    }

    fn session(snap: &Snapshot) -> &SessionView {
        assert_eq!(snap.sessions.len(), 1);
        &snap.sessions[0]
    }

    #[test]
    fn flags_unused_connectors_in_an_active_session() {
        let snap = build(&fixture(), &params(3600), &mut activity(60));
        let s = session(&snap);
        assert_eq!(s.state, "active");
        assert_eq!(s.mb, 450);
        let pdf = s
            .connectors
            .iter()
            .find(|c| c.name == "pdf-viewer")
            .unwrap();
        assert!(pdf.unused && pdf.calls == 0 && pdf.mb == 100);
        let files = s
            .connectors
            .iter()
            .find(|c| c.name == "filesystem")
            .unwrap();
        assert!(!files.unused && files.calls == 4);
        assert_eq!(snap.waste.unused_connectors_mb, 100);
        assert_eq!(snap.waste.idle_sessions_mb, 0);
        assert_eq!(snap.waste.untouched_sessions_mb, 0);
    }

    #[test]
    fn only_connectors_whose_parent_died_are_orphans() {
        // pid 6 lives under the app, pid 7 under another live app: neither is an orphan.
        let snap = build(&fixture(), &params(3600), &mut activity(60));
        assert_eq!(snap.waste.orphan_procs, 1);
        assert_eq!(snap.waste.orphans_mb, 80);
        let pdf_group = snap
            .groups
            .iter()
            .find(|g| g.name == "Connector: pdf-viewer")
            .unwrap();
        assert_eq!(pdf_group.mb, 180);
    }

    #[test]
    fn idle_session_counts_whole_and_not_double() {
        let snap = build(&fixture(), &params(10_000), &mut activity(4 * 3600));
        let s = session(&snap);
        assert_eq!(s.state, "idle");
        assert!(!s.untouched, "idle takes priority over untouched");
        assert_eq!(snap.waste.idle_sessions_mb, 450);
        assert_eq!(snap.waste.untouched_sessions_mb, 0);
        assert_eq!(snap.waste.unused_connectors_mb, 0);
        assert_eq!(snap.waste.total_mb, 450 + 80);
    }

    #[test]
    fn new_sessions_are_never_judged() {
        let snap = build(&fixture(), &params(60), &mut activity(10));
        let s = session(&snap);
        assert_eq!(s.state, "loading");
        assert!(!s.untouched);
        assert!(s.connectors.iter().all(|c| !c.unused));
        assert_eq!(snap.waste.unused_connectors_mb, 0);
    }

    #[test]
    fn memory_numbers_use_available_not_free() {
        let snap = build(&fixture(), &params(3600), &mut activity(60));
        assert_eq!(
            (snap.total_mb, snap.used_mb, snap.available_mb),
            (1000, 600, 400)
        );
    }

    #[test]
    fn memory_no_program_owns_is_what_is_left_of_the_used_total() {
        // 600 MB in use; the programs own 100 + 50. The rest is the kernel, drivers and shared memory.
        let procs = vec![
            proc_(1, None, "a.exe", "", "", 100),
            proc_(2, None, "b.exe", "", "", 50),
        ];
        let snap = build(&procs, &params(3600), &mut activity(60));
        assert_eq!(snap.unattributed_mb, 450);
    }

    #[test]
    fn unattributed_memory_never_goes_below_zero() {
        // Programs can add up to more than "in use" (readings are not taken at the same instant).
        let procs = vec![proc_(1, None, "a.exe", "", "", 900)];
        let snap = build(&procs, &params(3600), &mut activity(60));
        assert_eq!(snap.unattributed_mb, 0);
    }

    #[test]
    fn groups_list_their_heaviest_programs() {
        let procs = vec![
            proc_(1, None, "SyncTool.exe", "", "", 30),
            proc_(2, None, "SyncTool.exe", "", "", 40),
            proc_(3, None, "helper-cli.exe", "", "", 50),
        ];
        let snap = build(&procs, &params(3600), &mut activity(0));
        let other = snap
            .groups
            .iter()
            .find(|g| g.name == classify::G_OTHER)
            .unwrap();
        assert_eq!(other.top[0].name, "SyncTool");
        assert_eq!((other.top[0].mb, other.top[0].procs), (70, 2));
        assert!(other.tagged);
    }

    // ---- session origin ----

    fn origin_with(root_start: u64, app_start: u64, scheduled: Option<&str>) -> &'static str {
        let mut procs = fixture();
        procs[0].start = app_start;
        procs[1].start = root_start;
        let task = scheduled.map(str::to_string);
        let snap = build(&procs, &params(root_start + 3600), &mut |_| Activity {
            idle_secs: Some(60),
            scheduled_task: task.clone(),
            ..Activity::default()
        });
        session(&snap).origin
    }

    #[test]
    fn a_session_started_right_after_the_app_was_restored() {
        assert_eq!(origin_with(1_000, 1_000, None), "restored");
        assert_eq!(
            origin_with(1_000 + RESTORE_WINDOW_SECS, 1_000, None),
            "restored"
        );
    }

    #[test]
    fn a_session_started_later_was_opened_by_hand() {
        assert_eq!(
            origin_with(1_000 + RESTORE_WINDOW_SECS + 1, 1_000, None),
            "later"
        );
        // Started before the app (cannot have been restored by it).
        assert_eq!(origin_with(900, 1_000, None), "later");
    }

    #[test]
    fn a_scheduled_task_wins_over_the_timing() {
        assert_eq!(origin_with(1_005, 1_000, Some("daily-report")), "scheduled");
        assert_eq!(origin_with(9_000, 1_000, Some("daily-report")), "scheduled");
    }

    #[test]
    fn without_an_app_process_the_origin_is_later() {
        let mut procs = fixture();
        procs.remove(0);
        procs[0].ppid = None;
        let snap = build(&procs, &params(3600), &mut activity(60));
        assert_eq!(session(&snap).origin, "later");
    }

    #[test]
    fn the_label_is_the_app_title_when_there_is_one() {
        let snap = build(&fixture(), &params(3600), &mut |_| Activity {
            project: Some("my-app".into()),
            title: Some("Refactor the billing module".into()),
            idle_secs: Some(1),
            ..Activity::default()
        });
        let s = session(&snap);
        assert_eq!(s.label, "Refactor the billing module");
        assert_eq!(s.project.as_deref(), Some("my-app"));
        let snap = build(&fixture(), &params(3600), &mut activity(1));
        assert_eq!(session(&snap).label, "my-app");
    }

    // ---- untouched sessions ----

    #[test]
    fn a_session_nobody_wrote_to_since_it_started_is_untouched() {
        // age 3600 s, last transcript write 3600 s ago: nothing since it started.
        let snap = build(&fixture(), &params(3600), &mut activity(3600));
        let s = session(&snap);
        assert!(s.untouched);
        assert_eq!(snap.waste.untouched_sessions_mb, 450);
        assert_eq!(
            snap.waste.unused_connectors_mb, 0,
            "counted once, as a whole session"
        );
        assert_eq!(snap.waste.total_mb, 450 + 80);
    }

    #[test]
    fn the_resume_itself_writing_a_line_does_not_make_it_touched() {
        let snap = build(
            &fixture(),
            &params(3600),
            &mut activity(3600 - UNTOUCHED_SLACK_SECS),
        );
        assert!(session(&snap).untouched);
    }

    #[test]
    fn a_session_written_to_after_it_started_is_not_untouched() {
        let snap = build(&fixture(), &params(3600), &mut activity(60));
        assert!(!session(&snap).untouched);
        let snap = build(
            &fixture(),
            &params(3600),
            &mut activity(3600 - UNTOUCHED_SLACK_SECS - 1),
        );
        assert!(!session(&snap).untouched);
        assert_eq!(snap.waste.untouched_sessions_mb, 0);
    }

    #[test]
    fn a_young_session_is_not_called_untouched_yet() {
        let snap = build(
            &fixture(),
            &params(UNTOUCHED_MIN_AGE_SECS - 1),
            &mut activity(10_000),
        );
        assert!(!session(&snap).untouched);
        let snap = build(
            &fixture(),
            &params(UNTOUCHED_MIN_AGE_SECS),
            &mut activity(10_000),
        );
        assert!(session(&snap).untouched);
    }

    #[test]
    fn a_session_without_a_transcript_is_not_called_untouched() {
        let snap = build(&fixture(), &params(3600), &mut |_| Activity::default());
        let s = session(&snap);
        assert!(!s.untouched);
        assert_eq!(s.idle_min, None);
    }

    // ---- Docker containers ----

    fn docker(list: &[(&str, u64)], age: u64) -> Option<DockerInfo> {
        Some(DockerInfo {
            containers: list
                .iter()
                .map(|(n, mb)| ContainerMem {
                    name: (*n).into(),
                    mb: *mb,
                })
                .collect(),
            age_secs: age,
        })
    }

    fn with_docker(procs: &[ProcInfo], info: Option<DockerInfo>) -> Snapshot {
        let mut p = params(3600);
        p.docker = info;
        build(procs, &p, &mut activity(0))
    }

    #[test]
    fn the_docker_vm_group_lists_each_container_with_the_age_of_the_reading() {
        let procs = vec![proc_(1, None, "vmmemWSL", "", "", 2_000)];
        let info = docker(&[("worker-1", 978), ("db-1", 243)], 12);
        let snap = with_docker(&procs, info);
        let vm = group(&snap, classify::G_WSL).unwrap();
        let names: Vec<(&str, u64)> = vm
            .containers
            .iter()
            .map(|c| (c.name.as_str(), c.mb))
            .collect();
        assert_eq!(names, vec![("worker-1", 978), ("db-1", 243)]);
        assert_eq!(vm.containers_age_s, Some(12));
        assert_eq!(
            vm.mb, 2_000,
            "the VM's own size is not changed by the reading"
        );
    }

    #[test]
    fn containers_are_only_attached_to_the_vm_group_and_only_when_docker_answered() {
        let procs = vec![
            proc_(1, None, "vmmemWSL", "", "", 2_000),
            proc_(2, None, "Docker Desktop.exe", "", "", 300),
        ];
        let snap = with_docker(&procs, docker(&[("x", 10)], 1));
        let ui = group(&snap, classify::G_DOCKER_UI).unwrap();
        assert!(ui.containers.is_empty() && ui.containers_age_s.is_none());
        for info in [None, docker(&[], 5)] {
            let snap = with_docker(&procs, info);
            let vm = group(&snap, classify::G_WSL).unwrap();
            assert!(vm.containers.is_empty() && vm.containers_age_s.is_none());
        }
    }

    // ---- connectors the table does not know ----

    #[test]
    fn unknown_helper_processes_get_a_generic_connector_row_that_is_never_flagged() {
        let mut procs = fixture();
        procs.push(proc_(
            20,
            Some(2),
            "node.exe",
            "",
            "node my-private-mcp/index.js",
            40,
        ));
        procs.push(proc_(21, Some(2), "python.exe", "", "python server.py", 25));
        let snap = build(&procs, &params(3600), &mut |_| Activity {
            counts: HashMap::from([
                ("filesystem".to_string(), 4),
                ("my-private-mcp".to_string(), 7),
            ]),
            idle_secs: Some(60),
            ..Activity::default()
        });
        let s = session(&snap);
        let other = s
            .connectors
            .iter()
            .find(|c| c.name == classify::OTHER_CONNECTORS)
            .unwrap();
        assert_eq!(other.mb, 65);
        assert_eq!(other.calls, 7, "only the calls the table cannot place");
        assert!(!other.unused);
        assert_eq!(s.mb, 450 + 65, "their RAM still counts for the session");
        assert_eq!(
            snap.waste.unused_connectors_mb, 100,
            "unrecognised processes never count as waste"
        );
    }

    #[test]
    fn no_generic_row_when_every_helper_is_recognised() {
        let snap = build(&fixture(), &params(3600), &mut activity(60));
        assert!(
            session(&snap)
                .connectors
                .iter()
                .all(|c| c.name != classify::OTHER_CONNECTORS)
        );
    }

    // ---- WebView2 split by app ----

    fn webview(pid: u32, host_flag: &str, mb: u64) -> ProcInfo {
        proc_(
            pid,
            None,
            "msedgewebview2.exe",
            "C:\\Program Files\\Edge\\msedgewebview2.exe",
            &format!("msedgewebview2.exe --type=renderer --webview-exe-name={host_flag}"),
            mb,
        )
    }

    fn group<'a>(snap: &'a Snapshot, name: &str) -> Option<&'a GroupView> {
        snap.groups.iter().find(|g| g.name == name)
    }

    #[test]
    fn webview2_is_split_into_one_group_per_host_app() {
        let procs = vec![
            webview(1, "ms-teams.exe", 600),
            webview(2, "ms-teams.exe", 300),
            webview(3, "SearchHost.exe", 400),
            // helper without the flag but with the Teams data folder
            proc_(
                4,
                None,
                "msedgewebview2.exe",
                "",
                "crashpad --user-data-dir=C:\\Users\\x\\AppData\\Local\\Packages\\MSTeams_8wekyb3d8bbwe\\LocalCache\\EBWebView",
                10,
            ),
            // nothing identifies this one
            proc_(
                5,
                None,
                "msedgewebview2.exe",
                "",
                "msedgewebview2.exe --type=utility",
                50,
            ),
            // the Edge browser itself is not a WebView2
            proc_(
                6,
                None,
                "msedge.exe",
                "C:\\Program Files\\Edge\\msedge.exe",
                "",
                700,
            ),
        ];
        let snap = build(&procs, &params(3600), &mut activity(0));
        assert_eq!(
            group(&snap, "WebView2 · Teams").map(|g| (g.mb, g.procs)),
            Some((910, 3))
        );
        assert_eq!(
            group(&snap, "WebView2 · Windows Search").map(|g| g.mb),
            Some(400)
        );
        assert_eq!(
            group(&snap, classify::G_WEBVIEW_OTHER).map(|g| g.mb),
            Some(50)
        );
        assert_eq!(group(&snap, classify::G_EDGE).map(|g| g.mb), Some(700));
        assert!(
            group(&snap, "Edge / WebView2").is_none(),
            "the mixed group no longer exists"
        );
    }

    #[test]
    fn webview2_groups_are_not_watched_for_hidden_programs() {
        let procs = vec![webview(1, "ms-teams.exe", 600)];
        let snap = build(&procs, &params(3600), &mut activity(0));
        let teams = group(&snap, "WebView2 · Teams").unwrap();
        assert!(!teams.tagged);
        assert!(snap.hidden.is_empty());
    }

    // ---- hidden programs ----

    const USER_EXE: &str = "C:\\Users\\x\\AppData\\Local\\Programs\\SyncTool\\SyncTool.exe";

    fn hidden_names(procs: &[ProcInfo]) -> Vec<String> {
        let snap = build(procs, &params(3600), &mut activity(0));
        snap.hidden.iter().map(|h| h.name.clone()).collect()
    }

    #[test]
    fn lists_user_programs_that_have_no_window() {
        let procs = vec![
            proc_(1, Some(999), "SyncTool.exe", USER_EXE, "", 100),
            proc_(2, Some(1), "SyncTool.exe", USER_EXE, "", 30),
        ];
        let snap = build(&procs, &params(3600), &mut activity(0));
        assert_eq!(snap.hidden.len(), 1);
        let h = &snap.hidden[0];
        assert_eq!((h.name.as_str(), h.mb, h.procs), ("SyncTool", 130, 2));
        assert!(h.no_parent, "the main process lost its parent");
        assert_eq!(h.group, classify::G_OTHER);
    }

    #[test]
    fn a_program_with_a_visible_window_is_not_hidden() {
        let procs = vec![
            ProcInfo {
                has_window: true,
                ..proc_(1, None, "Notepad.exe", "C:\\x\\Notepad.exe", "", 100)
            },
            proc_(2, Some(1), "Notepad.exe", "C:\\x\\Notepad.exe", "", 50),
        ];
        assert!(
            hidden_names(&procs).is_empty(),
            "one windowed process is enough"
        );
    }

    #[test]
    fn services_and_windows_programs_are_not_hidden() {
        let procs = vec![
            // service session
            ProcInfo {
                user_session: false,
                ..proc_(
                    1,
                    None,
                    "nvcontainer.exe",
                    "C:\\Program Files\\NVIDIA\\nvcontainer.exe",
                    "",
                    100,
                )
            },
            // under the Windows folder
            proc_(
                2,
                None,
                "WmiPrvSE.exe",
                "C:\\WINDOWS\\system32\\wbem\\WmiPrvSE.exe",
                "",
                100,
            ),
            // a group where "no window" is normal
            proc_(
                3,
                None,
                "svchost.exe",
                "C:\\Windows\\System32\\svchost.exe",
                "",
                100,
            ),
            proc_(
                4,
                None,
                "msedgewebview2.exe",
                "C:\\Program Files\\Edge\\msedgewebview2.exe",
                "",
                100,
            ),
            proc_(5, None, "conhost.exe", "C:\\x\\conhost.exe", "", 100),
        ];
        assert!(hidden_names(&procs).is_empty());
    }

    #[test]
    fn light_programs_are_not_worth_listing_and_the_list_is_ordered_and_capped() {
        let mut procs = vec![proc_(1, None, "Tiny.exe", USER_EXE, "", HIDDEN_MIN_MB - 1)];
        for i in 0..(HIDDEN_LIMIT as u32 + 3) {
            procs.push(proc_(
                10 + i,
                None,
                &format!("App{i:02}.exe"),
                USER_EXE,
                "",
                30 + u64::from(i),
            ));
        }
        let names = hidden_names(&procs);
        assert_eq!(names.len(), HIDDEN_LIMIT);
        assert!(!names.contains(&"Tiny".to_string()));
        assert_eq!(names[0], "App12", "heaviest first");
    }

    #[test]
    fn groups_expose_the_window_and_parent_flags_of_their_programs() {
        let procs = vec![ProcInfo {
            has_window: true,
            ..proc_(1, Some(999), "Notepad.exe", "C:\\x\\Notepad.exe", "", 50)
        }];
        let snap = build(&procs, &params(3600), &mut activity(0));
        let other = snap
            .groups
            .iter()
            .find(|g| g.name == classify::G_OTHER)
            .unwrap();
        assert!(other.top[0].windowed && other.top[0].no_parent);
        let snap = build(&fixture(), &params(3600), &mut activity(60));
        let windows = snap
            .groups
            .iter()
            .find(|g| g.name == classify::G_APP)
            .unwrap();
        assert!(!windows.tagged);
    }
}
