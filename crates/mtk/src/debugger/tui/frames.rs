//! The performance view: how long the last frames took, on what, and what
//! was rebuilt for them.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::time::Duration;

use crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::{keep_end, render_card};
use crate::debugger::{FrameReport, Rebuild, RebuildCause};

/// How many frames are kept.
const HISTORY: usize = 1000;
/// The time a frame has on a 60 Hz screen.
const BUDGET: f32 = 1000.0 / 60.0;
/// The graph's height stands for at least, and at most, these milliseconds.
const SCALE: (f32, f32) = (20.0, 50.0);

const FAST: Color = Color::Green;
const SLOW: Color = Color::Red;
const WAIT: Color = Color::DarkGray;
const NOT_DRAWN: Color = Color::Magenta;

/// The frames, oldest first. While one is selected no other comes in, so that
/// it stays in place.
#[derive(Default)]
pub(super) struct FramesView {
    frames: VecDeque<FrameReport>,
    selected: Option<usize>,
    graph: Rect,
}

impl FramesView {
    pub(super) fn push(&mut self, frame: FrameReport) {
        if self.selected.is_none() {
            if self.frames.len() == HISTORY {
                self.frames.pop_front();
            }
            self.frames.push_back(frame);
        }
    }

    pub(super) fn is_paused(&self) -> bool {
        self.selected.is_some()
    }

    pub(super) fn on_key(&mut self, key: KeyCode) {
        match key {
            KeyCode::Left | KeyCode::Char('h') => self.step(false, |_| true),
            KeyCode::Right | KeyCode::Char('l') => self.step(true, |_| true),
            KeyCode::Char('n') => self.step(true, FrameReport::is_slow),
            KeyCode::Char('N') => self.step(false, FrameReport::is_slow),
            KeyCode::Esc => self.selected = None,
            KeyCode::Char('x') => *self = Self::default(),
            _ => {}
        }
    }

    /// Selects the nearest frame that is `wanted`, after or before the one
    /// selected. From the live view, both start with the newest.
    fn step(&mut self, forward: bool, wanted: impl Fn(&FrameReport) -> bool) {
        let len = self.frames.len();
        let wanted = |i: &usize| wanted(&self.frames[*i]);
        let found = match self.selected {
            Some(i) if forward => (i + 1..len).find(wanted),
            Some(i) => (0..i).rev().find(wanted),
            None => (0..len).rev().find(wanted),
        };
        self.selected = found.or(self.selected);
    }

    /// Selects the frame drawn at this place of the terminal.
    pub(super) fn click(&mut self, at: Position) {
        if self.graph.contains(at) {
            let i = self.first_shown() + usize::from(at.x - self.graph.x);
            if i < self.frames.len() {
                self.selected = Some(i);
            }
        }
    }

    /// The graph shows the newest frames, or further back to the selected one.
    fn first_shown(&self) -> usize {
        let newest = self
            .frames
            .len()
            .saturating_sub(usize::from(self.graph.width));
        self.selected.map_or(newest, |i| i.min(newest))
    }

    pub(super) fn render(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(4),
                Constraint::Percentage(40),
                Constraint::Min(5),
            ])
            .split(area);
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
            .split(rows[2]);

        // Of the selected frame, or of all together.
        let (one, all);
        let (shown, whose): (&[&FrameReport], _) = match self.selected {
            Some(i) => {
                one = [&self.frames[i]];
                (&one, "this frame")
            }
            None => {
                all = self.frames.iter().collect::<Vec<_>>();
                (&all, "average")
            }
        };
        let width = |area: Rect| usize::from(area.width.saturating_sub(2));
        let summary = match self.selected {
            Some(i) => {
                let back = self.frames.len() - 1 - i;
                let which = match back {
                    0 => " Last frame ".to_string(),
                    1 => " 1 frame before the last ".to_string(),
                    _ => format!(" {back} frames before the last "),
                };
                (which, frame_lines(&self.frames[i]))
            }
            None => (
                format!(" Last {} frames ", self.frames.len()),
                summary_lines(shown),
            ),
        };
        let times = time_lines(shown, width(columns[0]));
        let causes = cause_lines(shown, width(columns[1]), self.selected.is_some());

        render_card(f, rows[0], &summary.0, summary.1);
        render_card(f, columns[0], &format!(" Time, {whose} "), times);
        render_card(f, columns[1], " Rebuilds ", causes);

        let graph = rows[1];
        self.graph = Rect {
            x: graph.x + 1,
            y: graph.y + 1,
            width: graph.width.saturating_sub(2),
            height: graph.height.saturating_sub(2),
        };
        let (scale, lines) = self.graph_lines();
        render_card(
            f,
            graph,
            &format!(" Work per frame, up to {scale:.0} ms (line: 16.7 ms) "),
            lines,
        );
    }

    /// The graph, a column for each frame, and its height in milliseconds.
    fn graph_lines(&self) -> (f32, Vec<Line<'static>>) {
        let first = self.first_shown();
        let shown = || {
            self.frames
                .iter()
                .enumerate()
                .skip(first)
                .take(usize::from(self.graph.width))
        };
        let highest = shown()
            .map(|(_, f)| ms(f.work + f.wait))
            .fold(0.0, f32::max);
        let scale = highest.clamp(SCALE.0, SCALE.1);
        let height = usize::from(self.graph.height);
        let eighths = |v: f32| (v / scale * height as f32 * 8.0).round() as usize;
        let budget_row = (BUDGET / scale * height as f32) as usize;

        let lines = (0..height)
            .rev()
            .map(|row| {
                let cell = |(i, frame): (usize, &FrameReport)| {
                    // Even the shortest frame shows.
                    let work = eighths(ms(frame.work)).max(1);
                    let total = eighths(ms(frame.work + frame.wait)).max(work);
                    let filled = |up_to: usize| up_to.saturating_sub(row * 8).min(8);
                    let color = if frame.painted.is_none() {
                        NOT_DRAWN
                    } else if frame.is_slow() {
                        SLOW
                    } else {
                        FAST
                    };
                    let (text, mut style) = match (filled(work), filled(total)) {
                        (0, 0) if row == budget_row => ('┄', Style::default().fg(WAIT)),
                        (0, 0) => (' ', Style::default()),
                        (0, wait) => (block(wait), Style::default().fg(WAIT)),
                        (work, 8) if work < 8 => (block(work), Style::default().fg(color).bg(WAIT)),
                        (work, _) => (block(work), Style::default().fg(color)),
                    };
                    if self.selected == Some(i) {
                        style = style.add_modifier(Modifier::REVERSED);
                    }
                    Span::styled(text.to_string(), style)
                };
                Line::from(shown().map(cell).collect::<Vec<_>>())
            })
            .collect();
        (scale, lines)
    }
}

/// A block filled from the bottom by `eighths`, from 1 to 8.
fn block(eighths: usize) -> char {
    ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][eighths.clamp(1, 8) - 1]
}

fn ms(d: Duration) -> f32 {
    d.as_secs_f32() * 1000.0
}

fn dim(text: impl Into<Cow<'static, str>>) -> Span<'static> {
    Span::styled(text, Style::default().fg(Color::DarkGray))
}

fn bold(text: impl Into<Cow<'static, str>>) -> Span<'static> {
    Span::styled(text, Style::default().add_modifier(Modifier::BOLD))
}

fn average(times: impl Iterator<Item = Duration>) -> Option<Duration> {
    let (sum, count) = times.fold((Duration::ZERO, 0), |(sum, n), d| (sum + d, n + 1));
    (count > 0).then(|| sum / count)
}

fn summary_lines(frames: &[&FrameReport]) -> Vec<Line<'static>> {
    let drawn = || frames.iter().filter(|f| f.painted.is_some());
    let Some(work) = average(drawn().map(|f| f.work)) else {
        return vec![Line::from(dim(
            "No frame yet: the window draws only when something changes",
        ))];
    };
    let worst = drawn().map(|f| f.work).max().unwrap_or_default();
    let slow = drawn().filter(|f| f.is_slow()).count();
    let mut first = vec![
        dim("Work "),
        bold(format!("{:.1} ms", ms(work))),
        dim(" average, "),
        bold(format!("{:.1} ms", ms(worst))),
        dim(" at worst   Slow "),
        Span::styled(
            slow.to_string(),
            Style::default()
                .fg(if slow > 0 { SLOW } else { FAST })
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(gpu) = average(drawn().filter_map(|f| f.gpu)) {
        first.extend([dim("   GPU "), bold(format!("{:.1} ms", ms(gpu)))]);
    }
    let mut second = Vec::new();
    // The last second or so, to follow what happens now. The median: a pause
    // between two animations is not a slow frame.
    let mut gaps: Vec<_> = drawn().rev().take(60).filter_map(|f| f.gap).collect();
    gaps.sort();
    if let Some(gap) = gaps.get(gaps.len() / 2).copied() {
        second.extend([
            dim("Typically "),
            bold(format!("{:.1} ms", ms(gap))),
            dim(" apart   "),
        ]);
    }
    let painted = drawn().filter_map(|f| f.painted).sum::<f32>() / drawn().count() as f32;
    second.extend([dim("Painted again "), bold(percent(painted))]);
    let useless = frames.len() - drawn().count();
    if useless > 0 {
        second.extend([
            dim("   Rebuilt without a change to show "),
            Span::styled(useless.to_string(), Style::default().fg(NOT_DRAWN)),
        ]);
    }
    vec![Line::from(first), Line::from(second)]
}

fn frame_lines(frame: &FrameReport) -> Vec<Line<'static>> {
    let mut first = vec![
        dim("Work "),
        Span::styled(
            format!("{:.1} ms", ms(frame.work)),
            Style::default()
                .fg(if frame.is_slow() { SLOW } else { FAST })
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(gpu) = frame.gpu {
        first.extend([dim("   GPU "), bold(format!("{:.1} ms", ms(gpu)))]);
    }
    first.push(match frame.gap {
        Some(gap) => dim(format!("   {:.1} ms after the last one", ms(gap))),
        None => dim("   After a rest"),
    });
    let second = match frame.painted {
        Some(painted) => vec![dim("Painted again "), bold(percent(painted))],
        None => vec![Span::styled(
            "Not drawn: nothing looked different",
            Style::default().fg(NOT_DRAWN),
        )],
    };
    vec![Line::from(first), Line::from(second)]
}

fn percent(v: f32) -> String {
    let v = v * 100.0;
    if v > 0.0 && v < 1.0 {
        "<1%".into()
    } else {
        format!("{v:.0}%")
    }
}

/// The frames' average time in each stage, with bars to compare them.
fn time_lines(frames: &[&FrameReport], width: usize) -> Vec<Line<'static>> {
    let drawn: Vec<_> = if frames.len() > 1 {
        let drawn = frames.iter().filter(|f| f.painted.is_some());
        drawn.copied().collect()
    } else {
        frames.to_vec()
    };
    let Some(count) = u32::try_from(drawn.len()).ok().filter(|n| *n > 0) else {
        return Vec::new();
    };
    // In the order of their first sight, summed.
    let mut stages: Vec<(&'static str, Duration)> = vec![("events", Duration::ZERO)];
    let mut gpu_stages: Vec<(&'static str, Duration)> = Vec::new();
    let mut wait = Duration::ZERO;
    let add = |to: &mut Vec<(&'static str, Duration)>, name, took| match to
        .iter_mut()
        .find(|(n, _)| *n == name)
    {
        Some((_, sum)) => *sum += took,
        None => to.push((name, took)),
    };
    let mut gpu_count = 0;
    for frame in &drawn {
        add(&mut stages, "events", frame.events);
        for (name, took) in &frame.stages {
            add(&mut stages, name, *took);
        }
        for (name, took) in &frame.gpu_stages {
            add(&mut gpu_stages, name, *took);
        }
        gpu_count += u32::from(frame.gpu.is_some());
        wait += frame.wait;
    }
    stages.push(("waiting", wait));
    gpu_stages.sort_by_key(|(_, took)| std::cmp::Reverse(*took));

    let averages = |stages: Vec<(&'static str, Duration)>, count: u32| -> Vec<_> {
        let mean = |(name, sum): (&'static str, Duration)| (name, ms(sum / count.max(1)));
        stages.into_iter().map(mean).collect()
    };
    let cpu = averages(stages, count);
    let gpu = averages(gpu_stages, gpu_count);
    // The same scale for all: what matters is what takes long.
    let longest = cpu
        .iter()
        .chain(&gpu)
        .map(|(_, took)| *took)
        .fold(0.1, f32::max);
    let bars = |stages: Vec<(&'static str, f32)>, color: Color| {
        stages.into_iter().map(move |(name, took)| {
            let room = width.saturating_sub(30);
            let bar = (took / longest * room as f32).round() as usize;
            let color = if name == "waiting" { WAIT } else { color };
            Line::from(vec![
                dim(format!(" {name:<16}")),
                Span::raw(format!("{took:>7.2} ms ")),
                Span::styled("█".repeat(bar), Style::default().fg(color)),
            ])
        })
    };
    let mut lines: Vec<_> = bars(cpu, Color::Cyan).collect();
    if !gpu.is_empty() {
        lines.push(Line::from(bold("On the GPU")));
        lines.extend(bars(gpu, Color::Blue));
    }
    lines
}

/// What was rebuilt: each time for one frame, or by cause for several, the
/// longest in all first.
fn cause_lines(frames: &[&FrameReport], width: usize, one: bool) -> Vec<Line<'static>> {
    let mut causes: Vec<(String, Vec<String>, Vec<&Rebuild>)> = Vec::new();
    for rebuild in frames.iter().flat_map(|frame| &frame.rebuilds) {
        let (what, why) = describe(&rebuild.cause, one);
        let known = causes.iter_mut().find(|(w, y, _)| *w == what && *y == why);
        match known {
            Some((_, _, rebuilds)) if !one => rebuilds.push(rebuild),
            _ => causes.push((what, why, vec![rebuild])),
        }
    }
    if causes.is_empty() {
        return vec![Line::from(dim(if one {
            "Nothing: only the picture changed"
        } else {
            "None"
        }))];
    }
    let total = |rebuilds: &[&Rebuild]| rebuilds.iter().map(|r| r.took).sum::<Duration>();
    if !one {
        causes.sort_by_key(|(_, _, rebuilds)| std::cmp::Reverse(total(rebuilds)));
    }

    let mut lines = Vec::new();
    for (what, why, rebuilds) in &causes {
        let sum = total(rebuilds);
        let times = match rebuilds.len() {
            1 => format!("  {:.2} ms", ms(sum)),
            n => format!("  {n} times, {:.2} ms each", ms(sum / n as u32)),
        };
        lines.push(Line::from(vec![
            Span::styled(
                what.clone(),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(times),
        ]));
        for line in why {
            // The end of a path is what tells it apart.
            let line = keep_end(line, width.saturating_sub(2));
            lines.push(Line::from(dim(format!("  {line}"))));
        }
    }
    lines
}

/// What was rebuilt, then why. For `one` frame, with the scopes that ran.
fn describe(cause: &RebuildCause, one: bool) -> (String, Vec<String>) {
    match cause {
        RebuildCause::Messages { event, count } => {
            let from = match event {
                Some(event) => format!("sent on {event}"),
                None => "from a command or a thread".into(),
            };
            let messages = match (one, count) {
                (true, 2..) => format!("{count} messages"),
                _ => "message".into(),
            };
            ("Whole view".into(), vec![format!("{messages} {from}")])
        }
        RebuildCause::Window(what) => ("Whole view".into(), vec![format!("window: {what}")]),
        RebuildCause::Signals { writes, scopes } => {
            let mut why: Vec<_> = writes
                .iter()
                .map(|at| format!("signal written at {}:{}", at.file(), at.line()))
                .collect();
            if one {
                why.extend(scopes.iter().map(|run| {
                    let at = run.source.map_or(String::new(), |source| {
                        format!(" at {}:{}", source.file, source.line)
                    });
                    let times = match run.count {
                        1 => String::new(),
                        n => format!(" ×{n}"),
                    };
                    format!("ran again: {}{times}{at}", run.name)
                }));
            }
            let what = if scopes.is_empty() {
                "No scope, all up to date"
            } else {
                "Scopes"
            };
            (what.into(), why)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn frame(work_ms: u64) -> FrameReport {
        FrameReport {
            gap: Some(Duration::from_millis(10)),
            work: Duration::from_millis(work_ms),
            stages: vec![("tick", Duration::from_millis(work_ms))],
            painted: Some(0.5),
            ..Default::default()
        }
    }

    fn screen(view: &mut FramesView, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| view.render(f, f.area())).unwrap();
        terminal.backend().to_string()
    }

    #[test]
    fn test_selecting_a_frame_pauses_and_finds_slow_ones() {
        let mut view = FramesView::default();
        view.on_key(KeyCode::Left);
        assert!(!view.is_paused(), "there is no frame to select");
        for work in [30, 2, 40, 3] {
            view.push(frame(work));
        }

        view.on_key(KeyCode::Char('n'));
        assert_eq!(view.selected, Some(2));
        view.on_key(KeyCode::Char('n'));
        assert_eq!(view.selected, Some(2), "the last slow one");
        view.on_key(KeyCode::Char('N'));
        assert_eq!(view.selected, Some(0));
        view.on_key(KeyCode::Right);
        assert_eq!(view.selected, Some(1));

        view.push(frame(4));
        assert_eq!(view.frames.len(), 4, "paused");
        view.on_key(KeyCode::Esc);
        view.push(frame(4));
        assert_eq!(view.frames.len(), 5);
    }

    #[test]
    fn test_a_click_selects_the_frame_under_it() {
        let mut view = FramesView::default();
        for i in 0..200 {
            view.push(frame(i % 60));
        }
        screen(&mut view, 80, 30);
        let graph = view.graph;
        assert_eq!(graph.width, 78);
        view.click(Position::new(graph.right() - 1, graph.y));
        assert_eq!(view.selected, Some(199));
        view.click(Position::new(graph.x, graph.y));
        assert_eq!(view.selected, Some(200 - 78));
        // Further back than the graph shows: it follows.
        view.on_key(KeyCode::Left);
        screen(&mut view, 80, 30);
        assert_eq!(view.first_shown(), 200 - 78 - 1);
    }

    #[test]
    fn test_it_fits_any_terminal() {
        let mut view = FramesView::default();
        for (w, h) in [(1, 1), (20, 5), (80, 24), (300, 100)] {
            screen(&mut view, w, h);
        }
        view.push(FrameReport {
            painted: None,
            gpu_stages: vec![("scene pass", Duration::from_secs(3))],
            ..frame(5000)
        });
        view.push(frame(0));
        for (w, h) in [(1, 1), (20, 5), (80, 24), (300, 100)] {
            view.selected = None;
            screen(&mut view, w, h);
            view.on_key(KeyCode::Left);
            screen(&mut view, w, h);
        }
    }

    #[test]
    fn test_rebuilds_are_told_by_cause_then_one_by_one() {
        let rebuild = |event, count, took| Rebuild {
            cause: RebuildCause::Messages { event, count },
            took: Duration::from_millis(took),
        };
        let mut view = FramesView::default();
        for (count, took) in [(1, 2), (3, 4)] {
            view.push(FrameReport {
                rebuilds: vec![rebuild(Some("MouseInput"), count, took)],
                ..frame(5)
            });
        }
        view.push(FrameReport {
            rebuilds: vec![Rebuild {
                cause: RebuildCause::Signals {
                    writes: vec![],
                    scopes: vec![],
                },
                took: Duration::from_millis(9),
            }],
            painted: None,
            ..frame(9)
        });

        let live = screen(&mut view, 120, 40);
        assert!(live.contains("Whole view  2 times, 3.00 ms each"), "{live}");
        assert!(live.contains("message sent on MouseInput"), "{live}");
        assert!(live.contains("without a change to show 1"), "{live}");
        let longest = live.find("No scope").unwrap();
        assert!(longest < live.find("Whole view").unwrap(), "{live}");

        view.selected = Some(1);
        let one = screen(&mut view, 120, 40);
        assert!(one.contains("3 messages sent on MouseInput"), "{one}");
        assert!(!one.contains("No scope"), "{one}");
        view.selected = Some(2);
        let one = screen(&mut view, 120, 40);
        assert!(one.contains("Not drawn"), "{one}");
    }
}
