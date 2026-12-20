//! The live console screen: alternate screen, a redraw every second, a fresh reading every
//! five seconds, and the keys. All the content comes from `view.rs`.
//!
//! The terminal is always put back as it was: on quit, on error and even on a panic.

use crate::collect::Collector;
use crate::view::{self, Action, Layout, Line, Style, UiState};
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::style::{Attribute, Color, Print, ResetColor, SetAttribute, SetForegroundColor};
use crossterm::terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen};
use crossterm::{execute, queue};
use std::io::{self, BufWriter, Write};
use std::time::{Duration, Instant};

/// How often the system is read again.
const REFRESH: Duration = Duration::from_secs(5);
/// How often the screen is redrawn (keeps "N s ago" moving) while nothing else happens.
const TICK: Duration = Duration::from_secs(1);
const MIN_COLS: u16 = 40;
const MIN_ROWS: u16 = 8;

enum Command {
    Quit,
    Refresh,
    Act(Action),
}

fn map_key(key: KeyEvent) -> Option<Command> {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return matches!(key.code, KeyCode::Char('c' | 'C')).then_some(Command::Quit);
    }
    Some(match key.code {
        KeyCode::Char('q' | 'Q') | KeyCode::Esc => Command::Quit,
        KeyCode::Char('r' | 'R') => Command::Refresh,
        KeyCode::Up | KeyCode::Char('k') => Command::Act(Action::Up),
        KeyCode::Down | KeyCode::Char('j') => Command::Act(Action::Down),
        KeyCode::PageUp => Command::Act(Action::PageUp),
        KeyCode::PageDown => Command::Act(Action::PageDown),
        KeyCode::Home => Command::Act(Action::Home),
        KeyCode::End => Command::Act(Action::End),
        KeyCode::Enter | KeyCode::Char(' ') => Command::Act(Action::Toggle),
        _ => return None,
    })
}

fn restore_terminal() {
    let _ = execute!(io::stdout(), Show, LeaveAlternateScreen);
    let _ = terminal::disable_raw_mode();
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        if let Err(e) = execute!(io::stdout(), EnterAlternateScreen, Hide) {
            let _ = terminal::disable_raw_mode();
            return Err(e);
        }
        // Release builds abort on panic (no unwinding), so Drop would never run: restore first.
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            previous(info);
        }));
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

fn attrs(style: Style) -> (Option<Color>, bool) {
    match style {
        Style::Plain => (None, false),
        Style::Dim => (Some(Color::DarkGrey), false),
        Style::Heading => (Some(Color::Grey), true),
        Style::Accent => (Some(Color::Yellow), false),
        Style::Ok => (Some(Color::Green), false),
        Style::Alert => (Some(Color::Red), true),
        Style::Bold => (None, true),
    }
}

fn draw_line(out: &mut impl Write, line: &Line, width: usize) -> io::Result<()> {
    if line.selected {
        queue!(out, SetAttribute(Attribute::Reverse))?;
    }
    let mut used = 0;
    for seg in &line.segs {
        if used >= width {
            break;
        }
        let text: String = seg.text.chars().take(width - used).collect();
        used += text.chars().count();
        let (color, bold) = attrs(seg.style);
        if let Some(color) = color {
            queue!(out, SetForegroundColor(color))?;
        }
        if bold {
            queue!(out, SetAttribute(Attribute::Bold))?;
        }
        queue!(out, Print(text), ResetColor)?;
        if bold {
            queue!(out, SetAttribute(Attribute::NormalIntensity))?;
        }
    }
    if line.selected && used < width {
        queue!(out, Print(" ".repeat(width - used)))?;
    }
    queue!(
        out,
        SetAttribute(Attribute::Reset),
        Clear(ClearType::UntilNewLine)
    )
}

/// Rows left for the scrollable part: everything except the pinned header and the footer.
pub fn body_height(layout: &Layout, rows: u16) -> usize {
    (rows as usize).saturating_sub(layout.pinned.len() + 1)
}

fn draw(
    out: &mut impl Write,
    layout: &Layout,
    scroll: usize,
    cols: u16,
    rows: u16,
) -> io::Result<()> {
    let width = cols as usize;
    let mut row = 0u16;
    for line in &layout.pinned {
        queue!(out, MoveTo(0, row))?;
        draw_line(out, line, width)?;
        row += 1;
    }
    for line in layout
        .body
        .iter()
        .skip(scroll)
        .take(body_height(layout, rows))
    {
        queue!(out, MoveTo(0, row))?;
        draw_line(out, line, width)?;
        row += 1;
    }
    while row + 1 < rows {
        queue!(out, MoveTo(0, row), Clear(ClearType::CurrentLine))?;
        row += 1;
    }
    // Stay out of the very last column of the last row: writing there can scroll the screen.
    queue!(out, MoveTo(0, rows.saturating_sub(1)))?;
    draw_line(out, &layout.footer, width.saturating_sub(1))?;
    out.flush()
}

fn draw_message(out: &mut impl Write, message: &str) -> io::Result<()> {
    queue!(out, Clear(ClearType::All), MoveTo(0, 0), Print(message))?;
    out.flush()
}

pub fn run(mut collector: Collector, idle_secs: u64) -> io::Result<()> {
    let _guard = TerminalGuard::enter()?;
    let mut out = BufWriter::with_capacity(1 << 16, io::stdout());

    draw_message(&mut out, "Reading the system...")?;
    let mut snapshot = collector.snapshot(idle_secs);
    let mut taken = Instant::now();
    let mut ui = UiState::default();

    loop {
        if taken.elapsed() >= REFRESH {
            snapshot = collector.snapshot(idle_secs);
            taken = Instant::now();
        }
        let (cols, rows) = terminal::size()?;
        let layout = view::layout(&snapshot, &ui, cols as usize, taken.elapsed().as_secs());
        let view_h = body_height(&layout, rows);
        ui.follow(&layout, view_h);

        if cols < MIN_COLS || rows < MIN_ROWS {
            draw_message(&mut out, "Window too small: make it larger. (q to quit)")?;
        } else {
            draw(&mut out, &layout, ui.scroll, cols, rows)?;
        }

        let wait = REFRESH.saturating_sub(taken.elapsed()).min(TICK);
        if !event::poll(wait)? {
            continue;
        }
        match event::read()? {
            Event::Key(key) if key.kind != KeyEventKind::Release => match map_key(key) {
                Some(Command::Quit) => return Ok(()),
                Some(Command::Refresh) => taken = Instant::now() - REFRESH,
                Some(Command::Act(action)) => ui.apply(action, &layout, view_h),
                None => {}
            },
            _ => {} // resize and the rest: the next loop redraws with the new size
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn command_name(c: Option<Command>) -> &'static str {
        match c {
            None => "none",
            Some(Command::Quit) => "quit",
            Some(Command::Refresh) => "refresh",
            Some(Command::Act(Action::Up)) => "up",
            Some(Command::Act(Action::Down)) => "down",
            Some(Command::Act(Action::PageUp)) => "pageup",
            Some(Command::Act(Action::PageDown)) => "pagedown",
            Some(Command::Act(Action::Home)) => "home",
            Some(Command::Act(Action::End)) => "end",
            Some(Command::Act(Action::Toggle)) => "toggle",
        }
    }

    #[test]
    fn keys_map_to_the_documented_commands() {
        let none = KeyModifiers::NONE;
        let cases = [
            (KeyCode::Char('q'), none, "quit"),
            (KeyCode::Char('Q'), none, "quit"),
            (KeyCode::Esc, none, "quit"),
            (KeyCode::Char('c'), KeyModifiers::CONTROL, "quit"),
            (KeyCode::Char('r'), none, "refresh"),
            (KeyCode::Up, none, "up"),
            (KeyCode::Char('k'), none, "up"),
            (KeyCode::Down, none, "down"),
            (KeyCode::Char('j'), none, "down"),
            (KeyCode::PageUp, none, "pageup"),
            (KeyCode::PageDown, none, "pagedown"),
            (KeyCode::Home, none, "home"),
            (KeyCode::End, none, "end"),
            (KeyCode::Enter, none, "toggle"),
            (KeyCode::Char(' '), none, "toggle"),
        ];
        for (code, modifiers, expected) in cases {
            assert_eq!(
                command_name(map_key(key(code, modifiers))),
                expected,
                "{code:?}"
            );
        }
    }

    #[test]
    fn other_keys_and_control_combinations_do_nothing() {
        assert_eq!(
            command_name(map_key(key(KeyCode::Char('x'), KeyModifiers::NONE))),
            "none"
        );
        assert_eq!(
            command_name(map_key(key(KeyCode::F(5), KeyModifiers::NONE))),
            "none"
        );
        // Ctrl+Q or Ctrl+R must not quit or refresh by accident.
        assert_eq!(
            command_name(map_key(key(KeyCode::Char('q'), KeyModifiers::CONTROL))),
            "none"
        );
        assert_eq!(
            command_name(map_key(key(KeyCode::Char('r'), KeyModifiers::CONTROL))),
            "none"
        );
    }

    fn sample_layout() -> Layout {
        let line = |t: &str| Line {
            segs: vec![view::Seg {
                text: t.into(),
                style: Style::Plain,
            }],
            item: None,
            selected: false,
        };
        Layout {
            pinned: vec![line("a"), line("b")],
            body: (0..40).map(|i| line(&format!("row {i}"))).collect(),
            footer: line("footer"),
            item_lines: vec![],
            item_keys: vec![],
        }
    }

    #[test]
    fn the_body_gets_the_rows_left_after_the_header_and_footer() {
        let l = sample_layout();
        assert_eq!(body_height(&l, 30), 27);
        assert_eq!(body_height(&l, 2), 0, "never underflows");
    }

    #[test]
    fn drawing_fills_the_screen_and_crops_to_its_width() {
        let l = sample_layout();
        let mut out: Vec<u8> = Vec::new();
        draw(&mut out, &l, 5, 20, 10).unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(
            // 10 rows = 2 pinned + 7 body + 1 footer: a body scrolled to 5 shows rows 5 to 11.
            text.contains("row 5") && text.contains("row 11"),
            "scrolled body is drawn"
        );
        assert!(
            !text.contains("row 4") && !text.contains("row 12"),
            "outside the window is not drawn"
        );
        assert!(text.contains("footer"));
        let mut tiny: Vec<u8> = Vec::new();
        draw(&mut tiny, &l, 0, 3, 10).unwrap();
        assert!(
            !String::from_utf8_lossy(&tiny).contains("row 0"),
            "text is cut to the width"
        );
    }
}
