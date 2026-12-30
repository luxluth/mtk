//! The window's end of the layout debugger.

use crate::{
    Context, Node,
    debugger::{DebugCommand, DebugEvent, DebuggerThread, NodeDetails},
};
use std::sync::mpsc::TryRecvError;

/// Whether the user is choosing an element of the window.
#[derive(Clone, Copy, PartialEq)]
enum Pick {
    Off,
    /// `before` is the node to highlight again if they give up.
    Choosing {
        before: Option<Node>,
    },
    /// Done by a press, whose release the views must not see either.
    Releasing,
}

/// Answers a debugger, which runs on its own thread.
///
/// The debugger asks for the tree once, and gets one answer: now if the tree
/// changed since the last one, or else when it next does. It asks again when it
/// has shown it, so a still window sends nothing, and an animated one no more
/// than the debugger can show.
pub(super) struct DebugLink {
    debugger: DebuggerThread,
    /// The debugger waits for a tree.
    tree_requested: bool,
    /// The render list's generation when the last tree was sent.
    sent_generation: Option<u64>,
    /// The node whose details the debugger shows.
    inspected: Option<Node>,
    /// The last details sent, or `None` if those of `inspected` never were.
    sent_details: Option<Option<Box<NodeDetails>>>,
    hovered: Option<Node>,
    pick: Pick,
    /// The debugger wants a report of each frame.
    pub(super) watches_frames: bool,
}

impl DebugLink {
    pub(super) fn new(debugger: DebuggerThread) -> Self {
        Self {
            debugger,
            tree_requested: false,
            sent_generation: None,
            inspected: None,
            sent_details: None,
            hovered: None,
            pick: Pick::Off,
            watches_frames: false,
        }
    }

    /// Does what the debugger asked for. Returns `false` once it has quit.
    pub(super) fn run_commands(&mut self, ctx: &mut Context) -> bool {
        loop {
            match self.debugger.commands.try_recv() {
                Ok(DebugCommand::HighlightNode(node)) => {
                    ctx.highlight_node = node;
                    if let Pick::Choosing { before } = &mut self.pick {
                        *before = node;
                    }
                }
                Ok(DebugCommand::InspectNode(node)) => {
                    self.inspected = node;
                    self.sent_details = None;
                }
                Ok(DebugCommand::RequestTree) => self.tree_requested = true,
                Ok(DebugCommand::PickNode) => {
                    if !self.is_picking() {
                        self.pick = Pick::Choosing {
                            before: ctx.highlight_node,
                        };
                    }
                }
                Ok(DebugCommand::CancelPick) => {
                    self.stop_picking(ctx);
                }
                Ok(DebugCommand::EditStyle {
                    node,
                    property,
                    value,
                }) => ctx.edit_style(node, property, value),
                Ok(DebugCommand::ResetStyle(node)) => ctx.reset_style(node),
                Ok(DebugCommand::WatchFrames(on)) => self.watches_frames = on,
                Err(TryRecvError::Empty) => break,
                Ok(DebugCommand::Detach) | Err(TryRecvError::Disconnected) => {
                    ctx.highlight_node = None;
                    ctx.reset_all_styles();
                    return false;
                }
            }
        }
        self.publish(ctx);
        true
    }

    /// Sends what the debugger waits for, if it changed.
    pub(super) fn publish(&mut self, ctx: &Context) {
        if self.tree_requested {
            self.send_tree(ctx);
        }

        let details = self
            .inspected
            .and_then(|node| ctx.debug_node_details(node))
            .map(Box::new);
        if self.sent_details.as_ref() != Some(&details) {
            self.send(DebugEvent::NodeInspected(details.clone()));
            self.sent_details = Some(details);
        }
    }

    /// Sends the tree, if it changed since the last one.
    fn send_tree(&mut self, ctx: &Context) {
        // Every layout, scroll or change of the tree makes a new render list.
        let generation = ctx.layout.render_list_generation;
        if self.sent_generation != Some(generation) {
            self.tree_requested = false;
            self.sent_generation = Some(generation);
            self.send(DebugEvent::TreeUpdated(Box::new(
                ctx.build_debug_snapshot(),
            )));
        }
    }

    pub(super) fn is_picking(&self) -> bool {
        matches!(self.pick, Pick::Choosing { .. })
    }

    /// Highlights what a click at `pos` would choose.
    pub(super) fn aim(&mut self, pos: (f32, f32), ctx: &mut Context) {
        let node = ctx.pick(pos.0, pos.1).first().copied();
        ctx.highlight_node = node;
        self.hover(node);
    }

    /// Chooses the element at `pos`, if there is one.
    pub(super) fn choose(&mut self, pos: (f32, f32), ctx: &mut Context) {
        self.aim(pos, ctx);
        if let Some(node) = ctx.highlight_node {
            // The debugger must know the node to select it.
            self.send_tree(ctx);
            self.send(DebugEvent::NodePicked(Some(node)));
            self.pick = Pick::Releasing;
        }
    }

    /// Escape was pressed while choosing.
    pub(super) fn give_up(&mut self, ctx: &mut Context) {
        if self.stop_picking(ctx) {
            self.send(DebugEvent::NodePicked(None));
            self.pick = Pick::Releasing;
        }
    }

    /// Returns `false` if nothing was being chosen.
    fn stop_picking(&mut self, ctx: &mut Context) -> bool {
        let Pick::Choosing { before } = self.pick else {
            return false;
        };
        ctx.highlight_node = before;
        self.pick = Pick::Off;
        true
    }

    /// Whether a press (or a release) belongs to the end of a choice, and is
    /// not for the views.
    pub(super) fn takes_release(&mut self, pressed: bool) -> bool {
        let releasing = self.pick == Pick::Releasing;
        if releasing {
            self.pick = Pick::Off;
        }
        releasing && !pressed
    }

    /// The pointer is now over `node`.
    pub(super) fn hover(&mut self, node: Option<Node>) {
        if self.hovered != node {
            self.hovered = node;
            self.send(DebugEvent::HoveredNode(node));
        }
    }

    pub(super) fn send(&self, event: DebugEvent) {
        // It fails once the debugger quit, which `run_commands` finds out.
        let _ = self.debugger.events.send(event);
    }
}

impl Drop for DebugLink {
    /// Waits for the debugger to give the terminal back: the program often
    /// ends right after its window.
    fn drop(&mut self) {
        self.send(DebugEvent::Closed);
        if let Some(thread) = self.debugger.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Size, Style,
        debugger::{DebugCommander, Property, PropertyValue},
        style::Rect,
        ui::{View, ViewStyleExt, widgets::column, widgets::text},
    };
    use std::sync::mpsc::{Receiver, channel};

    fn link() -> (DebugLink, DebugCommander, Receiver<DebugEvent>) {
        let (events, rx_events) = channel();
        let (tx_commands, commands) = channel();
        let link = DebugLink::new(DebuggerThread {
            events,
            commands,
            thread: None,
        });
        (link, DebugCommander::new(tx_commands, || {}), rx_events)
    }

    fn frame(ctx: &mut Context) {
        ctx.compute_layout(800.0, 600.0);
        ctx.build_render_list(Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        });
    }

    fn two_texts(ctx: &mut Context) -> (Node, Node) {
        let sized = || Style::new().width(Size::px(100.0)).height(Size::px(20.0));
        let view = column((
            text::<_, ()>("a").style(sized()),
            text::<_, ()>("b").style(sized()),
        ));
        let element = View::<()>::build(&view, ctx);
        let root = View::<()>::get_node(&view, &element);
        ctx.root_attach(root);
        frame(ctx);
        let children = root.children(ctx);
        (children[0], children[1])
    }

    #[test]
    fn test_a_tree_is_sent_once_per_request_and_change() {
        let mut ctx = Context::new();
        let (first, _) = two_texts(&mut ctx);
        let (mut link, commander, events) = link();
        let trees = || {
            events
                .try_iter()
                .filter(|e| matches!(e, DebugEvent::TreeUpdated(_)))
                .count()
        };

        assert!(link.run_commands(&mut ctx));
        assert_eq!(trees(), 0, "nobody asked");

        commander.send(DebugCommand::RequestTree);
        link.run_commands(&mut ctx);
        assert_eq!(trees(), 1);

        commander.send(DebugCommand::RequestTree);
        link.run_commands(&mut ctx);
        frame(&mut ctx);
        link.publish(&ctx);
        assert_eq!(trees(), 0, "nothing changed");

        for label in ["c", "d"] {
            first.set_text(&mut ctx, label);
            frame(&mut ctx);
            link.publish(&ctx);
        }
        assert_eq!(trees(), 1, "one answer to one request");
    }

    #[test]
    fn test_details_are_sent_when_they_change() {
        let mut ctx = Context::new();
        let (first, second) = two_texts(&mut ctx);
        let (mut link, commander, events) = link();
        let details = || -> Vec<_> {
            events
                .try_iter()
                .filter_map(|e| match e {
                    DebugEvent::NodeInspected(details) => Some(details.map(|d| d.id)),
                    _ => None,
                })
                .collect()
        };
        link.publish(&ctx);
        details();

        commander.send(DebugCommand::InspectNode(Some(first)));
        link.run_commands(&mut ctx);
        link.publish(&ctx);
        assert_eq!(details(), [Some(first)]);

        second.set_text(&mut ctx, "another node");
        frame(&mut ctx);
        link.publish(&ctx);
        assert_eq!(details(), []);

        first.set_text(&mut ctx, "this node");
        frame(&mut ctx);
        link.publish(&ctx);
        assert_eq!(details(), [Some(first)]);

        ctx.destroy_node(first);
        link.publish(&ctx);
        assert_eq!(details(), [None]);
    }

    #[test]
    fn test_picking_sends_the_tree_then_the_node() {
        let mut ctx = Context::new();
        let (first, second) = two_texts(&mut ctx);
        let (mut link, commander, events) = link();
        let center = |ctx: &Context, node: Node| {
            let c = node.get_computed(ctx).unwrap();
            (c.x + c.w / 2.0, c.y + c.h / 2.0)
        };
        let (on_first, on_second) = (center(&ctx, first), center(&ctx, second));

        commander.send(DebugCommand::PickNode);
        link.run_commands(&mut ctx);
        assert!(link.is_picking());
        link.aim(on_first, &mut ctx);
        assert_eq!(ctx.highlight_node, Some(first));
        while events.try_recv().is_ok() {}

        link.choose(on_second, &mut ctx);
        assert!(matches!(
            events.try_iter().collect::<Vec<_>>()[..],
            [
                DebugEvent::HoveredNode(_),
                DebugEvent::TreeUpdated(_),
                DebugEvent::NodePicked(Some(n)),
            ] if n == second
        ));
        assert_eq!(ctx.highlight_node, Some(second));

        assert!(!link.is_picking());
        assert!(link.takes_release(false), "the release of that click");
        assert!(!link.takes_release(true));
        assert!(!link.takes_release(false), "the next click is for the app");
    }

    #[test]
    fn test_giving_up_a_pick_restores_the_highlight() {
        let mut ctx = Context::new();
        let (first, second) = two_texts(&mut ctx);
        let (mut link, commander, events) = link();
        let c = second.get_computed(&ctx).unwrap();

        for by_debugger in [true, false] {
            commander.send(DebugCommand::HighlightNode(Some(first)));
            commander.send(DebugCommand::PickNode);
            link.run_commands(&mut ctx);
            link.aim((c.x + 1.0, c.y + 1.0), &mut ctx);
            assert_eq!(ctx.highlight_node, Some(second));
            if by_debugger {
                commander.send(DebugCommand::CancelPick);
                link.run_commands(&mut ctx);
            } else {
                link.give_up(&mut ctx);
            }
            assert!(!link.is_picking());
            assert_eq!(ctx.highlight_node, Some(first));
        }
        let gave_up = |e: &DebugEvent| matches!(e, DebugEvent::NodePicked(None));
        assert_eq!(events.try_iter().filter(gave_up).count(), 1);
    }

    #[test]
    fn test_frames_are_watched_on_request() {
        let mut ctx = Context::new();
        let (mut link, commander, _events) = link();
        for on in [true, false] {
            commander.send(DebugCommand::WatchFrames(on));
            assert!(link.run_commands(&mut ctx));
            assert_eq!(link.watches_frames, on);
        }
    }

    #[test]
    fn test_a_debugger_that_quits_leaves_no_trace() {
        let mut ctx = Context::new();
        let (first, _) = two_texts(&mut ctx);

        let (mut quits, commander, _events) = link();
        commander.send(DebugCommand::HighlightNode(Some(first)));
        commander.send(DebugCommand::EditStyle {
            node: first,
            property: Property::Opacity,
            value: Some(PropertyValue::Number(0.5)),
        });
        assert!(quits.run_commands(&mut ctx));
        assert_eq!(ctx.highlight_node, Some(first));
        assert_eq!(first.get_effects(&ctx).unwrap().opacity, 0.5);
        commander.send(DebugCommand::Detach);
        assert!(!quits.run_commands(&mut ctx));
        assert_eq!(ctx.highlight_node, None);
        assert_eq!(first.get_effects(&ctx).unwrap().opacity, 1.0);

        // One that crashed says nothing.
        let (mut crashes, commander, _events) = link();
        drop(commander);
        assert!(!crashes.run_commands(&mut ctx));
    }
}
