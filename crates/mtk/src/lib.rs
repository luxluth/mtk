#![doc = include_str!("../README.md")]

pub mod accessibility;
pub mod animation;
pub mod colors;
pub mod command;
pub mod debugger;
pub mod effects;
pub mod image;
pub mod layer;
pub use mtk_layout as layout;
pub(crate) mod node;
pub mod render;
pub mod style;
pub mod text;
pub mod ui;
pub mod windowing;

use crate::ui::morph::{MorphId, MorphInfo, MorphPair, MorphTransition};
pub use ::winit::cursor::CursorIcon;
use ::winit::keyboard::ModifiersState;
use ::winit::window::Window;
pub use ::winit::window::{ResizeDirection, Theme, TiledEdges};
pub use mtk_macro::{Lens, Observable};

pub use crate::accessibility::{AccessibleInfo, AccessibleView, AccessibleViewExt};
pub use crate::colors::{
    Background, Color, ColorStop, LinearGradient, ParseColorError, RadialGradient,
};
pub use crate::command::{Command, IntoCommand};
pub use crate::debugger::{LayoutSnapshot, NodeDebugInfo, SourceLocation};
pub use crate::effects::{
    BackgroundClip, Border, BoxShadow, Effects, FocusRing, Radius, Transform, TransformParts,
};
pub use crate::image::{ImageCache, ImageData, ObjectFit, SvgData, SvgStyle};
pub use crate::layer::*;
pub use crate::layout::{LayoutEngine, NodeId};
pub use crate::node::Node;
pub use crate::render::RenderCommand;
pub use crate::style::*;
pub use crate::text::*;
pub use crate::ui::KineticTracker;
pub use crate::ui::widgets::canvas::{
    CanvasData, CanvasEventDetails, CanvasPainterKind, PaintContext, PixelPainter, WgpuPainter,
};
pub use crate::ui::widgets::{
    CheckboxStyle, RadioGroup, RadioStyle, ScrollAxis, ScrollOffset, SwitchStyle, TooltipAnimation,
    TooltipPlacement,
};
pub use crate::ui::{
    ActionButton, ActionButtons, ActionButtonsElement, ActionButtonsStyle, Adaptive,
    AdaptiveElement, BoxedElement, BoxedView, BoxedViewExt, CsdFrame, CsdFrameElement, CsdFrameExt,
    Derived, DerivedId, DragContext, DragPhase, Either, Focusable, FocusableExt, KeyEvent,
    KeyEventContext, Keyed, KeyedViewSequence, Motion, MotionOffset, MouseActionKind,
    MouseEventContext, MouseHandler, OsDraggable, OsDraggableElement, OsDraggableExt, Overlay,
    OverlayElement, OverlayPlacement, PageTransition, Presence, PresenceViewExt, ResizeElement,
    ResizeHandler, Router, Scope, ScopeElement, ScopeId, ScrollContext, ScrollHandler,
    ScrollSource, Signal, SignalId, Stateful, StatefulElement, ThumbScrollContext,
    ThumbScrollHandler, Transition, TransitionOrder, ViewEitherExt, ViewEventExt, ViewOverlayExt,
    ViewStyleExt, WheelContext, WheelHandler, WindowControls, WindowControlsElement,
    action_buttons, adaptive, batch, boxed, compute_overlay_position, csd_frame, derived, either,
    keyed, keyed_sequence, os_draggable, overlay, presence, router, scope, signal, stateful,
    untracked, window_controls,
};
pub use accesskit::{Action, ActionData, ActionRequest, Role, TreeUpdate};
use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;

/// Represents payload data copied to or retrieved from the system clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardData {
    /// Plain UTF-8 text payload.
    Text(String),
}

/// Internal synchronized clipboard state tracking staged text and asynchronous fetch requests.
#[derive(Debug, Default, Clone)]
pub struct ClipboardState {
    pub pending_set: Option<String>,
    pub fetch_requested: bool,
    pub last_text: Option<String>,
}

/// A scroll container's scrollbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScrollbarAxis {
    Vertical,
    Horizontal,
}

/// Who draws the frame of a window without system decorations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) enum WindowFrame {
    /// The app, on a transparent window.
    #[default]
    Drawn,
    /// The app, on an opaque window: its corners are square.
    Square,
    /// The system: round corners, border and shadow.
    System,
}

/// The central coordinator and state container for the MTK user interface runtime.
///
/// `Context` acts as the primary bridge between high-level Rust [`View`](crate::ui::View) declarations
/// and MTK's underlying pure Rust layout engine. It maintains the live element tree,
/// calculates responsive layouts, handles spatial focus navigation, generates clipped render command streams,
/// and provides persistent access to system capabilities such as the OS clipboard.
///
/// # Architecture & Frame Lifecycle
///
/// The lifetime of a frame inside MTK follows a structured multi-pass execution model managed by `Context`:
///
/// 1. **Tree Construction**: Widgets create and attach layout primitives ([`Node`]) to the context.
/// 2. **Layout Pass (`compute_layout`)**: A multi-pass algorithm calculates intrinsic text sizes,
///    flex dimensions, percentages, and absolute bounds across the tree.
/// 3. **Render List Generation (`build_render_list`)**: The layout tree is flattened into a Z-indexed
///    array of draw commands ([`RenderCommand`]), applying scissor clipping rectangles for scroll views and containers.
/// 4. **Event Dispatch & Picking (`pick`)**: Coordinate hit-testing determines mouse target nodes and routes
///    keyboard/focus events.
///
/// # Examples
///
/// ```no_run
/// use mtk::{Context, Rect};
///
/// let mut ctx = Context::new();
/// let root = ctx.create_node();
/// ctx.root_attach(root);
///
/// // Compute layout for an 800x600 window viewport
/// ctx.compute_layout(800.0, 600.0);
/// ```
///
/// `Context` acts as the primary bridge between high-level Rust [`View`](crate::ui::View) declarations
/// and the pure Rust layout engine, GPU text rasterizers, and event systems.
pub struct Context {
    pub layout: LayoutEngine,
    pub text_sizing_func: Option<
        Box<
            dyn Fn(
                &mut Context,
                Node,
                &str,
                Option<&dyn std::any::Any>,
                f32,
                f32,
            ) -> TextComputedOutput,
        >,
    >,
    pub effects: HashMap<Node, Effects>,
    pub dirty_effects: HashSet<Node>,
    pub dirty_text: HashSet<Node>,
    pub accessibility_nodes: HashMap<Node, AccessibleInfo>,
    /// The part that is the control, of widgets whose own node is not.
    pub(crate) accessible_parts: HashMap<Node, Node>,
    pub dirty_accessibility: HashSet<Node>,
    pub scrollbars: HashMap<Node, ScrollbarStyle>,
    pub(crate) style_layers: HashMap<Node, Vec<Style>>,
    pub text_context: SharedTextContext,
    pub focused_node: Option<Node>,
    pub focusable_nodes: Vec<Node>,
    pub window: Option<Arc<dyn Window>>,
    pub modifiers: ModifiersState,
    pub ensure_visible_requests: HashMap<Node, crate::style::Rect>,
    pub clipboard: Arc<Mutex<ClipboardState>>,
    pub canvases: RefCell<HashMap<Node, CanvasData>>,
    pub images: RefCell<HashMap<Node, (ImageData, ObjectFit)>>,
    pub svgs: RefCell<HashMap<Node, (SvgData, ObjectFit)>>,
    pub dt: f32,
    pub node_sources: HashMap<Node, SourceLocation>,
    pub highlight_node: Option<Node>,
    pub scale_factor: f32,
    pub safe_area: Edges,
    pub captured_pointer: Option<PointerCapture>,
    /// Pointer shapes set by styles (`Style::cursor`), by node.
    pub node_cursors: HashMap<Node, CursorIcon>,
    /// Pointer shapes widgets give their own nodes (an I-beam over a text
    /// input), like a browser's built-in styles: a style's shape on the
    /// same node wins, and a style without one leaves them alone.
    pub widget_cursors: HashMap<Node, CursorIcon>,
    /// A pointer shape that wins over every style (`set_cursor_icon`).
    pub cursor_override: Option<CursorIcon>,
    /// The shape last given to the window.
    applied_cursor: CursorIcon,
    /// The last press of a series of quick presses, to count clicks.
    last_press: Option<LastPress>,
    /// Extra messages emitted by stacked event handlers during a single `handle_event` pass.
    extra_messages: Vec<Box<dyn std::any::Any>>,
    /// The node whose handler produced the inner message during the current `handle_event` pass.
    pub(crate) event_handled_node: Option<Node>,
    /// The node whose handler claimed the current mouse press (one that
    /// answers its release, or the press itself), reset for each event: a
    /// styled view shows its pressed style when the press is its own.
    pub(crate) press_claimed_by: Option<Node>,
    /// The node whose `on_wheel` listener took the current wheel event,
    /// reset for each event: no scroll view scrolls with it then.
    pub(crate) wheel_claimed_by: Option<Node>,
    /// The current mouse press starts a drag that a view keeps for itself, as
    /// one that selects text; reset for each event. No scroll view then takes
    /// it for a drag of its content.
    pub(crate) drag_claimed: bool,
    pub theme: Option<Theme>,
    pub(crate) reactive: Arc<crate::ui::reactive::ReactiveRuntime>,
    pub(crate) close_requested: bool,
    pub window_tiled_override: Option<bool>,
    pub window_tiled_edges: TiledEdges,
    pub(crate) window_frame: WindowFrame,

    // Shared element morph registry
    pub morph_registry: HashMap<Node, MorphInfo>,
    pub morph_nodes_by_id: HashMap<MorphId, Vec<Node>>,
    pub morph_suppressed_nodes: HashSet<Node>,
    /// The two ends of every flight going on, and the placeholders holding
    /// their places: what [`Context::is_morph_active_for`] looks for.
    pub(crate) morph_flight_nodes: HashSet<Node>,

    // Core-level Super Layers and User Intermediate Layers
    pub base_layer: InternalLayer,
    pub intermediate_layers: Vec<UserLayer>,
    pub overlay_layer: InternalLayer,
    pub modal_layer: InternalLayer,
    pub active_layer: ActiveLayerId,
    pub viewport_size: (f32, f32),
}

/// Policy specifying whether the OS cursor should remain free or be locked and hidden during pointer capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CursorGrabPolicy {
    /// Normal cursor remains visible and moves freely across the screen.
    #[default]
    Normal,
    /// Cursor is hidden and locked to its position for infinite relative delta dragging.
    Locked,
}

/// The time between two presses, and the distance in logical pixels between
/// them, under which they count as one series (a double click).
pub const MULTI_CLICK_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);
/// See [`MULTI_CLICK_INTERVAL`].
pub const MULTI_CLICK_DISTANCE: f32 = 4.0;

/// The last press of a series, to count clicks.
#[derive(Clone, Copy, Debug)]
struct LastPress {
    button: ::winit::event::MouseButton,
    pos: (f32, f32),
    at: std::time::Instant,
    count: u32,
}

/// Active pointer capture metadata tracking which node owns the pointer stream.
#[derive(Clone, Debug)]
pub struct PointerCapture {
    pub node: Node,
    pub policy: CursorGrabPolicy,
    pub initial_pos: (f32, f32),
}

impl Default for Context {
    fn default() -> Self {
        Self::new()
    }
}

impl Context {
    /// Creates a new `Context` initialized with a fresh layout engine, text context,
    /// and event routing tables.
    pub fn new() -> Self {
        Self {
            layout: LayoutEngine::new(),
            text_sizing_func: None,
            effects: HashMap::new(),
            dirty_effects: HashSet::new(),
            dirty_text: HashSet::new(),
            accessibility_nodes: HashMap::new(),
            accessible_parts: HashMap::new(),
            dirty_accessibility: HashSet::new(),
            scrollbars: HashMap::new(),
            style_layers: HashMap::new(),
            text_context: Arc::new(Mutex::new(TextContext::new())),
            focused_node: None,
            focusable_nodes: Vec::new(),
            window: None,
            modifiers: ModifiersState::default(),
            ensure_visible_requests: HashMap::new(),
            clipboard: Arc::new(Mutex::new(ClipboardState::default())),
            canvases: RefCell::new(HashMap::new()),
            images: RefCell::new(HashMap::new()),
            svgs: RefCell::new(HashMap::new()),
            dt: 0.016,
            node_sources: HashMap::new(),
            highlight_node: None,
            scale_factor: 1.0,
            safe_area: Edges::all(0.0),
            captured_pointer: None,
            node_cursors: HashMap::new(),
            widget_cursors: HashMap::new(),
            cursor_override: None,
            applied_cursor: CursorIcon::Default,
            last_press: None,
            extra_messages: Vec::new(),
            event_handled_node: None,
            press_claimed_by: None,
            wheel_claimed_by: None,
            drag_claimed: false,
            theme: None,
            reactive: Arc::new(crate::ui::reactive::ReactiveRuntime::new()),
            close_requested: false,
            window_tiled_override: None,
            window_tiled_edges: TiledEdges::empty(),
            window_frame: WindowFrame::default(),

            morph_registry: HashMap::new(),
            morph_nodes_by_id: HashMap::new(),
            morph_suppressed_nodes: HashSet::new(),
            morph_flight_nodes: HashSet::new(),

            base_layer: InternalLayer::new(true),
            intermediate_layers: Vec::new(),
            overlay_layer: InternalLayer::new(false),
            modal_layer: InternalLayer::new(false),
            active_layer: ActiveLayerId::Base,
            viewport_size: (800.0, 600.0),
        }
    }

    /// Queues an additional message emitted during `View::handle_event`, for
    /// when a view has a message of its own besides the one it returns
    /// (stacked handlers on one node, or several children answering a `Tick`).
    /// The window applies queued messages right after the returned one.
    ///
    /// A view that maps its child's messages to another type must map the
    /// queued ones too, with `map_extra_messages_from`, as `Adapt` does.
    pub fn push_extra_message<M: 'static>(&mut self, msg: M) {
        self.extra_messages.push(Box::new(msg));
    }

    pub(crate) fn insert_extra_message<M: 'static>(&mut self, index: usize, msg: M) {
        self.extra_messages.insert(index, Box::new(msg));
    }

    /// Drains all queued extra messages of type `M` in FIFO order.
    pub fn drain_extra_messages<M: 'static>(&mut self) -> Vec<M> {
        let mut out = Vec::new();
        let mut remaining = Vec::new();
        for item in self.extra_messages.drain(..) {
            match item.downcast::<M>() {
                Ok(m) => out.push(*m),
                Err(other) => remaining.push(other),
            }
        }
        self.extra_messages = remaining;
        out
    }

    /// Discards all queued extra messages.
    pub fn clear_extra_messages(&mut self) {
        self.extra_messages.clear();
    }

    pub(crate) fn extra_messages_len(&self) -> usize {
        self.extra_messages.len()
    }

    pub(crate) fn map_extra_messages_from<InnerMsg: 'static, OuterMsg: 'static>(
        &mut self,
        start: usize,
        mapper: impl Fn(InnerMsg) -> OuterMsg,
    ) {
        for slot in self.extra_messages.iter_mut().skip(start) {
            if slot.is::<InnerMsg>() {
                let placeholder: Box<dyn std::any::Any> = Box::new(());
                let boxed = std::mem::replace(slot, placeholder);
                if let Ok(inner) = boxed.downcast::<InnerMsg>() {
                    *slot = Box::new(mapper(*inner));
                }
            }
        }
    }

    /// Captures all pointer events to `node`. Subsequent mouse move and release events
    /// are dispatched to `node` regardless of cursor position.
    pub fn capture_pointer(&mut self, node: Node, policy: CursorGrabPolicy) {
        if policy == CursorGrabPolicy::Locked
            && let Some(window) = &self.window
        {
            let _ = window
                .set_cursor_grab(winit::window::CursorGrabMode::Locked)
                .or_else(|_| window.set_cursor_grab(winit::window::CursorGrabMode::Confined));
            window.set_cursor_visible(false);
        }
        self.captured_pointer = Some(PointerCapture {
            node,
            policy,
            initial_pos: (0.0, 0.0),
        });
    }

    /// Releases any active pointer capture and restores the normal OS cursor state.
    pub fn release_pointer(&mut self) {
        if let Some(capture) = self.captured_pointer.take()
            && capture.policy == CursorGrabPolicy::Locked
            && let Some(window) = &self.window
        {
            let _ = window.set_cursor_grab(winit::window::CursorGrabMode::None);
            window.set_cursor_visible(true);
        }
    }

    /// Returns whether `node` currently holds pointer capture.
    pub fn is_pointer_captured(&self, node: Node) -> bool {
        self.captured_pointer
            .as_ref()
            .is_some_and(|c| c.node == node)
    }

    /// Returns whether any node currently holds pointer capture.
    pub fn has_pointer_capture(&self) -> bool {
        self.captured_pointer.is_some()
    }

    /// Returns the currently captured node, if any.
    pub fn captured_node(&self) -> Option<Node> {
        self.captured_pointer.as_ref().map(|c| c.node)
    }

    /// Returns a reference to the underlying layout engine.
    pub fn layout(&self) -> &LayoutEngine {
        &self.layout
    }

    /// Returns a mutable reference to the underlying layout engine.
    pub fn layout_mut(&mut self) -> &mut LayoutEngine {
        &mut self.layout
    }

    /// Returns a clone of the shared typography context for font measuring and layout caching.
    pub fn text_context(&self) -> SharedTextContext {
        self.text_context.clone()
    }

    /// Returns the currently active layer receiving input events.
    pub fn active_layer(&self) -> ActiveLayerId {
        if self.modal_layer.state.visible {
            ActiveLayerId::Modal
        } else if let Some(last_inter) = self
            .intermediate_layers
            .iter()
            .rfind(|l| l.state.visible && l.blocking)
        {
            ActiveLayerId::Intermediate(last_inter.id)
        } else if self.overlay_layer.state.visible {
            ActiveLayerId::Overlay
        } else {
            ActiveLayerId::Base
        }
    }

    /// Sets the currently active layer.
    pub fn set_active_layer(&mut self, layer: ActiveLayerId) {
        self.active_layer = layer;
    }

    /// Clears any focus belonging to a specific layer and restores focus if available.
    pub fn clear_layer_focus(&mut self, layer: ActiveLayerId) {
        let root = match layer {
            ActiveLayerId::Base => self.base_layer.state.root_node,
            ActiveLayerId::Modal => self.modal_layer.state.root_node,
            ActiveLayerId::Overlay => self.overlay_layer.state.root_node,
            ActiveLayerId::Intermediate(id) => self
                .intermediate_layers
                .iter()
                .find(|l| l.id == id)
                .and_then(|l| l.state.root_node),
        };

        if let (Some(root_node), Some(focused)) = (root, self.focused_node)
            && focused.is_descendant_of(self, root_node)
        {
            self.clear_focus();
        }
    }

    /// Returns the current layout viewport dimensions as `(width, height)`.
    #[inline]
    pub fn viewport_size(&self) -> (f32, f32) {
        self.viewport_size
    }

    /// What viewport (`vw`, `vh`, `vmin`, `vmax`) and `rem` lengths refer
    /// to: the current viewport and root font size.
    pub fn units(&self) -> crate::style::UnitContext {
        let (w, h) = self.viewport_size;
        self.layout.units(w, h)
    }

    /// Sets the pixels in one `rem` (default 16). Lengths in `rem` follow at
    /// the next layout.
    pub fn set_root_font_size(&mut self, px: f32) {
        if self.layout.root_font_size() != px {
            self.layout.set_root_font_size(px);
            if let Some(root) = self.layout.root {
                self.layout.set_dirty(root);
            }
            self.request_frame();
        }
    }

    /// Activates the overlay layer and registers `node` as the root node of the overlay.
    pub fn show_overlay(&mut self, node: Node) {
        self.overlay_layer.state.visible = true;
        self.overlay_layer.state.opacity = 1.0;
        self.overlay_layer.state.root_node = Some(node);
    }

    /// Deactivates the overlay layer and unregisters the overlay root node.
    pub fn hide_overlay(&mut self) {
        self.overlay_layer.state.visible = false;
        self.overlay_layer.state.opacity = 0.0;
        self.overlay_layer.state.root_node = None;
        self.clear_layer_focus(ActiveLayerId::Overlay);
    }

    /// Returns true if the overlay layer is currently active and visible.
    #[inline]
    pub fn is_overlay_open(&self) -> bool {
        self.overlay_layer.state.visible && self.overlay_layer.state.root_node.is_some()
    }

    /// Returns the root node of the active overlay, if any.
    #[inline]
    pub fn overlay_node(&self) -> Option<Node> {
        self.overlay_layer.state.root_node
    }

    /// Returns the elapsed delta time in seconds from the most recent frame tick.
    pub fn dt(&self) -> f32 {
        self.dt
    }

    /// Sets the focused node to `node` and requests a window redraw.
    pub fn request_focus(&mut self, node: Node) {
        self.focused_node = Some(node);
        self.dirty_accessibility.insert(node);
        self.request_frame();
    }

    /// Clears the currently focused node and requests a window redraw.
    pub fn clear_focus(&mut self) {
        if let Some(focused) = self.focused_node {
            self.dirty_accessibility.insert(focused);
        }
        self.focused_node = None;
        self.request_frame();
    }

    /// Clears the currently focused node, removing any active keyboard focus ring (alias for [`clear_focus`](Self::clear_focus)).
    pub fn blur(&mut self) {
        self.clear_focus();
    }

    /// Checks if a mouse click should blur the currently focused node.
    ///
    /// If a node is currently focused and neither it nor any of its descendants
    /// are present in `hit_nodes`, clears focus and returns `Some(previous_node)`.
    /// If the click occurred inside the focused node or one of its descendants,
    /// focus is preserved and returns `None`.
    pub fn check_click_focus_blur(&mut self, hit_nodes: &[Node]) -> Option<Node> {
        if let Some(focused) = self.focused_node {
            let clicked_same = hit_nodes.iter().any(|n| n.is_descendant_of(self, focused));
            if !clicked_same {
                self.clear_focus();
                return Some(focused);
            }
        }
        None
    }

    /// Requests that a specific rectangular region of `node` be scrolled into view inside parent scroll views.
    pub fn request_ensure_visible(&mut self, node: Node, rect: crate::style::Rect) {
        self.ensure_visible_requests.insert(node, rect);
        self.request_frame();
    }

    /// Registers `node` as focusable for keyboard tab traversal.
    pub fn register_focusable(&mut self, node: Node) {
        if node.is_valid() && !self.focusable_nodes.contains(&node) {
            self.focusable_nodes.push(node);
        }
    }

    /// Unregisters `node` from keyboard tab traversal. If `node` was currently focused, clears focus.
    pub fn unregister_focusable(&mut self, node: Node) {
        self.focusable_nodes.retain(|n| n != &node);
        if self.focused_node == Some(node) {
            self.clear_focus();
        }
    }

    /// Returns the ordered list of focusable nodes belonging to the currently active layer.
    pub fn active_focusable_nodes(&self) -> Vec<Node> {
        let active = self.active_layer();
        match active {
            ActiveLayerId::Modal => {
                if let Some(modal_root) = self.modal_layer.state.root_node {
                    self.focusable_nodes
                        .iter()
                        .copied()
                        .filter(|n| n.is_descendant_of(self, modal_root))
                        .collect()
                } else {
                    Vec::new()
                }
            }
            ActiveLayerId::Intermediate(id) => {
                if let Some(inter_root) = self
                    .intermediate_layers
                    .iter()
                    .find(|l| l.id == id)
                    .and_then(|l| l.state.root_node)
                {
                    self.focusable_nodes
                        .iter()
                        .copied()
                        .filter(|n| n.is_descendant_of(self, inter_root))
                        .collect()
                } else {
                    Vec::new()
                }
            }
            ActiveLayerId::Overlay => {
                if let Some(overlay_root) = self.overlay_layer.state.root_node {
                    self.focusable_nodes
                        .iter()
                        .copied()
                        .filter(|n| n.is_descendant_of(self, overlay_root))
                        .collect()
                } else {
                    Vec::new()
                }
            }
            ActiveLayerId::Base => {
                let mut layer_roots = Vec::new();
                if let Some(r) = self.modal_layer.state.root_node {
                    layer_roots.push(r);
                }
                for l in &self.intermediate_layers {
                    if let Some(r) = l.state.root_node {
                        layer_roots.push(r);
                    }
                }
                if let Some(r) = self.overlay_layer.state.root_node {
                    layer_roots.push(r);
                }

                self.focusable_nodes
                    .iter()
                    .copied()
                    .filter(|n| !layer_roots.iter().any(|r| n.is_descendant_of(self, *r)))
                    .collect()
            }
        }
    }

    /// Advances keyboard focus to the next registered focusable node in the active layer.
    pub fn focus_next(&mut self) {
        let active_nodes = self.active_focusable_nodes();
        if active_nodes.is_empty() {
            self.clear_focus();
            return;
        }

        if let Some(focused) = self.focused_node {
            if let Some(idx) = active_nodes.iter().position(|n| *n == focused) {
                let next_idx = (idx + 1) % active_nodes.len();
                self.request_focus(active_nodes[next_idx]);
            } else {
                self.request_focus(active_nodes[0]);
            }
        } else {
            self.request_focus(active_nodes[0]);
        }
    }

    /// Reverses keyboard focus to the previous registered focusable node in the active layer.
    pub fn focus_prev(&mut self) {
        let active_nodes = self.active_focusable_nodes();
        if active_nodes.is_empty() {
            self.clear_focus();
            return;
        }

        if let Some(focused) = self.focused_node {
            if let Some(idx) = active_nodes.iter().position(|n| *n == focused) {
                let prev_idx = if idx == 0 {
                    active_nodes.len() - 1
                } else {
                    idx - 1
                };
                self.request_focus(active_nodes[prev_idx]);
            } else {
                self.request_focus(active_nodes[active_nodes.len() - 1]);
            }
        } else {
            self.request_focus(active_nodes[active_nodes.len() - 1]);
        }
    }

    /// Returns the currently focused node, or `None` if no node has focus.
    pub fn focused_node(&self) -> Option<Node> {
        self.focused_node
    }

    /// Returns the current state of active keyboard modifiers (Shift, Ctrl, Alt, Meta).
    pub fn modifiers(&self) -> winit::keyboard::ModifiersState {
        self.modifiers
    }

    /// Returns the active operating system theme (Light or Dark), if reported by the windowing backend.
    pub fn theme(&self) -> Option<Theme> {
        self.theme
    }

    /// Requests asynchronous retrieval of text from the operating system clipboard.
    ///
    /// The window event runner will initiate the data transfer and deliver the resulting
    /// text to the focused view via [`Event::Paste`](crate::ui::Event::Paste).
    pub fn request_clipboard_text(&self) {
        if let Ok(mut state) = self.clipboard.lock() {
            state.fetch_requested = true;
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// Copies payload data to the system clipboard.
    ///
    /// Caches the payload immediately and queues it for the operating system clipboard
    /// via the windowing data transfer pipeline.
    ///
    /// # Examples
    /// ```no_run
    /// # use mtk::*;
    /// # let ctx = Context::new();
    /// ctx.clipboard_copy(ClipboardData::Text("Hello, World!".to_string()));
    /// ```
    pub fn clipboard_copy(&self, data: ClipboardData) {
        if let Ok(mut state) = self.clipboard.lock() {
            match data {
                ClipboardData::Text(text) => {
                    state.last_text = Some(text.clone());
                    state.pending_set = Some(text);
                }
            }
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// Retrieves payload data from the system clipboard cache, if available.
    ///
    /// Returns `Some(ClipboardData)` if clipboard content is cached, or `None` if
    /// the clipboard cache is empty.
    ///
    /// # Examples
    /// ```no_run
    /// # use mtk::*;
    /// # let ctx = Context::new();
    /// if let Some(ClipboardData::Text(text)) = ctx.clipboard_get() {
    ///     println!("Pasted: {text}");
    /// }
    /// ```
    pub fn clipboard_get(&self) -> Option<ClipboardData> {
        self.clipboard.lock().ok().and_then(|state| {
            state
                .last_text
                .as_ref()
                .map(|t| ClipboardData::Text(t.clone()))
        })
    }

    /// Allocates a new layout node in the layout engine. The node is independent until appended to a parent.
    pub fn create_node(&mut self) -> Node {
        Node(self.layout.create_node())
    }

    /// Returns a reference-counted handle to the underlying window, if attached.
    pub fn window(&self) -> Option<Arc<dyn winit::window::Window>> {
        self.window.clone()
    }

    /// Initiates an interactive window drag operation with the OS window manager.
    ///
    /// Hands window movement over to the operating system or desktop compositor
    /// until the pointer button is released.
    pub fn drag_window(&self) -> Result<(), ::winit::error::RequestError> {
        if let Some(window) = self.window.as_ref() {
            window.drag_window()
        } else {
            Err(::winit::error::RequestError::NotSupported(
                ::winit::error::NotSupportedError::new("No active window attached to Context"),
            ))
        }
    }

    /// Initiates an interactive window drag-resize operation with the OS window manager in the specified direction.
    pub fn drag_resize_window(
        &self,
        direction: ::winit::window::ResizeDirection,
    ) -> Result<(), ::winit::error::RequestError> {
        if let Some(window) = self.window.as_ref() {
            window.drag_resize_window(direction)
        } else {
            Err(::winit::error::RequestError::NotSupported(
                ::winit::error::NotSupportedError::new("No active window attached to Context"),
            ))
        }
    }

    /// Sets a pointer shape for the whole window, over any shape styles set
    /// (`Style::cursor`); `None` hands the pointer back to the styles. The
    /// window applies it after the current event.
    pub fn set_cursor_icon(&mut self, icon: Option<CursorIcon>) {
        self.cursor_override = icon;
    }

    /// Sets the pointer shape `node` asks for while the pointer is over it,
    /// or clears it. Styles call this for [`Style::cursor`](crate::style::Style::cursor).
    pub fn set_node_cursor(&mut self, node: Node, icon: Option<CursorIcon>) {
        match icon {
            Some(icon) => self.node_cursors.insert(node, icon),
            None => self.node_cursors.remove(&node),
        };
    }

    /// Records that `node`'s handler takes the current mouse press, unless a
    /// handler deeper in the tree took it first.
    pub(crate) fn claim_press(&mut self, node: Node) {
        if self.press_claimed_by.is_none() {
            self.press_claimed_by = Some(node);
        }
    }

    /// Sets the pointer shape a widget gives its own `node`, or clears it:
    /// shown while the pointer is over the node, unless a style on the node
    /// sets one ([`Style::cursor`](crate::style::Style::cursor)).
    pub fn set_widget_cursor(&mut self, node: Node, icon: Option<CursorIcon>) {
        match icon {
            Some(icon) => self.widget_cursors.insert(node, icon),
            None => self.widget_cursors.remove(&node),
        };
    }

    /// The shape `node` asks for: its style's, else its widget's.
    fn node_cursor(&self, node: Node) -> Option<CursorIcon> {
        self.node_cursors
            .get(&node)
            .or_else(|| self.widget_cursors.get(&node))
            .copied()
    }

    /// The pointer shape for the pointer over `hit_nodes` (topmost first):
    /// the override if one is set; else, while a node holds pointer
    /// capture, the shape of that node or its closest ancestor that sets
    /// one; else the shape of the topmost hit node that sets one; else the
    /// default arrow.
    pub fn resolve_cursor(&self, hit_nodes: &[Node], pointer: (f32, f32)) -> CursorIcon {
        if let Some(icon) = self.cursor_override {
            return icon;
        }
        if let Some(cap) = &self.captured_pointer {
            let mut node = Some(cap.node);
            while let Some(n) = node {
                if let Some(icon) = self.node_cursor(n) {
                    return icon;
                }
                node = n.parent(self);
            }
            return CursorIcon::Default;
        }
        // A scrollbar is drawn over its node's content: over one, the
        // arrow, whatever the node and its descendants ask for.
        let (x, y) = pointer;
        let bar_owner = hit_nodes
            .iter()
            .copied()
            .find(|n| self.scrollbar_at(*n, x, y).is_some());
        for &n in hit_nodes {
            if let Some(owner) = bar_owner {
                if n == owner {
                    return CursorIcon::Default;
                }
                if n.is_descendant_of(self, owner) {
                    continue;
                }
            }
            if let Some(icon) = self.node_cursor(n) {
                return icon;
            }
        }
        CursorIcon::Default
    }

    /// Which of `node`'s scrollbars the point (`x`, `y`, window
    /// coordinates) is over, if any: the zone along its right edge (the
    /// vertical bar) or its bottom edge (the horizontal one), at least
    /// 12 px thick, where a press grabs the bar. Only a scroll container
    /// whose content overflows on that axis has one.
    pub(crate) fn scrollbar_at(&self, node: Node, x: f32, y: f32) -> Option<ScrollbarAxis> {
        let constraints = self.layout.get_constraints(node.0)?;
        if !matches!(
            constraints.overflow,
            crate::Overflow::Scroll | crate::Overflow::Auto
        ) || !constraints.scrollbar_visible
        {
            return None;
        }
        let sb_style = node.get_scrollbar_style(self).unwrap_or_default();
        if sb_style.visibility == crate::style::ScrollbarVisibility::Never {
            return None;
        }
        let computed = node.get_computed(self)?;
        let zone = (sb_style.width + sb_style.margin * 2.0).max(12.0);

        let content_h = node.compute_content_height(self);
        if content_h > computed.h
            && x >= computed.x + computed.w - zone
            && x <= computed.x + computed.w
        {
            return Some(ScrollbarAxis::Vertical);
        }
        let content_w = computed.content_w.max(computed.w);
        if content_w > computed.w
            && y >= computed.y + computed.h - zone
            && y <= computed.y + computed.h
        {
            return Some(ScrollbarAxis::Horizontal);
        }
        None
    }

    /// Gives the window the pointer shape for `hit_nodes`, if it changed.
    /// `scrollbar_drag`: a scrollbar's thumb is held, so the arrow stays
    /// wherever the pointer goes, unless an override is set.
    pub(crate) fn apply_cursor(
        &mut self,
        hit_nodes: &[Node],
        pointer: (f32, f32),
        scrollbar_drag: bool,
    ) {
        let icon = match self.cursor_override {
            None if scrollbar_drag => CursorIcon::Default,
            _ => self.resolve_cursor(hit_nodes, pointer),
        };
        if icon != self.applied_cursor {
            self.applied_cursor = icon;
            if let Some(window) = self.window.as_ref() {
                window.set_cursor(::winit::cursor::Cursor::Icon(icon));
            }
        }
    }

    /// Records a press of `button` at `pos` and returns its click count:
    /// 1, or one more than the previous press when that one was of the same
    /// button, less than [`MULTI_CLICK_INTERVAL`] before and within
    /// [`MULTI_CLICK_DISTANCE`] of it.
    pub(crate) fn register_press(
        &mut self,
        button: ::winit::event::MouseButton,
        pos: (f32, f32),
        at: std::time::Instant,
    ) -> u32 {
        let count = match self.last_press {
            Some(p)
                if p.button == button
                    && at.saturating_duration_since(p.at) < MULTI_CLICK_INTERVAL
                    && (p.pos.0 - pos.0).hypot(p.pos.1 - pos.1) <= MULTI_CLICK_DISTANCE =>
            {
                p.count + 1
            }
            _ => 1,
        };
        self.last_press = Some(LastPress {
            button,
            pos,
            at,
            count,
        });
        count
    }

    /// The click count of the current (or last) press: 1 for a single
    /// click, 2 for the second press of a double click, and so on. The
    /// release that ends a press reports the same count.
    pub fn click_count(&self) -> u32 {
        self.last_press.map_or(1, |p| p.count)
    }

    /// Minimizes the application window to the taskbar/dock.
    pub fn minimize_window(&self) {
        if let Some(window) = self.window.as_ref() {
            window.set_minimized(true);
        }
    }

    /// Maximizes the application window.
    pub fn maximize_window(&self) {
        if let Some(window) = self.window.as_ref() {
            window.set_maximized(true);
        }
    }

    /// Unmaximizes (restores) the application window.
    pub fn unmaximize_window(&self) {
        if let Some(window) = self.window.as_ref() {
            window.set_maximized(false);
        }
    }

    /// Toggles the application window between maximized and restored states.
    pub fn toggle_maximize_window(&self) {
        if let Some(window) = self.window.as_ref() {
            let is_max = window.is_maximized();
            window.set_maximized(!is_max);
        }
    }

    /// Returns `true` if the application window is currently maximized.
    pub fn is_window_maximized(&self) -> bool {
        self.window.as_ref().is_some_and(|w| w.is_maximized())
    }

    /// Returns `true` if the application window is currently minimized, if supported by the OS platform.
    pub fn is_window_minimized(&self) -> Option<bool> {
        self.window.as_ref().and_then(|w| w.is_minimized())
    }

    /// Sets whether the application window is in fullscreen mode.
    pub fn set_window_fullscreen(&self, fullscreen: bool) {
        if let Some(window) = self.window.as_ref() {
            window.set_fullscreen(if fullscreen {
                Some(::winit::monitor::Fullscreen::Borderless(None))
            } else {
                None
            });
        }
    }

    /// Returns `true` if the application window is currently in fullscreen mode.
    pub fn is_window_fullscreen(&self) -> bool {
        self.window
            .as_ref()
            .is_some_and(|w| w.fullscreen().is_some())
    }

    /// Toggles fullscreen mode on the application window.
    pub fn toggle_window_fullscreen(&self) {
        let current = self.is_window_fullscreen();
        self.set_window_fullscreen(!current);
    }

    /// Returns the current tiling edges if the window is tiled.
    pub fn window_tiled_edges(&self) -> TiledEdges {
        if let Some(tiled) = self.window_tiled_override {
            if tiled {
                if !self.window_tiled_edges.is_empty() {
                    self.window_tiled_edges
                } else {
                    TiledEdges::all()
                }
            } else {
                TiledEdges::empty()
            }
        } else if let Some(window) = self.window.as_ref() {
            window.tiled_edges().unwrap_or(self.window_tiled_edges)
        } else {
            self.window_tiled_edges
        }
    }

    /// Returns `true` if the window is currently tiled, maximized, or fullscreen.
    pub fn is_window_tiled(&self) -> bool {
        if let Some(tiled) = self.window_tiled_override {
            return tiled;
        }
        !self.window_tiled_edges().is_empty()
            || self.is_window_maximized()
            || self.is_window_fullscreen()
    }

    /// Explicitly overrides the tiled state of the window.
    pub fn set_window_tiled_override(&mut self, tiled: Option<bool>) {
        self.window_tiled_override = tiled;
        if tiled == Some(false) {
            self.window_tiled_edges = TiledEdges::empty();
        }
    }

    /// Explicitly overrides the tiled edges of the window.
    pub fn set_window_tiled_edges_override(&mut self, edges: Option<TiledEdges>) {
        if let Some(e) = edges {
            self.window_tiled_edges = e;
            self.window_tiled_override = Some(!e.is_empty());
        } else {
            self.window_tiled_override = None;
            self.window_tiled_edges = TiledEdges::empty();
        }
    }

    /// Requests a new frame redraw on the associated window.
    pub fn request_frame(&self) {
        if let Some(window) = self.window.as_ref() {
            window.request_redraw();
        }
    }

    /// Returns `true` if the layout engine has any dirty nodes pending recomputation.
    pub fn has_dirties(&self) -> bool {
        !self.layout.dirties.is_empty()
    }

    /// Destroys a node and all of its recursive children from the layout engine and cleans up associated text/effect state.
    pub fn destroy_node(&mut self, node: Node) {
        let accessibility_nodes = &mut self.accessibility_nodes;
        let accessible_parts = &mut self.accessible_parts;
        let dirty_accessibility = &mut self.dirty_accessibility;
        let effects = &mut self.effects;
        let dirty_effects = &mut self.dirty_effects;
        let dirty_text = &mut self.dirty_text;
        let canvases = &self.canvases;
        let images = &self.images;
        let svgs = &self.svgs;
        let scrollbars = &mut self.scrollbars;
        let style_layers = &mut self.style_layers;
        let ensure_visible_requests = &mut self.ensure_visible_requests;
        let node_sources = &mut self.node_sources;
        let node_cursors = &mut self.node_cursors;
        let widget_cursors = &mut self.widget_cursors;
        let focused_node = &mut self.focused_node;
        let focusable_nodes = &mut self.focusable_nodes;
        let highlight_node = &mut self.highlight_node;
        let captured_pointer = &mut self.captured_pointer;
        let morph_registry = &mut self.morph_registry;
        let morph_nodes_by_id = &mut self.morph_nodes_by_id;
        let morph_suppressed_nodes = &mut self.morph_suppressed_nodes;
        let morph_flight_nodes = &mut self.morph_flight_nodes;

        self.layout.destroy_node_with(node.0, |destroyed_id| {
            let n = Node(destroyed_id);
            accessibility_nodes.remove(&n);
            accessible_parts.remove(&n);
            dirty_accessibility.remove(&n);
            effects.remove(&n);
            dirty_effects.remove(&n);
            dirty_text.remove(&n);
            canvases.borrow_mut().remove(&n);
            images.borrow_mut().remove(&n);
            svgs.borrow_mut().remove(&n);
            scrollbars.remove(&n);
            style_layers.remove(&n);
            ensure_visible_requests.remove(&n);
            node_sources.remove(&n);
            node_cursors.remove(&n);
            widget_cursors.remove(&n);
            morph_suppressed_nodes.remove(&n);
            morph_flight_nodes.remove(&n);
            if let Some(info) = morph_registry.remove(&n)
                && let Some(list) = morph_nodes_by_id.get_mut(&info.id)
            {
                list.retain(|x| *x != n);
                if list.is_empty() {
                    morph_nodes_by_id.remove(&info.id);
                }
            }

            if *focused_node == Some(n) {
                *focused_node = None;
            }
            if *highlight_node == Some(n) {
                *highlight_node = None;
            }
            if captured_pointer.as_ref().is_some_and(|c| c.node == n) {
                *captured_pointer = None;
            }
            focusable_nodes.retain(|&x| x != n);
        });
    }

    pub(crate) fn push_style_layer(&mut self, node: Node, style: Style) -> usize {
        // A view without a node: its style is pushed once it has one.
        if !node.is_valid() {
            return 0;
        }
        let layers = self.style_layers.entry(node).or_default();
        let index = layers.len();
        layers.push(style);
        index
    }

    pub(crate) fn set_style_layer(&mut self, node: Node, index: usize, style: Style) {
        if let Some(slot) = self
            .style_layers
            .get_mut(&node)
            .and_then(|l| l.get_mut(index))
        {
            *slot = style;
        }
    }

    pub(crate) fn style_layer_count(&self, node: Node) -> usize {
        self.style_layers.get(&node).map_or(0, Vec::len)
    }

    pub(crate) fn merged_style_layers(&self, node: Node) -> Option<Style> {
        let layers = self.style_layers.get(&node)?;
        let mut iter = layers.iter();
        let mut merged = iter.next()?.clone();
        for layer in iter {
            merged = merged.merge(layer.clone());
        }
        Some(merged)
    }

    /// Attaches or updates semantic accessibility metadata for `node`.
    pub fn set_accessible(&mut self, node: Node, info: AccessibleInfo) {
        if !node.is_valid() {
            return;
        }
        self.dirty_accessibility.insert(node);
        self.accessibility_nodes.insert(node, info);
    }

    /// Retrieves semantic accessibility metadata for `node`, if any.
    pub fn get_accessible(&self, node: Node) -> Option<&AccessibleInfo> {
        self.accessibility_nodes.get(&node)
    }

    /// Removes semantic accessibility metadata for `node`, if any.
    pub fn remove_accessible(&mut self, node: Node) -> Option<AccessibleInfo> {
        if !node.is_valid() {
            return None;
        }
        self.dirty_accessibility.insert(node);
        self.accessibility_nodes.remove(&node)
    }

    /// Has the `accessible_*` modifiers of the widget at `node` describe `part`,
    /// one of its inner nodes: the one that takes the focus and the clicks.
    pub(crate) fn set_accessible_part(&mut self, node: Node, part: Node) {
        self.accessible_parts.insert(node, part);
    }

    /// The node that speaks for the widget at `node`: `node`, or a part of it.
    pub(crate) fn accessible_part(&self, node: Node) -> Node {
        self.accessible_parts.get(&node).copied().unwrap_or(node)
    }

    /// Generates an `accesskit::TreeUpdate` snapshot from the current UI layout tree.
    pub fn build_accesskit_tree_update(&mut self, is_full: bool) -> accesskit::TreeUpdate {
        crate::accessibility::build_tree_update(self, is_full)
    }

    /// Attaches `node` as the root node of the layout tree.
    pub fn root_attach(&mut self, node: Node) {
        self.base_layer.state.root_node = Some(node);
        self.layout.root_attach(node.0);
    }

    /// Detaches the current root node from the layout tree without destroying it.
    pub fn root_drop(&mut self) {
        self.base_layer.state.root_node = None;
        self.layout.root_drop();
    }

    /// Computes the complete bottom-up and top-down layout pass across the node tree given `viewport_width` and `viewport_height`.
    pub fn compute_layout(&mut self, viewport_width: f32, viewport_height: f32) {
        if self.viewport_size != (viewport_width, viewport_height) {
            self.viewport_size = (viewport_width, viewport_height);
            if let Some(root) = self.layout.root {
                self.layout.set_dirty(root);
            }
        }
        // Boxes snap to the window's device pixels.
        self.layout.set_scale_factor(self.scale_factor);
        // Text shapes its font size against the same units as the layout.
        self.text_context.lock().unwrap().units =
            self.layout.units(viewport_width, viewport_height);
        let mut layout = std::mem::take(&mut self.layout);
        let mut sizing_func = self.text_sizing_func.take();
        let text_context = self.text_context.clone();

        layout.compute_layout(
            viewport_width,
            viewport_height,
            |node_id, text, userdata, avail_w, avail_h| {
                if let Some(func) = sizing_func.as_mut() {
                    let out = func(self, Node(node_id), text, userdata, avail_w, avail_h);
                    crate::layout::TextMetrics {
                        width: out.computed_width,
                        height: out.computed_height,
                        baseline_offset: out.baseline_offset,
                    }
                } else {
                    let default_style = TextStyle::default();
                    let (style, spans) = if let Some(info) =
                        userdata.and_then(|u| u.downcast_ref::<crate::TextRenderInfo>())
                    {
                        (&info.style, &info.spans[..])
                    } else if let Some(style) = userdata.and_then(|u| u.downcast_ref::<TextStyle>())
                    {
                        (style, &[][..])
                    } else {
                        (&default_style, &[][..])
                    };
                    let out = crate::text::measure_text(
                        text,
                        style,
                        avail_w,
                        avail_h,
                        &text_context,
                        spans,
                    );
                    crate::layout::TextMetrics {
                        width: out.computed_width,
                        height: out.computed_height,
                        baseline_offset: out.baseline_offset,
                    }
                }
            },
        );

        self.layout = layout;
        self.text_sizing_func = sizing_func;

        self.clamp_scroll_offsets(viewport_width, viewport_height);
    }

    fn clamp_scroll_offsets(&mut self, viewport_width: f32, viewport_height: f32) {
        if self.layout.layout_order.is_empty() {
            return;
        }

        let nodes: Vec<Node> = self.layout.layout_order.iter().map(|&n| Node(n)).collect();

        let mut any_clamped = false;
        for node in nodes {
            if !node.is_valid() {
                continue;
            }

            // Borrowed, not cloned: this runs for every node after each layout.
            if let Some((overflow, scroll)) = self
                .layout
                .get_constraints(node.0)
                .map(|c| (c.overflow, c.scroll))
            {
                let is_scrollable_y =
                    overflow == crate::Overflow::Scroll || overflow == crate::Overflow::Auto;
                let is_scrollable_x = overflow == crate::Overflow::Scroll
                    || overflow == crate::Overflow::Auto
                    || overflow == crate::Overflow::Hidden;

                if (is_scrollable_y || is_scrollable_x)
                    && let Some(computed) = node.get_computed(self)
                {
                    let content_h = node.compute_content_height(self);
                    let max_scroll_y = (content_h - computed.h).max(0.0);

                    let content_w = computed.content_w.max(computed.w);
                    let max_scroll_x = (content_w - computed.w).max(0.0);

                    let mut new_y = scroll.y;
                    let mut new_x = scroll.x;

                    if is_scrollable_y && new_y > max_scroll_y {
                        new_y = max_scroll_y;
                    }
                    if is_scrollable_x && new_x > max_scroll_x {
                        new_x = max_scroll_x;
                    }

                    if (new_y - scroll.y).abs() > 0.001 || (new_x - scroll.x).abs() > 0.001 {
                        node.update_constraints(self, |c| {
                            c.scroll.y = new_y;
                            c.scroll.x = new_x;
                        });
                        any_clamped = true;
                    }
                }
            }
        }

        if any_clamped {
            let mut layout = std::mem::take(&mut self.layout);
            let mut sizing_func = self.text_sizing_func.take();
            let text_context = self.text_context.clone();

            layout.compute_layout(
                viewport_width,
                viewport_height,
                |node_id, text, userdata, avail_w, avail_h| {
                    if let Some(func) = sizing_func.as_mut() {
                        let out = func(self, Node(node_id), text, userdata, avail_w, avail_h);
                        crate::layout::TextMetrics {
                            width: out.computed_width,
                            height: out.computed_height,
                            baseline_offset: out.baseline_offset,
                        }
                    } else {
                        let default_style = TextStyle::default();
                        let (style, spans) = if let Some(info) =
                            userdata.and_then(|u| u.downcast_ref::<crate::TextRenderInfo>())
                        {
                            (&info.style, &info.spans[..])
                        } else if let Some(style) =
                            userdata.and_then(|u| u.downcast_ref::<TextStyle>())
                        {
                            (style, &[][..])
                        } else {
                            (&default_style, &[][..])
                        };
                        let out = crate::text::measure_text(
                            text,
                            style,
                            avail_w,
                            avail_h,
                            &text_context,
                            spans,
                        );
                        crate::layout::TextMetrics {
                            width: out.computed_width,
                            height: out.computed_height,
                            baseline_offset: out.baseline_offset,
                        }
                    }
                },
            );

            self.layout = layout;
            self.text_sizing_func = sizing_func;
        }
    }

    /// Flattens the layout hierarchy into a Z-sorted render command queue clipped to `viewport`.
    pub fn build_render_list(&mut self, viewport: Rect) {
        self.layout.build_render_list(viewport);
    }

    /// Returns an iterator yielding low-level `RenderCommand` items generated by `build_render_list`.
    pub fn render_list(&self) -> impl Iterator<Item = RenderCommand<'_>> {
        self.layout
            .render_list
            .iter()
            .map(|cmd| RenderCommand { cmd })
    }

    /// Returns a single `RenderCommand` by index in the current render list.
    pub fn render_command(&self, index: usize) -> Option<RenderCommand<'_>> {
        self.layout
            .render_list
            .get(index)
            .map(|cmd| RenderCommand { cmd })
    }

    /// Sets the custom text sizing trampoline callback invoked by the layout engine during layout computation.
    pub fn set_text_sizing_func<F>(&mut self, func: F)
    where
        F: Fn(&mut Context, Node, &str, Option<&dyn std::any::Any>, f32, f32) -> TextComputedOutput
            + 'static,
    {
        self.text_sizing_func = Some(Box::new(func));
    }

    /// Registers raw font bytes (.ttf or .otf) into the shared text context.
    pub fn register_fonts(&mut self, font_data: Vec<u8>) {
        self.text_context.lock().unwrap().register_fonts(font_data);
    }

    /// Loads and registers a font file from disk into the shared text context.
    pub fn register_font_file(&mut self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
        self.text_context.lock().unwrap().register_font_file(path)
    }

    /// Performs a fast $O(1)$ scalar hit test at `(x, y)` and returns a list of hit nodes ordered from top-most child to parent.
    pub fn pick(&mut self, x: f32, y: f32) -> Vec<Node> {
        self.layout.pick(x, y).iter().map(|&n| Node(n)).collect()
    }

    /// Records the Rust source code location for a layout node.
    pub fn set_node_source(&mut self, node: Node, loc: SourceLocation) {
        self.node_sources.insert(node, loc);
    }

    /// Retrieves the source code definition location for a layout node, if recorded.
    pub fn get_node_source(&self, node: Node) -> Option<SourceLocation> {
        self.node_sources.get(&node).copied()
    }

    /// Registers a node with a morph identifier for shared element transitions.
    pub fn register_morph_node(&mut self, node: Node, id: MorphId, transition: MorphTransition) {
        if !node.is_valid() {
            return;
        }
        let info = MorphInfo {
            node,
            id: id.clone(),
            transition,
        };
        self.morph_registry.insert(node, info);
        self.morph_nodes_by_id.entry(id).or_default().push(node);
    }

    /// Unregisters a morph node from the context registry.
    pub fn unregister_morph_node(&mut self, node: Node) {
        if let Some(info) = self.morph_registry.remove(&node)
            && let Some(list) = self.morph_nodes_by_id.get_mut(&info.id)
        {
            list.retain(|n| *n != node);
            if list.is_empty() {
                self.morph_nodes_by_id.remove(&info.id);
            }
        }
    }

    /// The morphable nodes of `root`'s subtree (`root` included), in tree
    /// (pre-order) order: the order the views declare them and paint in.
    pub fn morph_nodes_in_tree_order(&self, root: Node) -> Vec<Node> {
        let mut out = Vec::new();
        if self.morph_registry.is_empty() {
            return out;
        }
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if self.morph_registry.contains_key(&node) {
                out.push(node);
            }
            let first = stack.len();
            stack.extend(node.children_iter(self));
            stack[first..].reverse();
        }
        out
    }

    /// Discovers matching pairs of morphable elements between an outgoing and incoming view subtree.
    ///
    /// Pairs come out in the tree order of their targets, so flights (which
    /// all share one z-index) paint the way the incoming view would.
    pub fn find_morph_pairs(&self, out_root: Node, cur_root: Node) -> Vec<MorphPair> {
        let mut pairs = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for target_node in self.morph_nodes_in_tree_order(cur_root) {
            let Some(id) = self.morph_registry.get(&target_node).map(|i| &i.id) else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(nodes) = self.morph_nodes_by_id.get(id) else {
                continue;
            };
            let mut source = None;
            let mut target = None;
            for &node in nodes {
                if node.is_descendant_of(self, out_root) || node == out_root {
                    if let Some(info) = self.morph_registry.get(&node) {
                        source = Some(info.clone());
                    }
                } else if (node.is_descendant_of(self, cur_root) || node == cur_root)
                    && let Some(info) = self.morph_registry.get(&node)
                {
                    target = Some(info.clone());
                }
            }
            if let (Some(source), Some(target)) = (source, target) {
                pairs.push(MorphPair {
                    id: id.clone(),
                    source,
                    target,
                });
            }
        }
        pairs
    }

    /// Returns true if a morph flight goes from or to `node` or one of its
    /// descendants, whether the flying node is still in place or already in
    /// its shuttle (its placeholder is where it was).
    pub fn is_morph_active_for(&self, node: Node) -> bool {
        self.morph_flight_nodes
            .iter()
            .any(|&n| self.layout.is_valid(n.0) && n.is_descendant_of(self, node))
    }

    /// Returns true if `node` itself is an end of a morph flight: its shuttle,
    /// not its view, animates it until the flight lands.
    pub fn is_morph_flying(&self, node: Node) -> bool {
        self.morph_flight_nodes.contains(&node)
    }

    /// Returns the currently attached root node of the layout tree, if any.
    pub fn root_node(&self) -> Option<Node> {
        self.layout
            .root
            .map(Node)
            .or(self.base_layer.state.root_node)
    }

    /// Counts total active layout nodes in the layout engine.
    pub fn count_nodes(&self) -> usize {
        let mut count = 0;
        if let Some(root) = self.root_node() {
            count = 1 + self.count_children_recursive(root);
        }
        count
    }

    fn count_children_recursive(&self, node: Node) -> usize {
        let children = node.children(self);
        let mut count = children.len();
        for child in children {
            count += self.count_children_recursive(child);
        }
        count
    }

    /// Builds a hierarchical debug snapshot of the entire layout tree for inspector frontends.
    pub fn build_debug_snapshot(
        &self,
        viewport_w: f32,
        viewport_h: f32,
        hovered_node: Option<Node>,
    ) -> LayoutSnapshot {
        let root = self.root_node().and_then(|r| self.build_node_debug_info(r));
        let total_nodes = self.count_nodes();
        LayoutSnapshot {
            root,
            total_nodes,
            viewport_w,
            viewport_h,
            hovered_node: hovered_node.map(|n| n.id()),
        }
    }

    fn build_node_debug_info(&self, node: Node) -> Option<NodeDebugInfo> {
        let computed = node.get_computed(self)?;
        let constraints = node.get_constraints(self);
        let source = self.get_node_source(node);
        let text = node.get_text(self).map(|s| s.to_string());

        let name = if let Some(src) = source {
            src.type_name.to_string()
        } else if text.is_some() {
            "Text".to_string()
        } else {
            format!("Node(#{})", node.id())
        };

        let metrics = if let Some(cons) = constraints {
            crate::debugger::NodeBoxMetrics {
                x: computed.x,
                y: computed.y,
                w: computed.w,
                h: computed.h,
                content_w: computed.content_w,
                content_h: computed.content_h,
                pad_top: computed.padding.top,
                pad_bottom: computed.padding.bottom,
                pad_left: computed.padding.left,
                pad_right: computed.padding.right,
                border_top: computed.border.top,
                border_bottom: computed.border.bottom,
                border_left: computed.border.left,
                border_right: computed.border.right,
                flex_direction: format!("{:?}", cons.flex_direction),
                flex_grow: cons.flex_grow,
                flex_shrink: cons.flex_shrink,
            }
        } else {
            crate::debugger::NodeBoxMetrics {
                x: computed.x,
                y: computed.y,
                w: computed.w,
                h: computed.h,
                content_w: computed.content_w,
                content_h: computed.content_h,
                ..Default::default()
            }
        };

        let children = node
            .children(self)
            .into_iter()
            .filter_map(|c| self.build_node_debug_info(c))
            .collect();

        Some(NodeDebugInfo {
            id: node.id(),
            name,
            source,
            metrics,
            text,
            children,
        })
    }

    /// Requests the application window / event loop to terminate gracefully.
    pub fn request_window_close(&mut self) {
        self.close_requested = true;
        self.request_frame();
    }

    /// Returns `true` if an application window close was requested.
    pub fn is_close_requested(&self) -> bool {
        self.close_requested
    }
}

pub mod text_property {
    pub use parley::layout::Alignment;
    pub use parley::style::*;
}

pub mod winit {
    pub use winit::*;
}

pub mod wgpu {
    pub use wgpu::*;
}

pub mod accesskit {
    pub use accesskit::*;
}

pub mod bytemuck {
    pub use bytemuck::*;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::Effects;
    use crate::image::{ImageData, ObjectFit};
    use crate::style::ScrollbarStyle;

    #[test]
    fn test_destroy_node_recursive_cleanup() {
        let mut ctx = Context::new();

        let parent = ctx.create_node();
        let child1 = ctx.create_node();
        let child2 = ctx.create_node();
        let grand_child = ctx.create_node();

        parent.append(&mut ctx, child1);
        parent.append(&mut ctx, child2);
        child1.append(&mut ctx, grand_child);

        // Attach various resources to parent, child1, child2, and grand_child
        child1.set_effects(&mut ctx, Effects::default());
        grand_child.set_scrollbar_style(&mut ctx, ScrollbarStyle::default());
        ctx.set_accessible(child2, AccessibleInfo::new(accesskit::Role::Button));

        ctx.images.borrow_mut().insert(
            grand_child,
            (
                ImageData {
                    id: 42,
                    width: 100,
                    height: 100,
                    pixels: std::sync::Arc::from([]),
                    mipmaps: std::sync::Arc::new(std::sync::OnceLock::new()),
                },
                ObjectFit::Cover,
            ),
        );

        ctx.focused_node = Some(child2);
        assert_eq!(ctx.focused_node(), Some(child2));

        // Verify elements exist prior to destruction
        assert!(ctx.effects.contains_key(&child1));
        assert!(ctx.scrollbars.contains_key(&grand_child));
        assert!(ctx.accessibility_nodes.contains_key(&child2));
        assert!(ctx.images.borrow().contains_key(&grand_child));

        // Destroy the root parent
        ctx.destroy_node(parent);

        // Verify that ALL nodes (parent and all recursive descendants) are completely purged
        assert!(!ctx.effects.contains_key(&child1));
        assert!(!ctx.scrollbars.contains_key(&grand_child));
        assert!(!ctx.accessibility_nodes.contains_key(&child2));
        assert!(!ctx.images.borrow().contains_key(&grand_child));
        assert_eq!(ctx.focused_node(), None);
        assert!(!ctx.layout.is_valid(parent.0));
        assert!(!ctx.layout.is_valid(child1.0));
        assert!(!ctx.layout.is_valid(child2.0));
        assert!(!ctx.layout.is_valid(grand_child.0));
    }
}
