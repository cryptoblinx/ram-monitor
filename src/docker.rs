//! RAM used by each Docker container, read in the background.
//!
//! `docker stats` takes 1 to 5 seconds, far too slow for the screen's refresh, so a small thread
//! runs it every 30 seconds, only while Docker is on, and the screen always shows the latest
//! reading together with its age.

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How often `docker stats` is run while Docker is on.
const READ_EVERY: Duration = Duration::from_secs(30);
/// Longest we wait for `docker stats` before giving up on that reading.
const READ_TIMEOUT: Duration = Duration::from_secs(20);
/// How often the thread checks whether it should read (so it reacts quickly when Docker starts).
const POLL: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq)]
pub struct ContainerMem {
    pub name: String,
    pub mb: u64,
}

/// "1.066GiB", "243.7MiB", "512KiB", "3B" (also the decimal kB/MB/GB) -> MiB.
fn parse_size_mb(text: &str) -> Option<f64> {
    let text = text.trim();
    let split = text.find(|c: char| c.is_ascii_alphabetic())?;
    let (number, unit) = text.split_at(split);
    let value: f64 = number.trim().parse().ok()?;
    let mib = match unit.trim() {
        "B" => value / 1_048_576.0,
        "KiB" => value / 1024.0,
        "MiB" => value,
        "GiB" => value * 1024.0,
        "kB" => value * 1000.0 / 1_048_576.0,
        "MB" => value * 1_000_000.0 / 1_048_576.0,
        "GB" => value * 1_000_000_000.0 / 1_048_576.0,
        _ => return None,
    };
    Some(mib)
}

/// Parses the output of `docker stats --no-stream --format "{{.Name}}|{{.MemUsage}}"`, heaviest first.
/// Lines that are not `name|used / limit` (warnings, blanks) are ignored.
pub fn parse_stats(output: &str) -> Vec<ContainerMem> {
    let mut containers: Vec<ContainerMem> = output
        .lines()
        .filter_map(|line| {
            let (name, usage) = line.split_once('|')?;
            let used = usage.split('/').next()?;
            let name = name.trim();
            if name.is_empty() {
                return None;
            }
            Some(ContainerMem {
                name: name.to_string(),
                mb: parse_size_mb(used)?.round() as u64,
            })
        })
        .collect();
    containers.sort_by(|a, b| b.mb.cmp(&a.mb).then_with(|| a.name.cmp(&b.name)));
    containers
}

/// Runs a command with a time limit and returns its output, or `None` if it failed or took too long.
fn run_with_timeout(mut command: Command, limit: Duration) -> Option<String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flashes over the screen
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait().ok()? {
            Some(status) if status.success() => break,
            Some(_) => return None,
            None if started.elapsed() >= limit => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            None => thread::sleep(Duration::from_millis(100)),
        }
    }
    let mut text = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut text).ok()?;
    Some(text)
}

fn read_once() -> Option<Vec<ContainerMem>> {
    let mut command = Command::new("docker");
    command.args([
        "stats",
        "--no-stream",
        "--format",
        "{{.Name}}|{{.MemUsage}}",
    ]);
    run_with_timeout(command, READ_TIMEOUT).map(|out| parse_stats(&out))
}

struct Report {
    taken: Instant,
    containers: Vec<ContainerMem>,
}

pub struct DockerWatcher {
    latest: Arc<Mutex<Option<Report>>>,
    active: Arc<AtomicBool>,
}

impl DockerWatcher {
    pub fn start() -> Self {
        let latest: Arc<Mutex<Option<Report>>> = Arc::new(Mutex::new(None));
        let active = Arc::new(AtomicBool::new(false));
        let (shared, flag) = (Arc::clone(&latest), Arc::clone(&active));
        thread::spawn(move || {
            let mut last_read: Option<Instant> = None;
            loop {
                thread::sleep(POLL);
                if !flag.load(Ordering::Relaxed) {
                    if let Ok(mut slot) = shared.lock() {
                        *slot = None; // Docker is off: nothing to show
                    }
                    last_read = None;
                    continue;
                }
                if last_read.is_some_and(|t| t.elapsed() < READ_EVERY) {
                    continue;
                }
                last_read = Some(Instant::now());
                let report = read_once().map(|containers| Report {
                    taken: Instant::now(),
                    containers,
                });
                if let Ok(mut slot) = shared.lock() {
                    *slot = report;
                }
            }
        });
        Self { latest, active }
    }

    /// Tell the thread whether Docker looks to be running (it does not read while it is off).
    pub fn set_active(&self, on: bool) {
        self.active.store(on, Ordering::Relaxed);
    }

    /// The last reading and how many seconds old it is.
    pub fn latest(&self) -> Option<(Vec<ContainerMem>, u64)> {
        let slot = self.latest.lock().ok()?;
        slot.as_ref()
            .map(|r| (r.containers.clone(), r.taken.elapsed().as_secs()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "cache-1|3.102MiB / 11.68GiB\n\
        worker-1|978.1MiB / 1.5GiB\n\
        web-1|1.066GiB / 2GiB\n\
        tiny|100KiB / 1GiB\n";

    #[test]
    fn parses_every_unit_and_sorts_the_heaviest_first() {
        let c = parse_stats(SAMPLE);
        let list: Vec<(&str, u64)> = c.iter().map(|x| (x.name.as_str(), x.mb)).collect();
        assert_eq!(
            list,
            vec![
                ("web-1", 1_092),
                ("worker-1", 978),
                ("cache-1", 3),
                ("tiny", 0)
            ]
        );
    }

    #[test]
    fn decimal_units_and_plain_bytes_are_converted_too() {
        assert_eq!(parse_size_mb("1048576B"), Some(1.0));
        assert_eq!(parse_size_mb("2048kB").map(|v| v.round()), Some(2.0));
        assert_eq!(parse_size_mb("500MB").map(|v| v.round()), Some(477.0));
        assert_eq!(parse_size_mb("1GB").map(|v| v.round()), Some(954.0));
        assert_eq!(parse_size_mb("  12.5MiB "), Some(12.5));
    }

    #[test]
    fn junk_lines_are_ignored_not_fatal() {
        let out = "WARNING: something\n\nno-pipe-here\n|1MiB / 2MiB\nname|garbage / 1GiB\nok|10MiB / 1GiB\nname2|5 / 1GiB\n";
        let c = parse_stats(out);
        assert_eq!(
            c,
            vec![ContainerMem {
                name: "ok".into(),
                mb: 10
            }]
        );
        assert!(parse_stats("").is_empty());
        assert_eq!(parse_size_mb("abc"), None);
        assert_eq!(parse_size_mb("12XB"), None);
    }

    #[cfg(windows)]
    fn cmd(script: &str) -> Command {
        let mut c = Command::new("cmd");
        c.args(["/C", script]);
        c
    }

    #[cfg(windows)]
    #[test]
    fn a_command_that_finishes_returns_its_output() {
        let out = run_with_timeout(cmd("echo hello"), Duration::from_secs(10)).unwrap();
        assert_eq!(out.trim(), "hello");
    }

    #[cfg(windows)]
    #[test]
    fn a_command_that_runs_too_long_is_killed_and_reports_nothing() {
        let started = Instant::now();
        let out = run_with_timeout(cmd("ping -n 20 127.0.0.1 >nul"), Duration::from_millis(500));
        assert_eq!(out, None);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "it must not wait for the command"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_failing_command_or_a_missing_program_reports_nothing() {
        assert_eq!(
            run_with_timeout(cmd("exit 3"), Duration::from_secs(10)),
            None
        );
        let missing = Command::new("definitely-not-a-real-program-xyz");
        assert_eq!(run_with_timeout(missing, Duration::from_secs(2)), None);
    }

    #[test]
    fn the_watcher_reports_nothing_while_docker_is_off() {
        let watcher = DockerWatcher::start();
        watcher.set_active(false);
        thread::sleep(Duration::from_millis(1_300));
        assert!(watcher.latest().is_none());
    }
}
