//! MTK Interactive Layout Debugger & Source Code Inspector.
//!
//! Provides bidirectional event streaming, layout tree introspection,
//! W3C Flexbox box model analysis, and source-code location tracking.

use std::borrow::Cow;
use std::panic::Location;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::effects::Effects;
use crate::style::{Computed, Constraints, FlexDirection, GridTemplate, LayoutMode, TextStyle};
use crate::text::TextRenderInfo;
use crate::{Context, Node};

pub(crate) mod edit;
#[cfg(feature = "debugger")]
pub mod tui;

pub use edit::{Property, PropertyValue, StyleEdit};

/// Source code definition location for a UI element.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SourceLocation {
    pub file: &'static str,
    pub line: u32,
    pub column: u32,
    pub type_name: &'static str,
}

impl SourceLocation {
    /// Captures the caller's source code location.
    #[track_caller]
    pub fn here(type_name: &'static str) -> Self {
        let loc = std::panic::Location::caller();
        Self {
            file: loc.file(),
            line: loc.line(),
            column: loc.column(),
            type_name,
        }
    }

    /// Formatted human-readable string representation.
    pub fn display(&self) -> String {
        format!(
            "{}:{}:{} ({})",
            self.file, self.line, self.column, self.type_name
        )
    }

    /// Formatted path for editor navigation (e.g. `src/main.rs:42:10`).
    pub fn link(&self) -> String {
        format!("{}:{}:{}", self.file, self.line, self.column)
    }

    /// Generates an ANSI OSC 8 clickable terminal hyperlink if supported by the terminal.
    pub fn osc8_link(&self, label: &str) -> String {
        format!(
            "\x1b]8;;file://{}\x1b\\{}\x1b]8;;\x1b\\",
            self.link(),
            label
        )
    }
}

/// A node of the tree, with what an outline shows of it.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeDebugInfo {
    pub id: Node,
    pub name: Cow<'static, str>,
    pub source: Option<SourceLocation>,
    pub w: f32,
    pub h: f32,
    /// The start of its text.
    pub text: Option<String>,
    pub children: Vec<NodeDebugInfo>,
}

/// The layout tree, as it was at some frame.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutSnapshot {
    pub root: Option<NodeDebugInfo>,
    pub total_nodes: usize,
    pub viewport_w: f32,
    pub viewport_h: f32,
}

/// All there is to tell about one node.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeDetails {
    pub id: Node,
    pub name: Cow<'static, str>,
    pub source: Option<SourceLocation>,
    pub text: Option<String>,
    /// What it asked for.
    pub constraints: Constraints,
    /// What layout gave it.
    pub computed: Computed,
    /// Its tracks, if it is a grid.
    pub grid: Option<GridTemplate>,
    /// How it looks now, hovered or halfway through a transition included.
    pub effects: Option<Effects>,
    pub text_style: Option<TextStyle>,
    pub has_children: bool,
    /// How its parent lays it out.
    pub parent: Option<(LayoutMode, FlexDirection)>,
    /// The edits it shows, already in `constraints` and `effects`.
    pub edits: Vec<StyleEdit>,
}

/// How much of a node's text goes into the tree, in characters.
const TREE_TEXT_LEN: usize = 200;

impl Context {
    /// The layout tree, for a debugger to show.
    pub fn build_debug_snapshot(&self) -> LayoutSnapshot {
        let (viewport_w, viewport_h) = self.viewport_size();
        LayoutSnapshot {
            root: self.root_node().and_then(|r| self.build_node_debug_info(r)),
            total_nodes: self.count_nodes(),
            viewport_w,
            viewport_h,
        }
    }

    /// The details of `node`, or `None` if it was destroyed.
    pub fn debug_node_details(&self, node: Node) -> Option<NodeDetails> {
        Some(NodeDetails {
            id: node,
            name: self.debug_name(node),
            source: self.get_node_source(node),
            text: node.get_text(self).map(str::to_string),
            constraints: node.get_constraints(self)?.clone(),
            computed: node.get_computed(self)?,
            grid: self.layout.get_grid(node.0).cloned(),
            effects: self.effects.get(&node).cloned(),
            text_style: node
                .get_text_userdata::<TextRenderInfo>(self)
                .map(|info| &info.style)
                .or_else(|| node.get_text_userdata::<TextStyle>(self))
                .cloned(),
            has_children: self.layout.first_child(node.0).is_some(),
            parent: self
                .layout
                .parent(node.0)
                .and_then(|parent| self.layout.get_constraints(parent))
                .map(|c| (c.layout_mode, c.flex_direction)),
            edits: self.style_edits.of(node, &self.node_sources),
        })
    }

    fn build_node_debug_info(&self, node: Node) -> Option<NodeDebugInfo> {
        let computed = node.get_computed(self)?;
        Some(NodeDebugInfo {
            id: node,
            name: self.debug_name(node),
            source: self.get_node_source(node),
            w: computed.w,
            h: computed.h,
            text: node
                .get_text(self)
                .map(|text| text.chars().take(TREE_TEXT_LEN).collect()),
            children: node
                .children(self)
                .into_iter()
                .filter_map(|child| self.build_node_debug_info(child))
                .collect(),
        })
    }

    pub(crate) fn debug_name(&self, node: Node) -> Cow<'static, str> {
        match self.get_node_source(node) {
            Some(source) => source.type_name.into(),
            None if node.get_text(self).is_some() => "Text".into(),
            None => "Node".into(),
        }
    }
}

/// Where one frame's time went, and what was rebuilt since the one before.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameReport {
    /// From the start of the last frame drawn to the start of this one; `None`
    /// after a rest.
    pub gap: Option<Duration>,
    /// Handling events and messages before the frame.
    pub events: Duration,
    /// Computing the frame, without `wait`.
    pub work: Duration,
    /// Waiting for the screen to be ready for another picture.
    pub wait: Duration,
    /// The parts of `work`, in order. They do not quite add up to it.
    pub stages: Vec<(&'static str, Duration)>,
    /// How long the GPU took, if it can tell: for a picture a frame or two
    /// older than this one.
    pub gpu: Option<Duration>,
    /// The parts of `gpu`.
    pub gpu_stages: Vec<(&'static str, Duration)>,
    /// How much of the window was painted again, from 0 to 1. `None` if the
    /// frame looked the same as the last, and was not drawn.
    pub painted: Option<f32>,
    pub rebuilds: Vec<Rebuild>,
}

impl FrameReport {
    /// Whether its work alone misses the next refresh of a 60 Hz screen.
    pub fn is_slow(&self) -> bool {
        self.work > crate::windowing::frame_stats::SLOW_WORK
    }
}

/// One update of the elements.
#[derive(Clone, Debug, PartialEq)]
pub struct Rebuild {
    pub cause: RebuildCause,
    pub took: Duration,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RebuildCause {
    /// The whole view, after the state got messages.
    Messages {
        /// The event the views answered with them, or `None` if they came from
        /// a command or another thread.
        event: Option<&'static str>,
        count: usize,
    },
    /// The whole view, after a change of the window.
    Window(&'static str),
    /// Only the scopes that read signals written since.
    Signals {
        /// Where they were written.
        writes: Vec<&'static Location<'static>>,
        /// What ran again; nothing if the scopes were up to date after all.
        scopes: Vec<ScopeRun>,
    },
}

/// A scope that ran again, told by the element it holds.
#[derive(Clone, Debug, PartialEq)]
pub struct ScopeRun {
    pub name: Cow<'static, str>,
    pub source: Option<SourceLocation>,
    /// How many scopes held such an element.
    pub count: usize,
}

/// What the window tells the debugger.
#[derive(Clone, Debug)]
pub enum DebugEvent {
    /// Answers [`DebugCommand::RequestTree`].
    TreeUpdated(Box<LayoutSnapshot>),
    /// The node of [`DebugCommand::InspectNode`], now and each time it changes;
    /// `None` when there is none, or it was destroyed.
    NodeInspected(Option<Box<NodeDetails>>),
    /// The node now under the pointer.
    HoveredNode(Option<Node>),
    /// The element the user clicked after [`DebugCommand::PickNode`], in the
    /// last tree sent; `None` when they gave up with Escape.
    NodePicked(Option<Node>),
    /// A frame was drawn, or something was rebuilt for nothing. Only after
    /// [`DebugCommand::WatchFrames`].
    Frame(Box<FrameReport>),
    /// The window is gone.
    Closed,
}

/// What the debugger asks of the window.
#[derive(Clone, Debug, PartialEq)]
pub enum DebugCommand {
    /// Draw a frame around this node.
    HighlightNode(Option<Node>),
    /// Send the details of this node, and again whenever they change.
    InspectNode(Option<Node>),
    /// Send the tree, once: now if it changed since the last one sent, or else
    /// as soon as it does.
    RequestTree,
    /// Let the user click an element of the window to choose it. The views do
    /// not see the pointer meanwhile, only the wheel.
    PickNode,
    /// Stop what [`PickNode`](Self::PickNode) started.
    CancelPick,
    /// See [`Context::edit_style`]. The edits last until the debugger quits.
    EditStyle {
        node: Node,
        property: Property,
        value: Option<PropertyValue>,
    },
    /// See [`Context::reset_style`].
    ResetStyle(Node),
    /// Start or stop timing the frames.
    WatchFrames(bool),
    /// The debugger quits.
    Detach,
}

/// Sends commands to the window, and wakes it up to answer them.
#[derive(Clone)]
pub struct DebugCommander {
    commands: Sender<DebugCommand>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl DebugCommander {
    pub fn new(commands: Sender<DebugCommand>, wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            commands,
            wake: Arc::new(wake),
        }
    }

    pub fn send(&self, command: DebugCommand) {
        if self.commands.send(command).is_ok() {
            (self.wake)();
        }
    }
}

/// A debugger running on its own thread, seen from the window.
pub struct DebuggerThread {
    pub events: Sender<DebugEvent>,
    pub commands: Receiver<DebugCommand>,
    /// Ends soon after [`DebugEvent::Closed`].
    pub thread: Option<JoinHandle<()>>,
}

/// Trait implemented by layout debugger frontends.
pub trait LayoutDebugger: Send + 'static {
    fn on_attach(&mut self, commander: DebugCommander);
    fn on_event(&mut self, event: DebugEvent);
}

/// Spawns the interactive Ratatui Terminal UI Layout Debugger in a background thread.
pub struct TerminalDebugger;

impl TerminalDebugger {
    /// Starts the debugger. It calls `wake` when it has sent a command.
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> DebuggerThread {
        let (events, rx_event) = channel();
        let (tx_cmd, commands) = channel();
        let commander = DebugCommander::new(tx_cmd, wake);

        #[cfg(feature = "debugger")]
        let thread = Some(tui::spawn_tui_debugger(rx_event, commander));

        #[cfg(not(feature = "debugger"))]
        let thread = {
            drop((rx_event, commander));
            eprintln!(
                "[MTK] Note: enable feature `debugger` in Cargo.toml for interactive TUI outliner."
            );
            None
        };

        DebuggerThread {
            events,
            commands,
            thread,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::widgets::{column, text};
    use crate::ui::{View, ViewStyleExt};
    use crate::{Size, Style};

    #[test]
    fn test_source_location_tracking() {
        let loc = SourceLocation::here("TestWidget");
        assert_eq!(loc.type_name, "TestWidget");
        assert!(loc.file.ends_with("mod.rs") || loc.file.ends_with("debugger.rs"));
        assert!(loc.line > 0);
        assert_eq!(
            loc.display(),
            format!("{}:{}:{} (TestWidget)", loc.file, loc.line, loc.column)
        );
    }

    #[test]
    fn test_layout_snapshot_with_sources() {
        let mut ctx = Context::new();

        let v = column((
            text::<_, ()>("First"),
            text::<_, ()>("Second").style(Style::new().width(Size::px(100.0))),
        ));

        let el = View::<()>::build(&v, &mut ctx);
        let root = View::<()>::get_node(&v, &el);
        ctx.root_attach(root);
        ctx.compute_layout(800.0, 600.0);

        let snapshot = ctx.build_debug_snapshot();
        assert_eq!(snapshot.total_nodes, 3);
        assert!(snapshot.root.is_some());

        let root_info = snapshot.root.unwrap();
        assert_eq!(root_info.name, "Column");
        assert_eq!(root_info.children.len(), 2);
        assert_eq!(root_info.children[0].name, "Text");
        assert_eq!(root_info.children[0].text.as_deref(), Some("First"));
        assert_eq!(root_info.children[1].name, "Text");
        assert_eq!(root_info.children[1].text.as_deref(), Some("Second"));
    }

    /// The debugger's highlight must find a node that took the slot of a
    /// destroyed one.
    #[test]
    fn test_snapshot_ids_keep_the_generation() {
        let mut ctx = Context::new();
        let old = ctx.create_node();
        ctx.destroy_node(old);
        let node = ctx.create_node();
        assert_eq!(node.id(), old.id());
        ctx.root_attach(node);
        ctx.compute_layout(800.0, 600.0);

        let root = ctx.build_debug_snapshot().root.unwrap();
        assert_eq!(root.id, node);
        assert_ne!(root.id, old);
        assert!(root.id.get_computed(&ctx).is_some());
    }

    #[test]
    fn test_debugger_mpsc_communication() {
        let (tx, rx) = channel();

        struct MockDebugger {
            events: Vec<DebugEvent>,
        }

        impl LayoutDebugger for MockDebugger {
            fn on_attach(&mut self, _commander: DebugCommander) {}
            fn on_event(&mut self, event: DebugEvent) {
                self.events.push(event);
            }
        }

        let node = Context::new().create_node();
        let mut debugger = MockDebugger { events: Vec::new() };
        let (tx_cmd, _rx_cmd) = channel();
        debugger.on_attach(DebugCommander::new(tx_cmd, || {}));

        let snapshot = Box::new(LayoutSnapshot {
            root: None,
            total_nodes: 0,
            viewport_w: 800.0,
            viewport_h: 600.0,
        });

        tx.send(DebugEvent::TreeUpdated(snapshot)).unwrap();
        tx.send(DebugEvent::HoveredNode(Some(node))).unwrap();

        while let Ok(ev) = rx.try_recv() {
            debugger.on_event(ev);
        }

        assert_eq!(debugger.events.len(), 2);
        assert!(matches!(debugger.events[0], DebugEvent::TreeUpdated(_)));
        assert!(matches!(
            debugger.events[1],
            DebugEvent::HoveredNode(Some(n)) if n == node
        ));
    }
}
