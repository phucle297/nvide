//! The emulated screen: program output in, an NRPC pane out.

use alacritty_terminal::{
    event::{Event, EventListener},
    grid::{Dimensions, Scroll},
    term::{cell::Flags, color::Colors, Config, Osc52, Term, TermMode},
    vte::ansi::{Color, CursorShape, NamedColor, Processor, Rgb},
};
use nvide_ipc::schema::{ColoredSpan, KeyCode, KeyRequest, Pane, Span, ViewSize};
use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Instant,
};

/// A program can put any number of combining marks on one cell, and the time to shape a line grows
/// with their square. No script needs more than a few.
const MAX_MARKS: usize = 8;
const HISTORY_LINES: usize = 10_000;
const MAX_TITLE_CHARS: usize = 200;
/// The UI's own text and background colors, for reversed text and for programs that ask.
const FOREGROUND: u32 = 0xFFEE_F1FF;
const BACKGROUND: u32 = 0xFF35_3842;
const ANSI_COLORS: [u32; 16] = [
    0xFF45_4B5E,
    0xFFF0_7178,
    0xFFA5_D78C,
    0xFFF0_CD78,
    0xFF82_AAFF,
    0xFFC8_96FA,
    0xFF7F_D7E1,
    0xFFD0_D5E5,
    0xFF80_8A9E,
    0xFFFF_8B92,
    0xFFBD_EBA5,
    0xFFFF_DF8F,
    0xFF9F_C1FF,
    0xFFDC_B4FF,
    0xFF9B_EAF2,
    0xFFFF_FFFF,
];

#[derive(Clone, Copy)]
struct Size {
    rows: usize,
    columns: usize,
}

impl Size {
    /// The emulator needs room for one double-width character.
    fn of(size: ViewSize) -> Self {
        Self {
            rows: size.rows.max(1).into(),
            columns: size.columns.max(2).into(),
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

/// What the emulator says while it reads output. It never touches the clipboard.
#[derive(Clone, Default)]
struct Events(Arc<Mutex<Collected>>);

impl Events {
    fn lock(&self) -> MutexGuard<'_, Collected> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
struct Collected {
    replies: Vec<u8>,
    title: String,
}

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        let mut collected = self.lock();
        match event {
            Event::PtyWrite(text) => collected.replies.extend(text.into_bytes()),
            Event::ColorRequest(index, format) => {
                let color = palette(index, &Colors::default());
                let [_, r, g, b] = color.to_be_bytes();
                collected
                    .replies
                    .extend(format(Rgb { r, g, b }).into_bytes());
            }
            Event::Title(title) => {
                collected.title = title.chars().take(MAX_TITLE_CHARS).collect();
            }
            Event::ResetTitle => collected.title.clear(),
            _ => {}
        }
    }
}

pub struct Screen {
    term: Term<Events>,
    parser: Processor,
    events: Events,
}

impl Screen {
    pub fn new(size: ViewSize) -> Self {
        let events = Events::default();
        let config = Config {
            scrolling_history: HISTORY_LINES,
            osc52: Osc52::Disabled,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &Size::of(size), events.clone()),
            parser: Processor::new(),
            events,
        }
    }

    /// Reads program output and returns what the emulator answers to the program.
    pub fn feed(&mut self, output: &[u8]) -> Vec<u8> {
        for &byte in output {
            self.parser.advance(&mut self.term, byte);
        }
        std::mem::take(&mut self.events.lock().replies)
    }

    pub fn resize(&mut self, size: ViewSize) {
        self.term.resize(Size::of(size));
    }

    pub fn title(&self) -> String {
        self.events.lock().title.clone()
    }

    /// The bytes a key sends to the program. Page keys scroll the history of a plain screen instead.
    pub fn key(&mut self, key: &KeyRequest) -> Vec<u8> {
        let mode = *self.term.mode();
        let scroll = match key.code {
            KeyCode::PageUp if !mode.contains(TermMode::ALT_SCREEN) => Scroll::PageUp,
            KeyCode::PageDown if !mode.contains(TermMode::ALT_SCREEN) => Scroll::PageDown,
            _ => {
                self.term.scroll_display(Scroll::Bottom);
                return encode(key, mode.contains(TermMode::APP_CURSOR));
            }
        };
        self.term.scroll_display(scroll);
        Vec::new()
    }

    /// Draws the visible lines. Spans count characters, because a wide character is one of them.
    pub fn draw(&mut self) -> Pane {
        let held_until = self.parser.sync_timeout().sync_timeout();
        if held_until.is_some_and(|until| until <= Instant::now()) {
            // The program asked for a pause in drawing and did not end it in time.
            self.parser.stop_sync(&mut self.term);
        }
        let content = self.term.renderable_content();
        let mut pane = Pane {
            lines: vec![String::new(); self.term.screen_lines()],
            ..Pane::default()
        };
        let mut column = 0_usize;
        for cell in content.display_iter {
            let row = (cell.point.line.0 + content.display_offset as i32) as usize;
            let Some(line) = pane.lines.get_mut(row) else {
                continue;
            };
            if cell.point.column.0 == 0 {
                column = 0;
            }
            if cell.point == content.cursor.point && content.cursor.shape != CursorShape::Hidden {
                let column = if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    column.saturating_sub(1)
                } else {
                    column
                };
                pane.cursors.push(span(row, column, column + 1));
            }
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let start = column;
            let hidden = cell.flags.contains(Flags::HIDDEN) || cell.c.is_control();
            line.push(if hidden { ' ' } else { cell.c });
            column += 1;
            for &c in cell.zerowidth().unwrap_or_default().iter().take(MAX_MARKS) {
                line.push(c);
                column += 1;
            }
            let mut foreground = resolve(cell.fg, content.colors);
            let mut background = resolve(cell.bg, content.colors);
            if cell.flags.contains(Flags::INVERSE) {
                let or_default = |color, default| if color == 0 { default } else { color };
                (foreground, background) = (
                    or_default(background, BACKGROUND),
                    or_default(foreground, FOREGROUND),
                );
            }
            if foreground == 0 && background == 0 {
                continue;
            }
            let colored = ColoredSpan {
                span: span(row, start, column),
                foreground,
                background,
            };
            match pane.colors.last_mut() {
                Some(last)
                    if (last.span.row, last.span.end) == (colored.span.row, colored.span.start)
                        && (last.foreground, last.background) == (foreground, background) =>
                {
                    last.span.end = colored.span.end;
                }
                _ => pane.colors.push(colored),
            }
        }
        for line in &mut pane.lines {
            line.truncate(line.trim_end_matches(' ').len());
        }
        pane
    }
}

fn span(row: usize, start: usize, end: usize) -> Span {
    let cell = |value| u16::try_from(value).unwrap_or(u16::MAX);
    Span {
        row: cell(row),
        start: cell(start),
        end: cell(end),
    }
}

/// A cell color, or 0 for the default foreground or background.
fn resolve(color: Color, colors: &Colors) -> u32 {
    match color {
        Color::Spec(rgb) => opaque(rgb),
        Color::Indexed(index) => palette(index.into(), colors),
        Color::Named(
            name @ (NamedColor::Foreground
            | NamedColor::BrightForeground
            | NamedColor::DimForeground
            | NamedColor::Background),
        ) => colors[name as usize].map_or(0, opaque),
        Color::Named(name) => palette(name as usize, colors),
    }
}

fn opaque(rgb: Rgb) -> u32 {
    u32::from_be_bytes([0xFF, rgb.r, rgb.g, rgb.b])
}

/// The color at an xterm palette index, unless the program changed it.
fn palette(index: usize, colors: &Colors) -> u32 {
    if let Some(rgb) = colors[index] {
        return opaque(rgb);
    }
    let level = |step: usize| if step == 0 { 0 } else { 55 + 40 * step as u8 };
    match index {
        0..=15 => ANSI_COLORS[index],
        16..=231 => {
            let cube = index - 16;
            opaque(Rgb {
                r: level(cube / 36),
                g: level(cube / 6 % 6),
                b: level(cube % 6),
            })
        }
        232..=255 => {
            let gray = 8 + 10 * (index - 232) as u8;
            opaque(Rgb {
                r: gray,
                g: gray,
                b: gray,
            })
        }
        // The dim colors follow the special ones.
        259..=266 => ANSI_COLORS[index - 259],
        257 => BACKGROUND,
        _ => FOREGROUND,
    }
}

fn encode(key: &KeyRequest, application_cursor: bool) -> Vec<u8> {
    let cursor = |letter: char| {
        let prefix = if application_cursor { 'O' } else { '[' };
        format!("\x1b{prefix}{letter}").into_bytes()
    };
    match key.code {
        KeyCode::Text if key.ctrl => key.text.chars().flat_map(control).collect(),
        KeyCode::Text => key.text.clone().into_bytes(),
        KeyCode::Enter => b"\r".to_vec(),
        KeyCode::Tab => b"\t".to_vec(),
        KeyCode::Backspace => b"\x7f".to_vec(),
        KeyCode::Escape => b"\x1b".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::Up => cursor('A'),
        KeyCode::Down => cursor('B'),
        KeyCode::Right => cursor('C'),
        KeyCode::Left => cursor('D'),
        KeyCode::Home => cursor('H'),
        KeyCode::End => cursor('F'),
    }
}

/// The control character a terminal sends for `Ctrl` with a character.
fn control(c: char) -> Vec<u8> {
    match c {
        ' ' => vec![0],
        '/' => vec![0x1f],
        '?' => vec![0x7f],
        '@'..='_' | 'a'..='z' => vec![c as u8 & 0x1f],
        _ => c.to_string().into_bytes(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(rows: u16, columns: u16, output: &str) -> Screen {
        let mut screen = Screen::new(ViewSize { rows, columns });
        screen.feed(output.as_bytes());
        screen
    }

    fn key(code: KeyCode, text: &str, ctrl: bool) -> KeyRequest {
        KeyRequest {
            trace_id: 0,
            size: ViewSize {
                rows: 1,
                columns: 1,
            },
            code,
            text: text.to_owned(),
            ctrl,
        }
    }

    #[test]
    fn output_matches_its_golden_screen() {
        // Text, carriage return, cursor movement, erase, wrapping, and tabs.
        let output = "abc\r\ndefgh\rX\x1b[3;2Hhi\x1b[1;2H\x1b[K\x1b[4;1H0123456789ab\ttab";
        let pane = screen(6, 10, output).draw();
        assert_eq!(
            pane.lines,
            ["a", "Xefgh", " hi", "0123456789", "ab      ta", "b"]
        );
        assert_eq!(pane.cursors, [span(5, 1, 2)]);
        assert!(pane.colors.is_empty());
    }

    #[test]
    fn colors_and_wide_characters_match_their_golden_spans() {
        let output = "\x1b[31mre\x1b[1md\x1b[0m \x1b[48;5;21m日本\x1b[0mx\x1b[38;2;1;2;3me\u{301}\
                      \x1b[0m\x1b[7m!\x1b[0m\x1b[?25l";
        let pane = screen(1, 20, output).draw();
        assert_eq!(pane.lines, ["red 日本xe\u{301}!"]);
        let color = |start, end, foreground, background| ColoredSpan {
            span: span(0, start, end),
            foreground,
            background,
        };
        assert_eq!(
            pane.colors,
            [
                color(0, 3, ANSI_COLORS[1], 0),
                color(4, 6, 0, 0xFF00_00FF),
                color(7, 9, 0xFF01_0203, 0),
                color(9, 10, BACKGROUND, FOREGROUND),
            ]
        );
        assert!(pane.cursors.is_empty(), "the program hid the cursor");
    }

    #[test]
    fn a_cell_shows_only_a_few_of_many_marks() {
        let output = format!("a{}b", "\u{301}".repeat(50_000));
        let pane = screen(1, 9, &output).draw();
        assert_eq!(pane.lines, [format!("a{}b", "\u{301}".repeat(MAX_MARKS))]);
        assert_eq!(pane.cursors, [span(0, MAX_MARKS + 2, MAX_MARKS + 3)]);
    }

    #[test]
    fn history_scrolls_and_the_alternate_screen_gets_page_keys() {
        let mut screen = screen(2, 5, "1\r\n2\r\n3\r\n4");
        assert_eq!(screen.draw().lines, ["3", "4"]);
        assert!(screen.key(&key(KeyCode::PageUp, "", false)).is_empty());
        assert_eq!(screen.draw().lines, ["1", "2"]);
        assert!(screen.draw().cursors.is_empty());
        assert_eq!(screen.key(&key(KeyCode::Text, "é", false)), "é".as_bytes());
        assert_eq!(screen.draw().lines, ["3", "4"], "typing returns to the end");

        screen.feed(b"\x1b[?1049h\x1b[Hfull");
        assert_eq!(screen.draw().lines, ["full", ""]);
        assert_eq!(screen.key(&key(KeyCode::PageUp, "", false)), b"\x1b[5~");
        screen.feed(b"\x1b[?1049l");
        assert_eq!(screen.draw().lines, ["3", "4"]);
    }

    #[test]
    fn programs_get_answers_and_keys_in_the_mode_they_chose() {
        let mut screen = screen(3, 9, "ab");
        assert_eq!(screen.feed(b"\x1b[6n"), b"\x1b[1;3R");
        assert!(screen
            .feed(b"\x1b]11;?\x07")
            .starts_with(b"\x1b]11;rgb:3535/3838/4242"));
        screen.feed(b"\x1b]0;my title\x07");
        assert_eq!(screen.title(), "my title");

        assert_eq!(screen.key(&key(KeyCode::Up, "", false)), b"\x1b[A");
        screen.feed(b"\x1b[?1h");
        assert_eq!(screen.key(&key(KeyCode::Up, "", false)), b"\x1bOA");
        assert_eq!(screen.key(&key(KeyCode::Text, "c", true)), [3]);
        assert_eq!(screen.key(&key(KeyCode::Text, "[ ", true)), [0x1b, 0]);
        assert_eq!(screen.key(&key(KeyCode::Enter, "", false)), b"\r");
    }

    #[test]
    fn any_output_and_size_is_safe() {
        let mut state = 9_u64;
        let mut screen = screen(4, 8, "");
        for round in 0..400_u16 {
            let output: Vec<u8> = (0..64)
                .map(|_| {
                    state = state
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1);
                    let byte = (state >> 40) as u8;
                    // Escape sequences are rare in plain noise, so start them often.
                    match byte % 8 {
                        0 => 0x1b,
                        1 => b'[',
                        2 => b'0' + byte / 32,
                        3 => 0xe6,
                        _ => byte,
                    }
                })
                .collect();
            screen.feed(&output);
            screen.resize(ViewSize {
                rows: round % 7,
                columns: round % 11,
            });
            let pane = screen.draw();
            for (row, line) in pane.lines.iter().enumerate() {
                assert!(line.chars().all(|c| !c.is_control()), "{row}: {line:?}");
            }
        }
    }
}
