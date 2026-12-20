//! Reads the desktop app's own session records (`local_*.json`) to learn a session's real title
//! and whether it was started by a scheduled task (`scheduledTaskId`).
//!
//! A record is matched to a live session by its `cliSessionId` (the id in `--resume <id>`).
//! Only those two fields are ever read out; nothing else from a record is kept or served.

use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How many snapshots to wait before looking again for a record that was not found,
/// or for a title that was still missing.
const RETRY_EVERY_ROUNDS: u32 = 12;
const MAX_TITLE_CHARS: usize = 80;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordInfo {
    pub title: Option<String>,
    pub scheduled_task: Option<String>,
}

/// Returns the record's info only if `cliSessionId` is exactly `cli_id`.
/// (The id also appears inside lists of older ids, so a plain text match is not enough.)
pub fn parse_record(text: &str, cli_id: &str) -> Option<RecordInfo> {
    if !text.contains(cli_id) {
        return None;
    }
    let value: Value = serde_json::from_str(text).ok()?;
    if value.get("cliSessionId")?.as_str()? != cli_id {
        return None;
    }
    let field = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    Some(RecordInfo {
        title: field("title").map(|t| t.chars().take(MAX_TITLE_CHARS).collect()),
        scheduled_task: field("scheduledTaskId").map(str::to_string),
    })
}

fn subdirs(path: &Path) -> Vec<PathBuf> {
    fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        })
        .unwrap_or_default()
}

/// Every `local_*.json` under `<root>/claude_*/claude-code-sessions/<account>/<org>/`, newest first.
fn record_files(root: &Path) -> Vec<(SystemTime, PathBuf)> {
    let mut files = Vec::new();
    let apps = subdirs(root).into_iter().filter(|p| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("claude_"))
    });
    for app in apps {
        for account in subdirs(&app.join("claude-code-sessions")) {
            for org in subdirs(&account) {
                let Ok(entries) = fs::read_dir(&org) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with("local_") && name.ends_with(".json") {
                        let modified = entry
                            .metadata()
                            .and_then(|m| m.modified())
                            .unwrap_or(SystemTime::UNIX_EPOCH);
                        files.push((modified, path));
                    }
                }
            }
        }
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    files
}

pub struct RecordIndex {
    root: PathBuf,
    /// session id -> (info, round when it was read)
    found: HashMap<String, (RecordInfo, u32)>,
    /// session id -> round of the last failed search
    missed: HashMap<String, u32>,
    round: u32,
}

impl RecordIndex {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            found: HashMap::new(),
            missed: HashMap::new(),
            round: 0,
        }
    }

    fn due(&self, since: u32) -> bool {
        self.round.saturating_sub(since) >= RETRY_EVERY_ROUNDS
    }

    pub fn lookup(&mut self, id: &str) -> Option<RecordInfo> {
        if let Some((info, read_at)) = self.found.get(id) {
            // The app titles a session after its first reply, so retry while the title is missing.
            if info.title.is_some() || !self.due(*read_at) {
                return Some(info.clone());
            }
        } else if self.missed.get(id).is_some_and(|&at| !self.due(at)) {
            return None;
        }
        for (_, path) in record_files(&self.root) {
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            if let Some(info) = parse_record(&text, id) {
                self.missed.remove(id);
                self.found
                    .insert(id.to_string(), (info.clone(), self.round));
                return Some(info);
            }
        }
        match self.found.get_mut(id) {
            Some(entry) => {
                entry.1 = self.round;
                Some(entry.0.clone())
            }
            None => {
                self.missed.insert(id.to_string(), self.round);
                None
            }
        }
    }

    /// Call once per snapshot.
    pub fn end_round(&mut self) {
        self.round += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "6d4447d8-bde3-4e76-9e35-5457c6afcef2";
    const OTHER: &str = "11111111-2222-3333-4444-555555555555";

    fn record(cli: &str, extra: &str) -> String {
        format!(r#"{{"cliSessionId":"{cli}","cliSessionIdsLeftSinceAnswer":["{OTHER}"]{extra}}}"#)
    }

    #[test]
    fn reads_title_and_scheduled_task_of_the_matching_record() {
        let text = record(
            ID,
            r#","title":"  Weekly digest ","scheduledTaskId":"daily-report""#,
        );
        let info = parse_record(&text, ID).unwrap();
        assert_eq!(info.title.as_deref(), Some("Weekly digest"));
        assert_eq!(info.scheduled_task.as_deref(), Some("daily-report"));
    }

    #[test]
    fn a_normal_session_has_no_scheduled_task_and_long_titles_are_cut() {
        let long = "x".repeat(200);
        let text = record(ID, &format!(r#","title":"{long}""#));
        let info = parse_record(&text, ID).unwrap();
        assert_eq!(info.scheduled_task, None);
        assert_eq!(info.title.unwrap().chars().count(), MAX_TITLE_CHARS);
    }

    #[test]
    fn an_id_that_only_appears_in_the_old_ids_list_does_not_match() {
        let text = record(OTHER, r#","title":"not this one","scheduledTaskId":"nope""#);
        assert_eq!(parse_record(&text, ID), None);
        assert_eq!(
            parse_record(&text, OTHER)
                .unwrap()
                .scheduled_task
                .as_deref(),
            Some("nope")
        );
        assert_eq!(parse_record("not json but has the id 6d4447d8", ID), None);
    }

    fn app_tree(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("ram-monitor-rec-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(
            root.join("claude_abc")
                .join("claude-code-sessions")
                .join("acct")
                .join("org"),
        )
        .unwrap();
        root
    }

    fn org(root: &Path) -> PathBuf {
        root.join("claude_abc")
            .join("claude-code-sessions")
            .join("acct")
            .join("org")
    }

    #[test]
    fn finds_a_record_in_the_nested_layout_and_ignores_other_files() {
        let root = app_tree("find");
        fs::write(
            org(&root).join("local_a.json"),
            record(OTHER, r#","title":"other""#),
        )
        .unwrap();
        fs::write(
            org(&root).join("local_b.json"),
            record(ID, r#","title":"mine""#),
        )
        .unwrap();
        fs::write(
            org(&root).join("notes.json"),
            record(ID, r#","title":"wrong file""#),
        )
        .unwrap();
        let mut index = RecordIndex::new(root.clone());
        assert_eq!(index.lookup(ID).unwrap().title.as_deref(), Some("mine"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_miss_is_not_retried_every_round_but_is_retried_later() {
        let root = app_tree("retry");
        let mut index = RecordIndex::new(root.clone());
        assert_eq!(index.lookup(ID), None);
        fs::write(
            org(&root).join("local_b.json"),
            record(ID, r#","title":"late""#),
        )
        .unwrap();
        assert_eq!(index.lookup(ID), None, "same round: must not rescan");
        for _ in 0..RETRY_EVERY_ROUNDS - 1 {
            index.end_round();
            assert_eq!(index.lookup(ID), None, "still inside the retry window");
        }
        index.end_round();
        assert_eq!(index.lookup(ID).unwrap().title.as_deref(), Some("late"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_found_record_without_title_is_read_again_until_it_has_one() {
        let root = app_tree("title");
        let file = org(&root).join("local_b.json");
        fs::write(&file, record(ID, "")).unwrap();
        let mut index = RecordIndex::new(root.clone());
        assert_eq!(index.lookup(ID).unwrap().title, None);
        fs::write(&file, record(ID, r#","title":"now titled""#)).unwrap();
        assert_eq!(index.lookup(ID).unwrap().title, None, "not yet due");
        for _ in 0..RETRY_EVERY_ROUNDS {
            index.end_round();
        }
        assert_eq!(
            index.lookup(ID).unwrap().title.as_deref(),
            Some("now titled")
        );
        let _ = fs::remove_dir_all(&root);
    }
}
