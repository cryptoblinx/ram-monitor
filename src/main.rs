//! ram-monitor: a tiny, read-only live screen for the console that shows what is using RAM and
//! what is wasted when many Claude Code sessions are open. See docs/design.md for the design.

mod classify;
mod collect;
mod docker;
mod records;
mod snapshot;
mod transcripts;
mod tui;
mod view;
mod windows_info;

use std::io::IsTerminal;
use std::process::ExitCode;

const DEFAULT_IDLE_HOURS: u64 = 3;
const FRAME_WIDTH: usize = 100;

const USAGE: &str = "ram-monitor - a read-only RAM screen for the console\n\n\
Usage: ram-monitor [--idle-hours N] [--once | --frame [--open]]\n\n\
  (no options)    live screen: arrows move, Enter opens, r refreshes, q quits\n\
  --idle-hours N  hours without activity before a session counts as idle (default 3)\n\
  --once          print one snapshot as JSON and exit\n\
  --frame         print the screen as plain text and exit; with --open, everything expanded\n";

#[derive(Default)]
struct Args {
    idle_hours: Option<u64>,
    once: bool,
    frame: bool,
    open: bool,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let mut parsed = Args::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--once" => parsed.once = true,
            "--frame" => parsed.frame = true,
            "--open" => parsed.open = true,
            "--idle-hours" => parsed.idle_hours = Some(number(args.next(), "--idle-hours")?),
            "-h" | "--help" => return Ok(None),
            other => return Err(format!("unknown option: {other}")),
        }
    }
    if parsed.once && parsed.frame {
        return Err("--once and --frame cannot be used together".to_string());
    }
    if parsed.open && !parsed.frame {
        return Err("--open can only be used with --frame".to_string());
    }
    Ok(Some(parsed))
}

fn number<T: std::str::FromStr>(value: Option<String>, flag: &str) -> Result<T, String> {
    value
        .ok_or_else(|| format!("{flag} needs a value"))?
        .parse()
        .map_err(|_| format!("{flag} needs a number"))
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(Some(args)) => args,
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("{message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    let idle_secs = args.idle_hours.unwrap_or(DEFAULT_IDLE_HOURS) * 3600;
    let mut collector = match collect::Collector::new() {
        Ok(collector) => collector,
        Err(e) => {
            eprintln!("could not read the system: {e}");
            return ExitCode::FAILURE;
        }
    };

    if args.once {
        let snap = collector.snapshot_with_docker(idle_secs);
        return match serde_json::to_string_pretty(&snap) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("could not serialise the snapshot: {e}");
                ExitCode::FAILURE
            }
        };
    }

    if args.frame {
        let snap = collector.snapshot_with_docker(idle_secs);
        let mut ui = view::UiState::default();
        if args.open {
            ui.expanded = view::layout(&snap, &ui, FRAME_WIDTH, 0)
                .item_keys
                .into_iter()
                .collect();
        }
        println!(
            "{}",
            view::render_plain(&view::layout(&snap, &ui, FRAME_WIDTH, 0))
        );
        return ExitCode::SUCCESS;
    }

    if !std::io::stdout().is_terminal() {
        eprintln!(
            "The live screen needs a console. Use --frame (text) or --once (JSON) to redirect the output."
        );
        return ExitCode::from(2);
    }
    match tui::run(collector, idle_secs) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("screen error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Option<Args>, String> {
        parse_args(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn no_arguments_means_the_live_screen() {
        let a = parse(&[]).unwrap().unwrap();
        assert!(!a.once && !a.frame && !a.open && a.idle_hours.is_none());
    }

    #[test]
    fn options_are_parsed_and_bad_combinations_are_refused() {
        let a = parse(&["--frame", "--open", "--idle-hours", "5"])
            .unwrap()
            .unwrap();
        assert!(a.frame && a.open && a.idle_hours == Some(5));
        assert!(parse(&["--once"]).unwrap().unwrap().once);
        assert!(parse(&["--help"]).unwrap().is_none());
        assert!(parse(&["--once", "--frame"]).is_err());
        assert!(parse(&["--open"]).is_err());
        assert!(
            parse(&["--port", "7821"]).is_err(),
            "there is no web page and no port"
        );
        assert!(parse(&["--idle-hours"]).is_err());
        assert!(parse(&["--idle-hours", "abc"]).is_err());
    }
}
