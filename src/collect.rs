//! The only module that reads the system: processes (sysinfo), windows, transcript files and the
//! desktop app's session records.

use crate::classify;
use crate::docker::DockerWatcher;
use crate::records::RecordIndex;
use crate::snapshot::{self, Activity, DockerInfo, Params, ProcInfo, Snapshot};
use crate::transcripts::TranscriptCache;
use crate::windows_info::{self, ProcMem};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind, get_current_pid};

/// How long the one-shot modes wait for the first Docker reading.
const DOCKER_WAIT: Duration = Duration::from_secs(8);

/// Finds what is known about live sessions: their transcripts (MCP usage, idleness) and the app's
/// own record (title, scheduled task).
struct SessionSources {
    projects: PathBuf,
    cache: TranscriptCache,
    /// session id -> (main transcript, project label)
    paths: HashMap<String, (PathBuf, String)>,
    followed: Vec<PathBuf>,
    records: RecordIndex,
}

impl SessionSources {
    fn new(projects: PathBuf, app_data: PathBuf) -> Self {
        Self {
            projects,
            cache: TranscriptCache::default(),
            paths: HashMap::new(),
            followed: Vec::new(),
            records: RecordIndex::new(app_data),
        }
    }

    fn locate(&mut self, id: &str) -> Option<(PathBuf, String)> {
        if let Some(found) = self.paths.get(id) {
            return Some(found.clone());
        }
        let file_name = format!("{id}.jsonl");
        for entry in std::fs::read_dir(&self.projects).ok()?.flatten() {
            let candidate = entry.path().join(&file_name);
            if candidate.is_file() {
                let label = classify::project_label(&entry.file_name().to_string_lossy());
                self.paths
                    .insert(id.to_string(), (candidate.clone(), label.clone()));
                return Some((candidate, label));
            }
        }
        None
    }

    fn transcript_activity(&mut self, id: &str) -> Option<Activity> {
        let (main, project) = self.locate(id)?;
        let mut files = vec![main.clone()];
        if let Some(dir) = main.parent() {
            collect_jsonl(&dir.join(id).join("subagents"), &mut files);
        }

        let mut counts: HashMap<String, u32> = HashMap::new();
        let mut newest: Option<SystemTime> = None;
        for file in &files {
            if let Some(file_counts) = self.cache.update(file) {
                for (server, n) in file_counts {
                    *counts.entry(server.clone()).or_insert(0) += n;
                }
            }
            if let Ok(modified) = std::fs::metadata(file).and_then(|m| m.modified()) {
                newest = Some(newest.map_or(modified, |n| n.max(modified)));
            }
            self.followed.push(file.clone());
        }
        let idle_secs = newest
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .map(|d| d.as_secs());
        Some(Activity {
            counts,
            idle_secs,
            project: Some(project),
            ..Activity::default()
        })
    }

    fn activity(&mut self, id: &str) -> Activity {
        let mut activity = self.transcript_activity(id).unwrap_or_default();
        if let Some(record) = self.records.lookup(id) {
            activity.title = record.title;
            activity.scheduled_task = record.scheduled_task;
        }
        activity
    }

    /// Call after each snapshot: stop caching files of sessions that are gone.
    fn finish_round(&mut self) {
        let keep = std::mem::take(&mut self.followed);
        self.cache.retain(&keep);
        self.paths.retain(|_, (main, _)| keep.contains(main));
        self.records.end_round();
    }
}

fn collect_jsonl(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    out.extend(
        entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl")),
    );
}

fn env_path(var: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_default()
}

pub struct Collector {
    sys: System,
    sources: SessionSources,
    docker: DockerWatcher,
    docker_on: bool,
}

/// The RAM a process is charged with: its private memory from Windows' own process list, the
/// same figure Task Manager shows. Working sets (what `sysinfo` reports) count shared pages once
/// per process, so adding them up gave more than the PC had in use. `sysinfo`'s figure is only
/// the fallback for a process the list does not have.
fn pick_memory(reported: u64, from_windows_list: Option<ProcMem>) -> u64 {
    from_windows_list.map_or(reported, |m| m.private)
}

/// Docker is considered on when its backend or the WSL virtual machine is running.
fn docker_running(procs: &[ProcInfo]) -> bool {
    procs.iter().any(|p| {
        let name = p.name.to_ascii_lowercase();
        name == "com.docker.backend.exe" || name.starts_with("vmmem")
    })
}

impl Collector {
    pub fn new() -> Result<Self, sysinfo::Error> {
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .unwrap_or_default();
        Ok(Self {
            sys: System::new()?,
            sources: SessionSources::new(
                home.join(".claude").join("projects"),
                env_path("LOCALAPPDATA").join("Claude-Data"),
            ),
            docker: DockerWatcher::start(),
            docker_on: false,
        })
    }

    /// Like `snapshot`, but when Docker is on it waits (up to a few seconds) for the first
    /// per-container reading. For the one-shot modes, which would otherwise print without it.
    pub fn snapshot_with_docker(&mut self, idle_threshold_secs: u64) -> Snapshot {
        let first = self.snapshot(idle_threshold_secs);
        if !self.docker_on {
            return first;
        }
        let deadline = Instant::now() + DOCKER_WAIT;
        while self.docker.latest().is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(200));
        }
        self.snapshot(idle_threshold_secs)
    }

    pub fn snapshot(&mut self, idle_threshold_secs: u64) -> Snapshot {
        self.sys.refresh_memory();
        let kind = ProcessRefreshKind::nothing()
            .with_memory()
            .with_cmd(UpdateKind::OnlyIfNotSet)
            .with_exe(UpdateKind::OnlyIfNotSet);
        self.sys
            .refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
        let windowed = windows_info::pids_with_visible_windows();
        let listed = windows_info::process_memory();

        let procs: Vec<ProcInfo> = self
            .sys
            .processes()
            .values()
            .map(|p| {
                let name = p.name().to_string_lossy().into_owned();
                // Command lines are read only for programs that can matter, and only to classify.
                let cmd = if classify::needs_cmdline(&name) {
                    p.cmd()
                        .iter()
                        .map(|s| s.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join(" ")
                } else {
                    String::new()
                };
                let pid = p.pid().as_u32();
                ProcInfo {
                    pid,
                    ppid: p.parent().map(|pp| pp.as_u32()),
                    exe: p
                        .exe()
                        .map(|e| e.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    name,
                    cmd,
                    mem: pick_memory(p.memory(), listed.get(&pid).copied()),
                    start: p.start_time(),
                    has_window: windowed.contains(&pid),
                    // Session 0 is where Windows services run; user apps live in session 1 or higher.
                    user_session: p.session_id().is_some_and(|s| s.as_u32() != 0),
                }
            })
            .collect();

        let monitor_mem = get_current_pid()
            .ok()
            .and_then(|pid| self.sys.process(pid))
            .map_or(0, |p| {
                pick_memory(p.memory(), listed.get(&p.pid().as_u32()).copied())
            });
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.docker_on = docker_running(&procs);
        self.docker.set_active(self.docker_on);
        let params = Params {
            total: self.sys.total_memory(),
            available: self.sys.available_memory(),
            now,
            idle_threshold_secs,
            monitor_mem,
            docker: self
                .docker
                .latest()
                .map(|(containers, age_secs)| DockerInfo {
                    containers,
                    age_secs,
                }),
        };

        let sources = &mut self.sources;
        let snap = snapshot::build(&procs, &params, &mut |id| sources.activity(id));
        self.sources.finish_round();
        snap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc_named(name: &str) -> ProcInfo {
        ProcInfo {
            pid: 1,
            ppid: None,
            name: name.into(),
            exe: String::new(),
            cmd: String::new(),
            mem: 0,
            start: 0,
            has_window: false,
            user_session: true,
        }
    }

    fn listed(working_set: u64, private: u64) -> Option<ProcMem> {
        Some(ProcMem {
            working_set,
            private,
        })
    }

    #[test]
    fn private_memory_from_windows_list_wins_over_the_working_set() {
        assert_eq!(
            pick_memory(900, listed(900, 300)),
            300,
            "shared pages must not be counted once per process"
        );
        assert_eq!(
            pick_memory(0, listed(2_000_000_000, 2_000_000_000)),
            2_000_000_000,
            "the WSL VM, which sysinfo cannot open"
        );
        assert_eq!(
            pick_memory(40, listed(40, 0)),
            0,
            "a process that owns nothing private counts as nothing"
        );
    }

    #[test]
    fn without_the_windows_list_the_working_set_is_the_best_there_is() {
        assert_eq!(pick_memory(7, None), 7);
        assert_eq!(pick_memory(0, None), 0);
    }

    #[test]
    fn docker_counts_as_on_with_its_backend_or_the_wsl_vm() {
        assert!(docker_running(&[proc_named("vmmemWSL")]));
        assert!(docker_running(&[proc_named("com.docker.backend.exe")]));
        assert!(docker_running(&[
            proc_named("chrome.exe"),
            proc_named("Vmmem")
        ]));
        assert!(!docker_running(&[
            proc_named("Docker Desktop.exe"),
            proc_named("chrome.exe")
        ]));
        assert!(!docker_running(&[]));
    }
}
