//! Full-featured interactive Ratatui TUI Layout Debugger for MTK.
//!
//! Provides mouse clicking, keyboard navigation, collapsible tree hierarchy outliner,
//! box model visualization, live style editing, source location copying, and a
//! performance view.
//! Fully theme-agnostic (adapts automatically to both Light and Dark terminal palettes).

use std::borrow::Cow;
use std::collections::HashSet;
use std::io::stdout;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event as CEvent, KeyCode, KeyEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind,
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

use super::{
    DebugCommand, DebugCommander, DebugEvent, LayoutSnapshot, NodeDebugInfo, NodeDetails,
    SourceLocation,
};
use editor::{Editor, Outcome};
use field::{TextField, is_command};

/// The shortest time between two trees: a window that never rests would
/// otherwise copy its tree at every frame.
const TREE_INTERVAL: Duration = Duration::from_millis(100);
/// How long to wait for a key before looking for news of the window.
const INPUT_WAIT: Duration = Duration::from_millis(30);

mod editor;
mod field;
mod frames;
mod inspector;

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            stdout(),
            DisableBracketedPaste,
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
    /// Matches the filter, rather than leading to a node that does.
    is_match: bool,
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
    filter: TextField,
    is_searching: bool,
    /// The user is choosing an element in the window.
    is_picking: bool,
    status_message: Option<String>,
    tree_area: Rect,
    properties_area: Rect,
    /// The first line shown of the properties.
    properties_scroll: usize,
    /// Open while the style of the selected element is edited.
    editor: Option<Editor>,
    frames: frames::FramesView,
    /// The performance view is open, rather than the tree.
    shows_frames: bool,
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
            filter: TextField::default(),
            is_searching: false,
            is_picking: false,
            status_message: Some("Ready".to_string()),
            tree_area: Rect::default(),
            properties_area: Rect::default(),
            properties_scroll: 0,
            editor: None,
            frames: Default::default(),
            shows_frames: false,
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
            if self.filter.text().is_empty() {
                flatten_node(root, 0, &self.collapsed_nodes, &mut self.flat_items);
            } else {
                let query = self.filter.text().to_lowercase();
                flatten_matches(root, 0, &query, &mut self.flat_items);
            }
        }

        let Some(selected) = self.selected_node_id else {
            self.selected_index = 0;
            return;
        };
        let row_of = |id: Node| self.flat_items.iter().position(|item| item.id == id);
        let row = row_of(selected).or_else(|| match self.path_to(selected) {
            // Hidden in a collapsed node: that node.
            Some(path) if self.filter.text().is_empty() => {
                path.iter().rev().find_map(|&ancestor| row_of(ancestor))
            }
            Some(_) => self.flat_items.iter().position(|item| item.is_match),
            // Destroyed: what took its row.
            None => self
                .flat_items
                .len()
                .checked_sub(1)
                .map(|last| self.selected_index.min(last)),
        });
        if let Some(row) = row {
            self.selected_index = row;
            self.selected_node_id = Some(self.flat_items[row].id);
        }
    }

    /// The nodes from the root to `id`, which comes last.
    fn path_to(&self, id: Node) -> Option<Vec<Node>> {
        fn find(node: &NodeDebugInfo, id: Node, path: &mut Vec<Node>) -> bool {
            path.push(node.id);
            if node.id == id || node.children.iter().any(|child| find(child, id, path)) {
                return true;
            }
            path.pop();
            false
        }
        let root = self.snapshot.as_ref()?.root.as_ref()?;
        let mut path = Vec::new();
        find(root, id, &mut path).then_some(path)
    }

    /// Selects `id` in the whole tree, unfolding what hides it. Returns `false`
    /// if it is not there.
    fn reveal(&mut self, id: Node) -> bool {
        let Some(path) = self.path_to(id) else {
            return false;
        };
        for ancestor in &path[..path.len() - 1] {
            self.collapsed_nodes.remove(ancestor);
        }
        self.filter = TextField::default();
        self.is_searching = false;
        self.selected_node_id = Some(id);
        self.rebuild_flat_tree();
        true
    }

    /// Shows the whole tree again, still at the selected node.
    fn clear_filter(&mut self) {
        if !self.selected_node_id.is_some_and(|id| self.reveal(id)) {
            self.filter = TextField::default();
            self.is_searching = false;
            self.rebuild_flat_tree();
        }
    }

    /// The filter was typed: goes to its first match, unless at one already.
    fn filter_changed(&mut self, commander: &DebugCommander) {
        self.rebuild_flat_tree();
        if self.filter.text().is_empty() {
            return;
        }
        let at_match = self
            .flat_items
            .get(self.selected_index)
            .is_some_and(|item| item.is_match);
        if at_match {
            self.select_row(self.selected_index, commander);
        } else if let Some(row) = self.flat_items.iter().position(|item| item.is_match) {
            self.select_row(row, commander);
        }
    }

    /// Goes to the next match of the filter, or the previous one.
    fn move_to_match(&mut self, forward: bool, commander: &DebugCommander) {
        let is_match = |row: &usize| self.flat_items[*row].is_match;
        let row = if forward {
            (self.selected_index + 1..self.flat_items.len()).find(is_match)
        } else {
            (0..self.selected_index.min(self.flat_items.len()))
                .rev()
                .find(is_match)
        };
        if let Some(row) = row {
            self.select_row(row, commander);
        }
    }

    fn select_row(&mut self, row: usize, commander: &DebugCommander) {
        let id = self.flat_items[row].id;
        self.selected_index = row;
        self.selected_node_id = Some(id);
        commander.send(DebugCommand::HighlightNode(Some(id)));
    }

    fn node_inspected(&mut self, details: Option<Box<NodeDetails>>) {
        let id = |details: &Option<Box<NodeDetails>>| details.as_ref().map(|d| d.id);
        if id(&details) != id(&self.details) {
            self.properties_scroll = 0;
            if let Some(editor) = &mut self.editor {
                editor.stop_typing();
            }
        }
        self.details = details;
    }

    fn scroll_properties(&mut self, down: bool) {
        // Drawing stops it at the end.
        self.properties_scroll = if down {
            self.properties_scroll + 1
        } else {
            self.properties_scroll.saturating_sub(1)
        };
    }

    /// The user chose `node` in the window, or gave up.
    fn node_picked(&mut self, node: Option<Node>) {
        self.is_picking = false;
        self.status_message = Some(match node {
            Some(node) if self.reveal(node) => "Selected from the window".to_string(),
            Some(_) => "That element is gone".to_string(),
            None => "Ready".to_string(),
        });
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
        self.select_row(new_idx, commander);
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

    /// Returns `false` to quit.
    fn on_key(&mut self, key: KeyEvent, commander: &DebugCommander) -> bool {
        // Some systems, Windows among them, also tell of releases.
        if key.kind == KeyEventKind::Release {
            return true;
        }
        if is_command(key) && key.code == KeyCode::Char('c') {
            return false;
        }

        if self.is_searching {
            match key.code {
                KeyCode::Enter => self.is_searching = false,
                KeyCode::Esc => self.clear_filter(),
                KeyCode::Up => self.move_to_match(false, commander),
                KeyCode::Down => self.move_to_match(true, commander),
                _ => {
                    if self.filter.on_key(key) {
                        self.filter_changed(commander);
                    }
                }
            }
            return true;
        }

        let is_typing = self.editor.as_ref().is_some_and(Editor::is_typing);
        if is_command(key) && !is_typing {
            return true;
        }
        if key.code == KeyCode::Tab && !self.is_picking && !is_typing {
            self.shows_frames = !self.shows_frames;
            commander.send(DebugCommand::WatchFrames(self.shows_frames));
            return true;
        }
        if self.shows_frames {
            self.frames.on_key(key.code);
            return !matches!(key.code, KeyCode::Char('q' | 'Q'));
        }

        if self.editor.is_some() {
            return self.on_editor_key(key, commander);
        }

        let is_filtered = !self.filter.text().is_empty();
        match key.code {
            KeyCode::Char('q') | KeyCode::Char('Q') => return false,
            KeyCode::Char('p') if !self.is_picking => {
                self.is_picking = true;
                commander.send(DebugCommand::PickNode);
            }
            KeyCode::Char('p') | KeyCode::Esc if self.is_picking => {
                self.is_picking = false;
                commander.send(DebugCommand::CancelPick);
            }
            KeyCode::Char('e') if !self.is_picking && self.selected_node_id.is_some() => {
                self.editor = Some(Editor::default());
            }
            KeyCode::Char('c') => self.copy_selected_location(),
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1, commander),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1, commander),
            KeyCode::Char('J') => self.scroll_properties(true),
            KeyCode::Char('K') => self.scroll_properties(false),
            KeyCode::PageUp => self.move_selection(-10, commander),
            KeyCode::PageDown => self.move_selection(10, commander),
            KeyCode::Char('n') if is_filtered => self.move_to_match(true, commander),
            KeyCode::Char('N') if is_filtered => self.move_to_match(false, commander),
            KeyCode::Enter | KeyCode::Char(' ') if is_filtered => self.clear_filter(),
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(selected_id) = self.selected_node_id {
                    self.toggle_collapse(selected_id);
                }
            }
            KeyCode::Char('/') => {
                self.clear_filter();
                self.is_searching = true;
            }
            KeyCode::Esc if is_filtered => self.clear_filter(),
            KeyCode::Esc => {
                self.selected_node_id = None;
                commander.send(DebugCommand::HighlightNode(None));
            }
            _ => {}
        }
        true
    }

    /// Pasted text goes to the field being typed in, if there is one.
    fn on_paste(&mut self, text: &str, commander: &DebugCommander) {
        if self.shows_frames {
            return;
        }
        if self.is_searching {
            if self.filter.paste(text) {
                self.filter_changed(commander);
            }
        } else if let Some(editor) = &mut self.editor
            && let Some(node) = self.details.as_deref()
            && Some(node.id) == self.selected_node_id
        {
            editor.paste(text, node, commander);
        }
    }

    /// Returns `false` to quit.
    fn on_editor_key(&mut self, key: KeyEvent, commander: &DebugCommander) -> bool {
        let Some(editor) = &mut self.editor else {
            return true;
        };
        if matches!(key.code, KeyCode::Char('q' | 'Q')) && !editor.is_typing() {
            return false;
        }
        // Of the element selected now, not of the one before.
        let selected = self.selected_node_id;
        let Some(node) = self.details.as_deref().filter(|d| Some(d.id) == selected) else {
            if key.code == KeyCode::Esc {
                self.editor = None;
            }
            return true;
        };
        match editor.on_key(key, node, commander) {
            Outcome::Stay => {}
            Outcome::Close => self.editor = None,
            Outcome::Copy(code) => {
                copy_to_terminal_clipboard(&code);
                self.status_message = Some("Copied the edits as code".to_string());
            }
        }
        true
    }

    /// How many elements of the tree the line at `source` made.
    fn made_at(&self, source: SourceLocation) -> usize {
        fn count(node: &NodeDebugInfo, source: SourceLocation) -> usize {
            let below: usize = node.children.iter().map(|c| count(c, source)).sum();
            usize::from(node.source == Some(source)) + below
        }
        let root = self.snapshot.as_ref().and_then(|s| s.root.as_ref());
        root.map_or(0, |root| count(root, source))
    }

    fn on_mouse(&mut self, mouse: MouseEvent, commander: &DebugCommander) {
        if self.shows_frames {
            if let MouseEventKind::Down(MouseButton::Left)
            | MouseEventKind::Drag(MouseButton::Left) = mouse.kind
            {
                self.frames.click((mouse.column, mouse.row).into());
            }
            return;
        }
        let area = self.tree_area;
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if mouse.column >= area.left()
                    && mouse.column < area.right()
                    && mouse.row > area.top()
                    && mouse.row + 1 < area.bottom()
                {
                    let row = self.scroll_offset + (mouse.row - area.top() - 1) as usize;
                    if row < self.flat_items.len() {
                        self.select_row(row, commander);
                    }
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                if self
                    .properties_area
                    .contains((mouse.column, mouse.row).into()) =>
            {
                self.scroll_properties(mouse.kind == MouseEventKind::ScrollDown);
            }
            MouseEventKind::ScrollUp => self.move_selection(-1, commander),
            MouseEventKind::ScrollDown => self.move_selection(1, commander),
            _ => {}
        }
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
        is_match: true,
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

/// The nodes that match `query` (in lowercase), folded or not, and those that
/// lead to them. Returns whether there are any.
fn flatten_matches(
    node: &NodeDebugInfo,
    depth: usize,
    query: &str,
    out: &mut Vec<FlatTreeItem>,
) -> bool {
    let contains = |text: &str| text.to_lowercase().contains(query);
    let is_match = contains(&node.name)
        || node.text.as_deref().is_some_and(contains)
        || node.source.is_some_and(|source| contains(&source.link()));

    let row = out.len();
    out.push(FlatTreeItem {
        id: node.id,
        name: node.name.clone(),
        depth,
        has_children: !node.children.is_empty(),
        is_collapsed: false,
        is_match,
        text_preview: node.text.clone(),
        width: node.w,
        height: node.h,
    });
    let mut found = is_match;
    for child in &node.children {
        found |= flatten_matches(child, depth + 1, query, out);
    }
    if !found {
        out.truncate(row);
    }
    found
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
        EnableBracketedPaste,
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
                Ok(DebugEvent::NodeInspected(details)) => state.node_inspected(details),
                Ok(DebugEvent::HoveredNode(node_id)) => state.hovered_node_id = node_id,
                Ok(DebugEvent::NodePicked(node)) => state.node_picked(node),
                Ok(DebugEvent::Frame(frame)) => state.frames.push(*frame),
                Ok(DebugEvent::Closed) | Err(TryRecvError::Disconnected) => return Ok(()),
                Err(TryRecvError::Empty) => break,
            }
            needs_draw = true;
        }
        if !tree_requested && !state.shows_frames && last_tree.elapsed() >= TREE_INTERVAL {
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
                    if !state.on_key(key, commander) {
                        return Ok(());
                    }
                }
                CEvent::Paste(text) => state.on_paste(&text, commander),
                CEvent::Mouse(mouse) => state.on_mouse(mouse, commander),
                _ => {}
            }
        }
    }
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
    if state.shows_frames {
        state.frames.render(f, chunks[1]);
    } else {
        render_main_split(f, chunks[1], state);
    }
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
            if state.shows_frames {
                "Performance"
            } else {
                "Layout Inspector"
            },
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
            if state.snapshot.is_some() {
                "  No match"
            } else {
                "  Waiting for MTK UI layout tree..."
            },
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
                    } else if !item.is_match {
                        Style::default().fg(Color::DarkGray)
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

    let title = if state.is_searching || !state.filter.text().is_empty() {
        let matches = state.flat_items.iter().filter(|item| item.is_match);
        let mut spans = vec![Span::raw(" Hierarchy Outliner [Filter: ")];
        if state.is_searching {
            spans.extend(state.filter.spans());
        } else {
            spans.push(Span::raw(state.filter.text().to_string()));
        }
        spans.push(Span::raw(format!("] {} found ", matches.count())));
        Line::from(spans)
    } else {
        Line::from(" Hierarchy Outliner (Click / ↑↓) ")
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

fn render_inspector_pane(f: &mut ratatui::Frame, area: Rect, state: &mut TuiAppState) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4), // Its name and where it comes from
            Constraint::Length(9), // The box model
            Constraint::Min(3),    // Everything else
        ])
        .split(area);
    state.properties_area = chunks[2];
    let details = state.details.as_deref();

    render_card(f, chunks[0], " Element ", source_lines(details, chunks[0]));
    render_card(
        f,
        chunks[1],
        " Box ",
        details.map_or_else(Vec::new, |node| inspector::box_model(&node.computed)),
    );

    if let (Some(editor), Some(node)) = (&state.editor, details) {
        let title = editor::title(node, node.source.map_or(0, |s| state.made_at(s)));
        let rows = usize::from(chunks[2].height.saturating_sub(2));
        // The selected property stays in sight.
        let above = (editor.cursor() + 1).saturating_sub(rows);
        let lines = editor.lines(node).split_off(above);
        render_card(f, chunks[2], &title, lines);
        return;
    }

    let rows = details.map_or_else(Vec::new, inspector::rows);
    let visible = chunks[2].height.saturating_sub(2) as usize;
    let last = rows.len().saturating_sub(visible);
    state.properties_scroll = state.properties_scroll.min(last);
    let title = if last > 0 {
        " Properties (J/K or wheel to scroll) "
    } else {
        " Properties "
    };
    let lines = rows
        .iter()
        .skip(state.properties_scroll)
        .map(inspector::Row::line)
        .collect();
    render_card(f, chunks[2], title, lines);
}

fn render_card(f: &mut ratatui::Frame, area: Rect, title: &str, lines: Vec<Line<'_>>) {
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded);
    f.render_widget(Paragraph::new(lines).block(block), area);
}

fn source_lines(node: Option<&NodeDetails>, area: Rect) -> Vec<Line<'_>> {
    let dim = Style::default().fg(Color::DarkGray);
    let Some(node) = node else {
        return vec![Line::styled("No element selected", dim)];
    };
    let location = match &node.source {
        Some(source) => Line::styled(
            keep_end(&source.link(), area.width.saturating_sub(2) as usize),
            Style::default().fg(Color::Green),
        ),
        None => Line::styled("Made by a widget, without a location of its own", dim),
    };
    vec![
        Line::from(vec![
            Span::styled(
                node.name.as_ref(),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" #{}", node.id.id()), dim),
            Span::styled(
                match node.edits.len() {
                    0 => String::new(),
                    1 => "  1 edit".to_string(),
                    n => format!("  {n} edits"),
                },
                Style::default().fg(Color::Yellow),
            ),
        ]),
        location,
    ]
}

/// The last `width` characters of `path`: its file and line matter most.
fn keep_end(path: &str, width: usize) -> String {
    let len = path.chars().count();
    if len <= width {
        return path.to_string();
    }
    let end = path.chars().skip(len + 1 - width.max(1));
    std::iter::once('…').chain(end).collect()
}

fn render_status_bar(f: &mut ratatui::Frame, area: Rect, state: &TuiAppState) {
    let (status, shortcuts): (&str, &[(&str, &str)]) = if state.is_picking {
        (
            "Click an element in the window to select it",
            &[("Esc", "Cancel")],
        )
    } else if state.shows_frames {
        (
            if state.frames.is_paused() {
                "Paused"
            } else {
                "Live"
            },
            &[
                ("←/→", "Select frame"),
                ("N/n", "Previous/Next slow one"),
                ("Esc", "Live"),
                ("x", "Clear"),
                ("Tab", "Layout"),
                ("q", "Quit"),
            ],
        )
    } else if let Some(editor) = &state.editor {
        if editor.is_typing() {
            (
                "The window shows the value as you type",
                &[
                    ("Enter", "Keep"),
                    ("Esc", "Cancel"),
                    ("Ctrl+Z", "Undo typing"),
                ],
            )
        } else {
            (
                state.status_message.as_deref().unwrap_or("Ready"),
                &[
                    ("↑/↓", "Property"),
                    ("Enter", "Change"),
                    ("d", "Reset"),
                    ("R", "Reset all"),
                    ("y", "Copy as code"),
                    ("Esc", "Done"),
                    ("q", "Quit"),
                ],
            )
        }
    } else if state.is_searching {
        (
            "Type a name, a text or a file",
            &[
                ("↑/↓", "Matches"),
                ("Enter", "Keep filter"),
                ("Esc", "Clear"),
            ],
        )
    } else {
        let shortcuts: &[_] = if state.filter.text().is_empty() {
            &[
                ("↑/↓", "Navigate"),
                ("Enter", "Fold/Expand"),
                ("p", "Pick in window"),
                ("/", "Search"),
                ("e", "Edit style"),
                ("c", "Copy location"),
                ("Tab", "Performance"),
                ("q", "Quit"),
            ]
        } else {
            &[
                ("n/N", "Next/Previous match"),
                ("Enter", "Show in tree"),
                ("/", "New search"),
                ("Esc", "Clear"),
                ("q", "Quit"),
            ]
        };
        (
            state.status_message.as_deref().unwrap_or("Ready"),
            shortcuts,
        )
    };

    let mut spans = Vec::new();
    for (key, action) in shortcuts {
        spans.push(Span::styled(
            format!(" [{key}]"),
            Style::default().fg(Color::Cyan),
        ));
        spans.push(Span::raw(format!(" {action} ")));
    }
    let line = Line::from(spans);

    let block = Block::default()
        .title(format!(" {status} "))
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
    use super::*;
    use crate::Context;
    use crossterm::event::KeyModifiers;
    use std::sync::mpsc::channel;

    /// A root, a folded row with the texts "Play" and "Pause", and a "Title".
    fn state() -> (TuiAppState, [Node; 5]) {
        let mut ctx = Context::new();
        let nodes: [Node; 5] = std::array::from_fn(|_| ctx.create_node());
        let info = |i: usize, name: &'static str, text: Option<&str>, children| NodeDebugInfo {
            id: nodes[i],
            name: name.into(),
            source: None,
            w: 0.0,
            h: 0.0,
            text: text.map(str::to_string),
            children,
        };
        let row = info(
            1,
            "Row",
            None,
            vec![
                info(2, "Button", Some("Play"), vec![]),
                info(3, "Button", Some("Pause"), vec![]),
            ],
        );
        let root = info(
            0,
            "Column",
            None,
            vec![row, info(4, "Text", Some("Title"), vec![])],
        );
        let mut state = TuiAppState::new();
        state.collapsed_nodes.insert(nodes[1]);
        state.update_snapshot(LayoutSnapshot {
            root: Some(root),
            total_nodes: 5,
            viewport_w: 0.0,
            viewport_h: 0.0,
        });
        (state, nodes)
    }

    fn rows(state: &TuiAppState) -> Vec<Node> {
        state.flat_items.iter().map(|item| item.id).collect()
    }

    fn press(state: &mut TuiAppState, commander: &DebugCommander, codes: &[KeyCode]) {
        for &code in codes {
            assert!(state.on_key(KeyEvent::new(code, KeyModifiers::NONE), commander));
        }
    }

    #[test]
    fn test_the_search_is_edited_in_place_and_pasted_into() {
        let (mut state, [root, row, play, pause, _]) = state();
        let (tx, _commands) = channel();
        let commander = DebugCommander::new(tx, || {});

        state.on_paste("q", &commander);
        assert_eq!(state.filter.text(), "", "nothing is being typed");
        press(&mut state, &commander, &[KeyCode::Char('/')]);
        state.on_paste("ay\n", &commander);
        assert_eq!(rows(&state), [root, row, play]);
        press(&mut state, &commander, &[KeyCode::Home, KeyCode::Char('p')]);
        assert_eq!(state.filter.text(), "pay");
        press(&mut state, &commander, &[KeyCode::End, KeyCode::Backspace]);
        assert_eq!(rows(&state), [root, row, pause]);

        let quit = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(!state.on_key(quit, &commander), "even while typing");
    }

    #[test]
    fn test_search_finds_folded_nodes_and_shows_their_parents() {
        let (mut state, [root, row, play, pause, title]) = state();
        let (tx, _commands) = channel();
        let commander = DebugCommander::new(tx, || {});
        assert_eq!(rows(&state), [root, row, title]);

        press(
            &mut state,
            &commander,
            &[KeyCode::Char('/'), KeyCode::Char('P'), KeyCode::Char('a')],
        );
        assert_eq!(rows(&state), [root, row, pause]);
        assert_eq!(state.selected_node_id, Some(pause));

        press(&mut state, &commander, &[KeyCode::Backspace]);
        assert_eq!(rows(&state), [root, row, play, pause]);
        press(&mut state, &commander, &[KeyCode::Up]);
        assert_eq!(state.selected_node_id, Some(play));
        press(&mut state, &commander, &[KeyCode::Up]);
        assert_eq!(state.selected_node_id, Some(play), "parents are skipped");

        // Leaving the search stays at the match, and unfolds what hid it.
        press(&mut state, &commander, &[KeyCode::Esc]);
        assert_eq!(rows(&state), [root, row, play, pause, title]);
        assert_eq!(state.selected_node_id, Some(play));
    }

    #[test]
    fn test_folding_around_the_selection_selects_the_folded_node() {
        let (mut state, [_, row, play, ..]) = state();
        assert!(state.reveal(play));
        state.toggle_collapse(row);
        assert_eq!(state.selected_node_id, Some(row));
        assert_eq!(state.flat_items[state.selected_index].id, row);
    }

    #[test]
    fn test_pick_mode_selects_a_folded_node() {
        let (mut state, [.., pause, _]) = state();
        let (tx, commands) = channel();
        let commander = DebugCommander::new(tx, || {});

        press(&mut state, &commander, &[KeyCode::Char('p')]);
        assert!(state.is_picking);
        press(&mut state, &commander, &[KeyCode::Esc]);
        assert!(!state.is_picking);
        press(&mut state, &commander, &[KeyCode::Char('p')]);
        assert_eq!(
            commands.try_iter().collect::<Vec<_>>(),
            [
                DebugCommand::PickNode,
                DebugCommand::CancelPick,
                DebugCommand::PickNode
            ]
        );

        state.node_picked(Some(pause));
        assert!(!state.is_picking);
        assert_eq!(state.selected_node_id, Some(pause));
        assert_eq!(state.flat_items[state.selected_index].id, pause);
    }

    #[test]
    fn test_key_releases_are_ignored() {
        let (mut state, _) = state();
        let (tx, _commands) = channel();
        let commander = DebugCommander::new(tx, || {});
        let mut key = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
        key.kind = KeyEventKind::Release;
        assert!(state.on_key(key, &commander));
        key.kind = KeyEventKind::Press;
        assert!(!state.on_key(key, &commander));
    }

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
