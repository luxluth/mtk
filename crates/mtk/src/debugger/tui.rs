//! Full-featured interactive Ratatui TUI Layout Debugger for MTK.
//!
//! Provides mouse clicking, keyboard navigation, collapsible tree hierarchy outliner,
//! W3C flexbox box model visualization, and source location copying.
//! Fully theme-agnostic (adapts automatically to both Light and Dark terminal palettes).

use std::borrow::Cow;
use std::collections::HashSet;
use std::io::stdout;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossterm::event::{
    DisableMouseCapture, EnableMouseCapture, Event as CEvent, KeyCode, KeyModifiers, MouseButton,
    MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};

use crate::Node;
use crate::style::Computed;

use super::{DebugCommand, DebugCommander, DebugEvent, LayoutSnapshot, NodeDebugInfo, NodeDetails};

/// The shortest time between two trees: a window that never rests would
/// otherwise copy its tree at every frame.
const TREE_INTERVAL: Duration = Duration::from_millis(100);
/// How long to wait for a key before looking for news of the window.
const INPUT_WAIT: Duration = Duration::from_millis(30);

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            stdout(),
            DisableMouseCapture,
            LeaveAlternateScreen,
            crossterm::cursor::Show
        );
    }
}

/// Spawns the interactive Ratatui TUI debugger on a background thread.
pub fn spawn_tui_debugger(
    rx_event: Receiver<DebugEvent>,
    commander: DebugCommander,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("mtk-tui-debugger".into())
        .spawn(move || {
            let result = run_tui_app(rx_event, &commander);
            commander.send(DebugCommand::Detach);
            if let Err(e) = result {
                eprintln!("[MTK TUI Debugger] Exited with error: {e}");
            }
        })
        .expect("Failed to spawn TUI debugger thread")
}

#[derive(Clone, Debug)]
struct FlatTreeItem {
    id: Node,
    name: Cow<'static, str>,
    depth: usize,
    has_children: bool,
    is_collapsed: bool,
    text_preview: Option<String>,
    width: f32,
    height: f32,
}

struct TuiAppState {
    snapshot: Option<LayoutSnapshot>,
    selected_node_id: Option<Node>,
    /// What the window last told of the selected node.
    details: Option<Box<NodeDetails>>,
    hovered_node_id: Option<Node>,
    collapsed_nodes: HashSet<Node>,
    flat_items: Vec<FlatTreeItem>,
    selected_index: usize,
    scroll_offset: usize,
    filter_query: String,
    is_searching: bool,
    status_message: Option<String>,
    tree_area: Rect,
}

impl TuiAppState {
    fn new() -> Self {
        Self {
            snapshot: None,
            selected_node_id: None,
            details: None,
            hovered_node_id: None,
            collapsed_nodes: HashSet::new(),
            flat_items: Vec::new(),
            selected_index: 0,
            scroll_offset: 0,
            filter_query: String::new(),
            is_searching: false,
            status_message: Some("Ready. Click a node or use ↑/↓ to inspect.".to_string()),
            tree_area: Rect::default(),
        }
    }

    fn update_snapshot(&mut self, snapshot: LayoutSnapshot) {
        if self.selected_node_id.is_none()
            && let Some(root) = &snapshot.root
        {
            self.selected_node_id = Some(root.id);
        }
        self.snapshot = Some(snapshot);
        self.rebuild_flat_tree();
    }

    fn rebuild_flat_tree(&mut self) {
        self.flat_items.clear();
        if let Some(snapshot) = &self.snapshot
            && let Some(root) = &snapshot.root
        {
            let mut items = Vec::new();
            flatten_node(root, 0, &self.collapsed_nodes, &mut items);

            if !self.filter_query.is_empty() {
                let query = self.filter_query.to_lowercase();
                items.retain(|item| {
                    item.name.to_lowercase().contains(&query)
                        || item
                            .text_preview
                            .as_ref()
                            .map(|t| t.to_lowercase().contains(&query))
                            .unwrap_or(false)
                });
            }

            self.flat_items = items;
        }

        // The selected node was destroyed: what took its row is selected.
        if self.selected_node_id.is_some() && self.find_selected_node().is_none() {
            self.selected_node_id = self
                .flat_items
                .get(self.selected_index)
                .or(self.flat_items.last())
                .map(|item| item.id);
        }

        // Adjust selected index
        if let Some(selected_id) = self.selected_node_id
            && let Some(idx) = self.flat_items.iter().position(|i| i.id == selected_id)
        {
            self.selected_index = idx;
        }
        if self.selected_index >= self.flat_items.len() && !self.flat_items.is_empty() {
            self.selected_index = self.flat_items.len() - 1;
            self.selected_node_id = Some(self.flat_items[self.selected_index].id);
        }
    }

    fn select_node(&mut self, id: Node, commander: &DebugCommander) {
        self.selected_node_id = Some(id);
        if let Some(idx) = self.flat_items.iter().position(|i| i.id == id) {
            self.selected_index = idx;
        }
        commander.send(DebugCommand::HighlightNode(Some(id)));
    }

    fn toggle_collapse(&mut self, id: Node) {
        if self.collapsed_nodes.contains(&id) {
            self.collapsed_nodes.remove(&id);
        } else {
            self.collapsed_nodes.insert(id);
        }
        self.rebuild_flat_tree();
    }

    fn move_selection(&mut self, delta: isize, commander: &DebugCommander) {
        if self.flat_items.is_empty() {
            return;
        }
        let new_idx = (self.selected_index as isize + delta)
            .clamp(0, (self.flat_items.len() - 1) as isize) as usize;
        self.selected_index = new_idx;
        let id = self.flat_items[new_idx].id;
        self.selected_node_id = Some(id);
        commander.send(DebugCommand::HighlightNode(Some(id)));
    }

    fn copy_selected_location(&mut self) {
        if self.selected_node_id.is_some()
            && let Some(node) = self.find_selected_node()
            && let Some(src) = &node.source
        {
            let loc_str = src.link();
            copy_to_terminal_clipboard(&loc_str);
            self.status_message = Some(format!("Copied location to clipboard: {loc_str}"));
            return;
        }
        self.status_message = Some("No source location available for selected node.".to_string());
    }

    fn find_selected_node(&self) -> Option<&NodeDebugInfo> {
        let id = self.selected_node_id?;
        let root = self.snapshot.as_ref()?.root.as_ref()?;
        find_node_by_id(root, id)
    }
}

fn flatten_node(
    node: &NodeDebugInfo,
    depth: usize,
    collapsed: &HashSet<Node>,
    out: &mut Vec<FlatTreeItem>,
) {
    let has_children = !node.children.is_empty();
    let is_collapsed = collapsed.contains(&node.id);

    out.push(FlatTreeItem {
        id: node.id,
        name: node.name.clone(),
        depth,
        has_children,
        is_collapsed,
        text_preview: node.text.clone(),
        width: node.w,
        height: node.h,
    });

    if !is_collapsed {
        for child in &node.children {
            flatten_node(child, depth + 1, collapsed, out);
        }
    }
}

fn find_node_by_id(root: &NodeDebugInfo, id: Node) -> Option<&NodeDebugInfo> {
    if root.id == id {
        return Some(root);
    }
    for child in &root.children {
        if let Some(found) = find_node_by_id(child, id) {
            return Some(found);
        }
    }
    None
}

fn run_tui_app(
    rx_event: Receiver<DebugEvent>,
    commander: &DebugCommander,
) -> Result<(), Box<dyn std::error::Error>> {
    enable_raw_mode()?;
    let mut stdout = stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        crossterm::cursor::Hide
    )?;
    let _guard = TerminalGuard;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut state = TuiAppState::new();

    // One request at a time: the window answers when the tree changes.
    commander.send(DebugCommand::RequestTree);
    let mut tree_requested = true;
    let mut last_tree = Instant::now();
    let mut inspected = None;
    let mut needs_draw = true;

    loop {
        loop {
            match rx_event.try_recv() {
                Ok(DebugEvent::TreeUpdated(snapshot)) => {
                    state.update_snapshot(*snapshot);
                    tree_requested = false;
                    last_tree = Instant::now();
                }
                Ok(DebugEvent::NodeInspected(details)) => state.details = details,
                Ok(DebugEvent::HoveredNode(node_id)) => state.hovered_node_id = node_id,
                Ok(DebugEvent::Closed) | Err(TryRecvError::Disconnected) => return Ok(()),
                Err(TryRecvError::Empty) => break,
            }
            needs_draw = true;
        }
        if !tree_requested && last_tree.elapsed() >= TREE_INTERVAL {
            commander.send(DebugCommand::RequestTree);
            tree_requested = true;
        }
        if inspected != state.selected_node_id {
            inspected = state.selected_node_id;
            commander.send(DebugCommand::InspectNode(inspected));
        }

        if needs_draw {
            terminal.draw(|f| {
                render_ui(f, &mut state);
            })?;
            needs_draw = false;
        }

        if crossterm::event::poll(INPUT_WAIT)? {
            needs_draw = true;
            match crossterm::event::read()? {
                CEvent::Key(key) => {
                    if state.is_searching {
                        match key.code {
                            KeyCode::Enter | KeyCode::Esc => {
                                state.is_searching = false;
                            }
                            KeyCode::Backspace => {
                                state.filter_query.pop();
                                state.rebuild_flat_tree();
                            }
                            KeyCode::Char(c) => {
                                state.filter_query.push(c);
                                state.rebuild_flat_tree();
                            }
                            _ => {}
                        }
                        continue;
                    }

                    match key.code {
                        KeyCode::Char('q') | KeyCode::Char('Q') => {
                            commander.send(DebugCommand::HighlightNode(None));
                            break;
                        }
                        KeyCode::Char('c') => {
                            if key.modifiers.contains(KeyModifiers::CONTROL) {
                                commander.send(DebugCommand::HighlightNode(None));
                                break;
                            } else {
                                state.copy_selected_location();
                            }
                        }
                        KeyCode::Up | KeyCode::Char('k') => {
                            state.move_selection(-1, commander);
                        }
                        KeyCode::Down | KeyCode::Char('j') => {
                            state.move_selection(1, commander);
                        }
                        KeyCode::PageUp => {
                            state.move_selection(-10, commander);
                        }
                        KeyCode::PageDown => {
                            state.move_selection(10, commander);
                        }
                        KeyCode::Enter | KeyCode::Char(' ') => {
                            if let Some(selected_id) = state.selected_node_id {
                                state.toggle_collapse(selected_id);
                            }
                        }
                        KeyCode::Char('/') => {
                            state.is_searching = true;
                            state.filter_query.clear();
                            state.rebuild_flat_tree();
                        }
                        KeyCode::Esc => {
                            if !state.filter_query.is_empty() {
                                state.filter_query.clear();
                                state.rebuild_flat_tree();
                            } else {
                                state.selected_node_id = None;
                                commander.send(DebugCommand::HighlightNode(None));
                            }
                        }
                        _ => {}
                    }
                }
                CEvent::Mouse(mouse) => {
                    let tree_area = state.tree_area;
                    match mouse.kind {
                        MouseEventKind::Down(MouseButton::Left) => {
                            if mouse.column >= tree_area.left()
                                && mouse.column < tree_area.right()
                                && mouse.row > tree_area.top()
                                && mouse.row < tree_area.bottom() - 1
                            {
                                let click_row = (mouse.row - (tree_area.top() + 1)) as usize;
                                let clicked_idx = state.scroll_offset + click_row;
                                if clicked_idx < state.flat_items.len() {
                                    let node_id = state.flat_items[clicked_idx].id;
                                    state.select_node(node_id, commander);
                                }
                            }
                        }
                        MouseEventKind::ScrollUp => {
                            state.move_selection(-1, commander);
                        }
                        MouseEventKind::ScrollDown => {
                            state.move_selection(1, commander);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    Ok(())
}

fn render_ui(f: &mut ratatui::Frame, state: &mut TuiAppState) {
    let size = f.area();

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Header Bar
            Constraint::Min(10),   // Main Content Split
            Constraint::Length(3), // Status & Shortcuts Bar
        ])
        .split(size);

    render_header_bar(f, chunks[0], state);
    render_main_split(f, chunks[1], state);
    render_status_bar(f, chunks[2], state);
}

fn render_header_bar(f: &mut ratatui::Frame, area: Rect, state: &TuiAppState) {
    let (viewport_text, node_count_text) = if let Some(snap) = &state.snapshot {
        (
            format!("{:.0}×{:.0}px", snap.viewport_w, snap.viewport_h),
            format!("{} nodes", snap.total_nodes),
        )
    } else {
        ("Waiting for App...".to_string(), "0 nodes".to_string())
    };

    let title_line = Line::from(vec![
        Span::styled(
            " MTK ",
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            "Layout Inspector TUI",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  •  Viewport: "),
        Span::styled(viewport_text, Style::default().fg(Color::Green)),
        Span::raw("  •  Count: "),
        Span::styled(node_count_text, Style::default().fg(Color::Yellow)),
    ]);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded);

    let paragraph = Paragraph::new(title_line).block(block);
    f.render_widget(paragraph, area);
}

fn render_main_split(f: &mut ratatui::Frame, area: Rect, state: &mut TuiAppState) {
    let splits = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(area);

    state.tree_area = splits[0];
    render_outliner_pane(f, splits[0], state);
    render_inspector_pane(f, splits[1], state);
}

fn render_outliner_pane(f: &mut ratatui::Frame, area: Rect, state: &mut TuiAppState) {
    let visible_rows = (area.height.saturating_sub(2)) as usize;

    // Adjust scroll offset to keep selected_index visible
    if state.selected_index < state.scroll_offset {
        state.scroll_offset = state.selected_index;
    } else if state.selected_index >= state.scroll_offset + visible_rows {
        state.scroll_offset = state
            .selected_index
            .saturating_sub(visible_rows.saturating_sub(1));
    }

    let mut lines = Vec::new();

    if state.flat_items.is_empty() {
        lines.push(Line::from(vec![Span::styled(
            "  Waiting for MTK UI layout tree...",
            Style::default().fg(Color::DarkGray),
        )]));
    } else {
        for (idx, item) in state
            .flat_items
            .iter()
            .enumerate()
            .skip(state.scroll_offset)
            .take(visible_rows)
        {
            let is_selected = idx == state.selected_index;
            let is_hovered = state.hovered_node_id == Some(item.id);

            let fold_icon = if item.has_children {
                if item.is_collapsed { "▶ " } else { "▼ " }
            } else {
                "• "
            };

            let indent = "  ".repeat(item.depth);
            let text_snippet = item
                .text_preview
                .as_ref()
                .map(|t| text_snippet(t))
                .unwrap_or_default();

            let size_badge = format!(" [{:.0}×{:.0}]", item.width, item.height);

            let mut spans = vec![
                Span::raw(indent),
                Span::styled(
                    fold_icon,
                    Style::default().fg(if item.has_children {
                        Color::Yellow
                    } else {
                        Color::DarkGray
                    }),
                ),
                Span::styled(
                    item.name.as_ref(),
                    if is_selected {
                        Style::default().add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    },
                ),
                Span::styled(
                    format!(" #{}", item.id.id()),
                    Style::default().fg(Color::DarkGray),
                ),
            ];

            if !text_snippet.is_empty() {
                spans.push(Span::styled(
                    text_snippet,
                    Style::default().fg(Color::Green),
                ));
            }

            spans.push(Span::styled(size_badge, Style::default().fg(Color::Blue)));

            let mut row_style = Style::default();
            if is_selected {
                row_style = Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
            } else if is_hovered {
                row_style = Style::default().add_modifier(Modifier::UNDERLINED);
            }

            lines.push(Line::from(spans).style(row_style));
        }
    }

    let title = if state.is_searching || !state.filter_query.is_empty() {
        format!(" Hierarchy Outliner [Filter: {}] ", state.filter_query)
    } else {
        " Hierarchy Outliner (Click / ↑↓) ".to_string()
    };

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded);

    let paragraph = Paragraph::new(lines).block(block);
    f.render_widget(paragraph, area);
}

/// The start of a node's text, quoted. Cut between characters, not bytes.
fn text_snippet(text: &str) -> String {
    if text.chars().count() > 14 {
        let start: String = text.chars().take(12).collect();
        format!(" \"{start}...\"")
    } else {
        format!(" \"{text}\"")
    }
}

fn render_inspector_pane(f: &mut ratatui::Frame, area: Rect, state: &TuiAppState) {
    let node_opt = state.details.as_deref();

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(5), // Source Code Location Card
            Constraint::Length(9), // W3C Flexbox Box Model ASCII
            Constraint::Min(6),    // Layout Dimensions Table
        ])
        .split(area);

    render_source_card(f, chunks[0], node_opt);
    render_box_model_card(f, chunks[1], node_opt.map(|n| &n.computed));
    render_metrics_card(f, chunks[2], node_opt);
}

fn render_source_card(f: &mut ratatui::Frame, area: Rect, node: Option<&NodeDetails>) {
    let lines = if let Some(n) = node {
        if let Some(src) = &n.source {
            vec![
                Line::from(vec![
                    Span::styled("Widget: ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        n.name.as_ref(),
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(" (Node #{})", n.id.id()),
                        Style::default().fg(Color::DarkGray),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("Location: ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        src.link(),
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::UNDERLINED),
                    ),
                    Span::styled(
                        "  [Press 'c' to copy]",
                        Style::default().fg(Color::DarkGray),
                    ),
                ]),
            ]
        } else {
            vec![
                Line::from(vec![
                    Span::styled("Widget: ", Style::default().fg(Color::DarkGray)),
                    Span::styled(n.name.as_ref(), Style::default().fg(Color::Cyan)),
                ]),
                Line::from(vec![
                    Span::styled("Location: ", Style::default().fg(Color::DarkGray)),
                    Span::styled("Native MTK Primitive", Style::default().fg(Color::DarkGray)),
                ]),
            ]
        }
    } else {
        vec![Line::from(vec![Span::styled(
            "Select a node from the Outliner to inspect source code.",
            Style::default().fg(Color::DarkGray),
        )])]
    };

    let block = Block::default()
        .title(" Source Code Definition ")
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded);

    let paragraph = Paragraph::new(lines).block(block);
    f.render_widget(paragraph, area);
}

fn render_box_model_card(f: &mut ratatui::Frame, area: Rect, computed: Option<&Computed>) {
    let c = computed.copied().unwrap_or_default();
    let iw = (c.w - c.inset_w()).max(0.0);
    let ih = (c.h - c.inset_h()).max(0.0);
    let (pt, pb, pl, pr) = (
        c.padding.top,
        c.padding.bottom,
        c.padding.left,
        c.padding.right,
    );
    let (bt, bb, bl, br) = (c.border.top, c.border.bottom, c.border.left, c.border.right);

    let box_art = vec![
        Line::from(vec![Span::styled(
            "┌─ Padding ──────────────────────────────────────────┐",
            Style::default().fg(Color::Green),
        )]),
        Line::from(vec![
            Span::styled("│ ", Style::default().fg(Color::Green)),
            Span::styled(
                format!("Top: {:.0}px", pt + bt),
                Style::default().fg(Color::Green),
            ),
            Span::styled(
                "                                       │",
                Style::default().fg(Color::Green),
            ),
        ]),
        Line::from(vec![
            Span::styled("│ ", Style::default().fg(Color::Green)),
            Span::styled(format!("{:.0}", pl + bl), Style::default().fg(Color::Green)),
            Span::styled(
                "  ┌─ Content ────────────────────────┐  ",
                Style::default().fg(Color::Blue),
            ),
            Span::styled(format!("{:.0}", pr + br), Style::default().fg(Color::Green)),
            Span::styled(" │", Style::default().fg(Color::Green)),
        ]),
        Line::from(vec![
            Span::styled("│    │  ", Style::default().fg(Color::Green)),
            Span::styled(
                format!("Size: {:.1} × {:.1} px", iw, ih),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::styled("          │    │", Style::default().fg(Color::Green)),
        ]),
        Line::from(vec![Span::styled(
            "│    └──────────────────────────────────┘    │",
            Style::default().fg(Color::Blue),
        )]),
        Line::from(vec![
            Span::styled("│ ", Style::default().fg(Color::Green)),
            Span::styled(
                format!("Bottom: {:.0}px", pb + bb),
                Style::default().fg(Color::Green),
            ),
            Span::styled(
                "                                    │",
                Style::default().fg(Color::Green),
            ),
        ]),
        Line::from(vec![Span::styled(
            "└────────────────────────────────────────────────────┘",
            Style::default().fg(Color::Green),
        )]),
    ];

    let block = Block::default()
        .title(" W3C Flexbox Box Model ")
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded);

    let paragraph = Paragraph::new(box_art).block(block);
    f.render_widget(paragraph, area);
}

fn render_metrics_card(f: &mut ratatui::Frame, area: Rect, node: Option<&NodeDetails>) {
    let lines = if let Some(n) = node {
        let m = &n.computed;
        vec![
            Line::from(vec![
                Span::styled(
                    "Computed Size:         ",
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{:.1} × {:.1} px", m.w, m.h),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(vec![
                Span::styled(
                    "Offset (X, Y):         ",
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(format!("x: {:.1}, y: {:.1}", m.x, m.y), Style::default()),
            ]),
            Line::from(vec![
                Span::styled(
                    "Content Scroll Bounds: ",
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{:.1} × {:.1} px", m.content_w, m.content_h),
                    Style::default(),
                ),
            ]),
            Line::from(vec![
                Span::styled(
                    "Flex Direction:        ",
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{:?}", n.constraints.flex_direction),
                    Style::default().fg(Color::Yellow),
                ),
            ]),
            Line::from(vec![
                Span::styled(
                    "Flex Grow / Shrink:    ",
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!(
                        "{} / {}",
                        n.constraints.flex_grow, n.constraints.flex_shrink
                    ),
                    Style::default(),
                ),
            ]),
        ]
    } else {
        vec![Line::from(vec![Span::styled(
            "No node selected.",
            Style::default().fg(Color::DarkGray),
        )])]
    };

    let block = Block::default()
        .title(" Layout Dimensions & Geometry ")
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded);

    let paragraph = Paragraph::new(lines).block(block);
    f.render_widget(paragraph, area);
}

fn render_status_bar(f: &mut ratatui::Frame, area: Rect, state: &TuiAppState) {
    let status_text = state
        .status_message
        .clone()
        .unwrap_or_else(|| "Navigate with ↑/↓ or click any node to inspect.".to_string());

    let line = Line::from(vec![
        Span::styled(
            " Shortcuts: ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("[↑/↓] Navigate  ", Style::default()),
        Span::styled("[Click] Inspect  ", Style::default()),
        Span::styled("[Enter] Fold/Expand  ", Style::default()),
        Span::styled("[c] Copy Location  ", Style::default()),
        Span::styled("[/] Search  ", Style::default()),
        Span::styled("[q] Quit", Style::default().fg(Color::Red)),
        Span::raw("  │  "),
        Span::styled(status_text, Style::default().fg(Color::DarkGray)),
    ]);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded);

    let paragraph = Paragraph::new(line).block(block);
    f.render_widget(paragraph, area);
}

fn copy_to_terminal_clipboard(text: &str) {
    use std::io::Write;
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = text.as_bytes();
    let mut b64 = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = if chunk.len() > 1 {
            chunk[1] as usize
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            chunk[2] as usize
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        b64.push(ALPHABET[(triple >> 18) & 0x3f] as char);
        b64.push(ALPHABET[(triple >> 12) & 0x3f] as char);
        if chunk.len() > 1 {
            b64.push(ALPHABET[(triple >> 6) & 0x3f] as char);
        } else {
            b64.push('=');
        }
        if chunk.len() > 2 {
            b64.push(ALPHABET[triple & 0x3f] as char);
        } else {
            b64.push('=');
        }
    }
    let mut stdout = std::io::stdout().lock();
    let _ = write!(stdout, "\x1b]52;c;{b64}\x07");
    let _ = stdout.flush();
}

#[cfg(test)]
mod tests {
    use super::text_snippet;

    #[test]
    fn test_text_snippet_cuts_between_characters() {
        assert_eq!(text_snippet("Short"), " \"Short\"");
        assert_eq!(text_snippet("夜に駆ける"), " \"夜に駆ける\"");
        assert_eq!(
            text_snippet("Déjà vu à la été, encore"),
            " \"Déjà vu à la...\""
        );
    }
}
