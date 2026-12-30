//! The window's end of the layout debugger.

use crate::{
    Context, Node,
    debugger::{DebugCommand, DebugEvent, DebuggerThread, NodeDetails},
};
use std::sync::mpsc::TryRecvError;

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
        }
    }

    /// Does what the debugger asked for. Returns `false` once it has quit.
    pub(super) fn run_commands(&mut self, ctx: &mut Context) -> bool {
        loop {
            match self.debugger.commands.try_recv() {
                Ok(DebugCommand::HighlightNode(node)) => ctx.highlight_node = node,
                Ok(DebugCommand::InspectNode(node)) => {
                    self.inspected = node;
                    self.sent_details = None;
                }
                Ok(DebugCommand::RequestTree) => self.tree_requested = true,
                Err(TryRecvError::Empty) => break,
                Ok(DebugCommand::Detach) | Err(TryRecvError::Disconnected) => {
                    ctx.highlight_node = None;
                    return false;
                }
            }
        }
        self.publish(ctx);
        true
    }

    /// Sends what the debugger waits for, if it changed.
    pub(super) fn publish(&mut self, ctx: &Context) {
        // Every layout, scroll or change of the tree makes a new render list.
        let generation = ctx.layout.render_list_generation;
        if self.tree_requested && self.sent_generation != Some(generation) {
            self.tree_requested = false;
            self.sent_generation = Some(generation);
            self.send(DebugEvent::TreeUpdated(Box::new(
                ctx.build_debug_snapshot(),
            )));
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

    /// The pointer is now over `node`.
    pub(super) fn hover(&mut self, node: Option<Node>) {
        if self.hovered != node {
            self.hovered = node;
            self.send(DebugEvent::HoveredNode(node));
        }
    }

    fn send(&self, event: DebugEvent) {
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
        debugger::DebugCommander,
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
    fn test_a_debugger_that_quits_leaves_no_highlight() {
        let mut ctx = Context::new();
        let (first, _) = two_texts(&mut ctx);

        let (mut quits, commander, _events) = link();
        commander.send(DebugCommand::HighlightNode(Some(first)));
        assert!(quits.run_commands(&mut ctx));
        assert_eq!(ctx.highlight_node, Some(first));
        commander.send(DebugCommand::Detach);
        assert!(!quits.run_commands(&mut ctx));
        assert_eq!(ctx.highlight_node, None);

        // One that crashed says nothing.
        let (mut crashes, commander, _events) = link();
        drop(commander);
        assert!(!crashes.run_commands(&mut ctx));
    }
}
