use crate::debugger::edit::StylePart;
use crate::effects::Effects;
use crate::layout::NodeId;
use crate::style::{Computed, Constraints, ScrollbarStyle};
use crate::{AccessibleInfo, Context};
use std::sync::Arc;

/// An opaque, generational handle representing a UI layout element.
///
/// `Node` wraps a generational layout `NodeId`. Nodes form the tree hierarchy
/// and carry styling constraints ([`Constraints`](crate::style::Constraints)),
/// computed layout geometry ([`Computed`](crate::style::Computed)), text content, and visual effects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Node(pub NodeId);

impl std::ops::Deref for Node {
    type Target = NodeId;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Node {
    /// Returns the index of this node's slot, to show to people.
    ///
    /// Not unique over time: a new node may reuse the slot of a destroyed one.
    /// Compare or store the `Node` itself, which tells them apart.
    pub fn id(&self) -> u64 {
        self.0.index as u64
    }

    /// Returns the raw underlying layout node identifier.
    pub fn raw(&self) -> NodeId {
        self.0
    }

    /// Constructs a `Node` from a layout node handle.
    pub fn from_raw(raw: NodeId) -> Self {
        Node(raw)
    }

    /// Converts this node into a persistent 64-bit AccessKit NodeId preserving generation and index.
    #[inline(always)]
    pub fn to_accesskit_id(&self) -> accesskit::NodeId {
        crate::accessibility::to_accesskit_id(*self)
    }

    /// Reconstructs a `Node` from an AccessKit NodeId.
    #[inline(always)]
    pub fn from_accesskit_id(id: accesskit::NodeId) -> Self {
        crate::accessibility::from_accesskit_id(id)
    }

    pub fn get_invalid() -> Node {
        Node(NodeId::INVALID)
    }

    /// Prepend a child node to the start of the parent node tree.
    pub fn prepend(&self, ctxt: &mut Context, child: Node) -> bool {
        ctxt.layout.prepend(self.0, child.0)
    }

    /// Mark this node as dirty, forcing a layout recomputation for it and its ancestors.
    pub fn set_dirty(&self, ctxt: &mut Context) {
        ctxt.layout.set_dirty(self.0);
    }

    /// Remove a child node from its parent.
    ///
    /// If you want to completely remove the node and its subsequent children,
    /// consider calling [Context::destroy_node] after removing it from the parent layout hierarchy.
    pub fn remove(&self, ctxt: &mut Context) -> bool {
        ctxt.layout.remove(self.0)
    }

    /// Put a node after a designated sibling.
    pub fn put_after(&self, ctxt: &mut Context, sibling: Node) -> bool {
        ctxt.layout.put_after(sibling.0, self.0)
    }

    /// Put a node before a designated sibling.
    pub fn put_before(&self, ctxt: &mut Context, sibling: Node) -> bool {
        ctxt.layout.put_before(sibling.0, self.0)
    }

    /// Check if a node is valid.
    pub fn is_valid(&self) -> bool {
        self.0.is_valid()
    }

    /// Returns the parent of this node in the layout hierarchy, if any.
    pub fn parent(&self, ctxt: &Context) -> Option<Node> {
        ctxt.layout.parent(self.0).map(Node)
    }

    /// Returns the first child of this node in the layout hierarchy, if any.
    pub fn first_child(&self, ctxt: &Context) -> Option<Node> {
        ctxt.layout.first_child(self.0).map(Node)
    }

    /// Returns the last child of this node in the layout hierarchy, if any.
    pub fn last_child(&self, ctxt: &Context) -> Option<Node> {
        ctxt.layout.last_child(self.0).map(Node)
    }

    /// Returns the next sibling of this node in the layout hierarchy, if any.
    pub fn next_sibling(&self, ctxt: &Context) -> Option<Node> {
        ctxt.layout.next_sibling(self.0).map(Node)
    }

    /// Returns the previous sibling of this node in the layout hierarchy, if any.
    pub fn prev_sibling(&self, ctxt: &Context) -> Option<Node> {
        ctxt.layout.prev_sibling(self.0).map(Node)
    }

    /// Returns true if this node is equal to or a descendant of `ancestor`.
    pub fn is_descendant_of(&self, ctxt: &Context, ancestor: Node) -> bool {
        ctxt.layout.is_descendant_of(self.0, ancestor.0)
    }

    /// Returns an iterator over all direct children of this node in the layout hierarchy.
    pub fn children_iter<'a>(&self, ctxt: &'a Context) -> impl Iterator<Item = Node> + 'a {
        let mut curr = self.first_child(ctxt);
        std::iter::from_fn(move || {
            let next = curr?;
            curr = next.next_sibling(ctxt);
            Some(next)
        })
    }

    /// Attaches accessibility metadata to this layout node.
    pub fn set_accessible(&self, ctxt: &mut Context, info: AccessibleInfo) {
        ctxt.set_accessible(*self, info);
    }

    /// Retrieves accessibility metadata attached to this layout node, if any.
    pub fn get_accessible<'a>(&self, ctxt: &'a Context) -> Option<&'a AccessibleInfo> {
        ctxt.get_accessible(*self)
    }

    /// Removes accessibility metadata attached to this layout node, if any.
    pub fn remove_accessible(&self, ctxt: &mut Context) -> Option<AccessibleInfo> {
        ctxt.remove_accessible(*self)
    }

    /// Append a child node to the end of the parent node tree.
    pub fn append(&self, ctxt: &mut Context, child: Node) -> bool {
        ctxt.layout.append(self.0, child.0)
    }

    /// Set constraints on a node.
    pub fn set_constraints(&self, ctxt: &mut Context, mut constraints: Constraints) {
        let part = StylePart::Constraints(&mut constraints);
        ctxt.style_edits.apply(*self, &ctxt.node_sources, part);
        ctxt.layout.set_constraints(self.0, constraints);
    }

    /// Get constraints currently set on a node.
    pub fn get_constraints(&self, ctxt: &Context) -> Option<Constraints> {
        ctxt.layout.get_constraints(self.0).cloned()
    }

    /// Fetch, modify, and apply constraints in one go. Useful for making small adjustments.
    pub fn update_constraints<F>(&self, ctxt: &mut Context, update_fn: F)
    where
        F: FnOnce(&mut Constraints),
    {
        let new_constraints = match ctxt.layout.get_constraints(self.0) {
            Some(old) => {
                let mut new = old.clone();
                let part = StylePart::Constraints(&mut new);
                ctxt.style_edits.restore(*self, part);
                update_fn(&mut new);
                let part = StylePart::Constraints(&mut new);
                ctxt.style_edits.apply(*self, &ctxt.node_sources, part);
                if new == *old {
                    return;
                }
                new
            }
            None => {
                let mut new = Constraints::default();
                update_fn(&mut new);
                let part = StylePart::Constraints(&mut new);
                ctxt.style_edits.apply(*self, &ctxt.node_sources, part);
                new
            }
        };
        ctxt.layout.set_constraints(self.0, new_constraints);
    }

    /// Builder method to add constraints or overwrite the current existing constraints on a node.
    pub fn with_constraints(self, ctxt: &mut Context, constraints: Constraints) -> Self {
        self.set_constraints(ctxt, constraints);
        self
    }

    /// Set effects on a node.
    pub fn set_effects(&self, ctxt: &mut Context, mut effects: Effects) {
        let part = StylePart::Effects(&mut effects);
        ctxt.style_edits.apply(*self, &ctxt.node_sources, part);
        if ctxt
            .effects
            .get(self)
            .is_some_and(|old| old.visually_eq(&effects))
        {
            return;
        }
        let transform = effects.transform.clone();
        let ink = ink_of(&effects);
        ctxt.effects.insert(*self, effects);
        ctxt.dirty_effects.insert(*self);
        ctxt.layout.style_written(self.0);
        self.sync_transform(ctxt, &transform);
        ctxt.layout.set_ink(self.0, ink);
    }

    /// Hands a changed transform to the layout engine, which draws and picks
    /// the node (and its subtree) with it.
    fn sync_transform(&self, ctxt: &mut Context, transform: &crate::effects::Transform) {
        ctxt.layout
            .set_transform(self.0, transform.node_transform());
    }

    /// Get effects on a node.
    pub fn get_effects(&self, ctxt: &Context) -> Option<Effects> {
        ctxt.effects.get(self).cloned()
    }

    /// Fetch, modify, and apply effects in one go.
    pub fn update_effects<F>(&self, ctxt: &mut Context, update_fn: F)
    where
        F: FnOnce(&mut Effects),
    {
        let (changed, transform_changed, after_transform, ink) =
            if let Some(effects) = ctxt.effects.get_mut(self) {
                let before = effects.clone();
                ctxt.style_edits.restore(*self, StylePart::Effects(effects));
                update_fn(effects);
                let part = StylePart::Effects(effects);
                ctxt.style_edits.apply(*self, &ctxt.node_sources, part);
                if effects.visually_eq(&before) {
                    (false, false, crate::effects::Transform::IDENTITY, None)
                } else {
                    let t_changed = before.transform != effects.transform;
                    (true, t_changed, effects.transform.clone(), ink_of(effects))
                }
            } else {
                let mut effects = Effects::default();
                update_fn(&mut effects);
                let part = StylePart::Effects(&mut effects);
                ctxt.style_edits.apply(*self, &ctxt.node_sources, part);
                if effects.visually_eq(&Effects::default()) {
                    (false, false, crate::effects::Transform::IDENTITY, None)
                } else {
                    let after_t = effects.transform.clone();
                    let t_changed = after_t != crate::effects::Transform::IDENTITY;
                    let ink = ink_of(&effects);
                    ctxt.effects.insert(*self, effects);
                    (true, t_changed, after_t, ink)
                }
            };
        if changed {
            ctxt.dirty_effects.insert(*self);
            ctxt.layout.style_written(self.0);
            if transform_changed {
                self.sync_transform(ctxt, &after_transform);
            }
            ctxt.layout.set_ink(self.0, ink);
        }
    }

    /// Builder method to add effects or overwrite the current existing effects on a node.
    pub fn with_effects(self, ctxt: &mut Context, effects: Effects) -> Self {
        self.set_effects(ctxt, effects);
        self
    }

    /// Sets the scrollbar style on this node.
    pub fn set_scrollbar_style(&self, ctxt: &mut Context, style: ScrollbarStyle) {
        if ctxt.scrollbars.get(self) == Some(&style) {
            return;
        }
        ctxt.scrollbars.insert(*self, style);
        ctxt.dirty_effects.insert(*self);
        ctxt.layout.style_written(self.0);
    }

    /// Gets the scrollbar style on this node, if configured.
    pub fn get_scrollbar_style(&self, ctxt: &Context) -> Option<ScrollbarStyle> {
        ctxt.scrollbars.get(self).cloned()
    }

    /// Fetches, modifies, and applies scrollbar style on this node.
    pub fn update_scrollbar_style<F>(&self, ctxt: &mut Context, update_fn: F)
    where
        F: FnOnce(&mut ScrollbarStyle),
    {
        let changed = if let Some(sb) = ctxt.scrollbars.get_mut(self) {
            let before = sb.clone();
            update_fn(sb);
            *sb != before
        } else {
            let mut sb = ScrollbarStyle::default();
            update_fn(&mut sb);
            let changed = sb != ScrollbarStyle::default();
            ctxt.scrollbars.insert(*self, sb);
            changed
        };
        if changed {
            ctxt.dirty_effects.insert(*self);
            ctxt.layout.style_written(self.0);
        }
    }

    /// Builder method to set scrollbar style on a node.
    pub fn with_scrollbar_style(self, ctxt: &mut Context, style: ScrollbarStyle) -> Self {
        self.set_scrollbar_style(ctxt, style);
        self
    }

    /// Get the computed bounding box and offset of the node.
    pub fn get_computed(&self, ctxt: &Context) -> Option<Computed> {
        ctxt.layout.get_computed(self.0).copied()
    }

    /// Returns a vector of direct child nodes attached to this parent.
    pub fn children(&self, ctxt: &Context) -> Vec<Node> {
        ctxt.layout.children(self.0).into_iter().map(Node).collect()
    }

    /// Computes the total content height of this node.
    pub fn compute_content_height(&self, ctxt: &Context) -> f32 {
        let computed = match self.get_computed(ctxt) {
            Some(c) => c,
            None => return 0.0,
        };
        computed.content_h.max(computed.h)
    }

    /// Transform a node into a text element, making it partake in text sizing.
    pub fn set_text(&self, ctxt: &mut Context, text: &str) {
        if ctxt.layout.get_text(self.0) == Some(text) {
            return;
        }
        let existing_userdata = ctxt
            .layout
            .texts
            .get_mut(self.0)
            .and_then(|t| t.userdata.take());
        ctxt.layout
            .set_text(self.0, text.to_string(), existing_userdata);
        ctxt.dirty_text.insert(*self);
    }

    /// Set text along with arbitrary userdata.
    ///
    /// The text is copied and the page laid out at each call. For a text that is
    /// edited, see [`sync_text_info`](Self::sync_text_info).
    pub fn set_text_with_userdata<T: 'static>(&self, ctxt: &mut Context, text: &str, userdata: T) {
        ctxt.layout
            .set_text(self.0, text.to_string(), Some(Box::new(userdata)));
        ctxt.dirty_text.insert(*self);
    }

    /// Shows `text` with a caret, a selection and spans, for widgets that edit
    /// it. Call it as often as you like: it only does what the changes call for.
    ///
    /// - Nothing changed: nothing is done.
    /// - The caret, the selection or a colour of `info.style` changed: the text
    ///   is drawn again, without a layout of the page.
    /// - The text, its spans or its size changed: the page is laid out again.
    ///
    /// The text is shared, not copied, and the one already shown is known at
    /// once. Keep the same `Arc` while the text does not change, as
    /// [`Editor::display_text`](crate::ui::widgets::Editor::display_text) does.
    /// Keep the same [`Spans`](crate::text::Spans) too: a list made again has to
    /// be compared.
    ///
    /// It locks the [text context](Context::text_context): do not hold it.
    ///
    /// ```
    /// use mtk::text::{TextRenderInfo, TextSpan};
    /// use mtk::ui::widgets::Editor;
    /// use mtk::{Color, Context, TextStyle};
    ///
    /// let mut ctx = Context::new();
    /// let node = ctx.create_node();
    /// let mut editor = Editor::new();
    /// editor.insert("let x = 1;");
    ///
    /// let mut info = TextRenderInfo::new(TextStyle::new());
    /// info.cursor = Some(editor.display_cursor());
    /// info.selection = editor.selection();
    /// info.preedit_range = editor.preedit_range();
    /// info.spans = vec![TextSpan::new(0..3).color(Color::red)].into();
    /// node.sync_text_info(&mut ctx, &editor.display_text(), info);
    /// assert_eq!(node.get_text(&ctx), Some("let x = 1;"));
    /// ```
    pub fn sync_text_info(
        &self,
        ctxt: &mut Context,
        text: &Arc<String>,
        info: crate::TextRenderInfo,
    ) {
        let shown = ctxt.layout.get_text(self.0);
        if !shown.is_some_and(|shown| crate::text::same(shown, text)) {
            let mut text_context = ctxt.text_context.lock().unwrap();
            text_context.offer(*self, text);
            drop(text_context);
            ctxt.layout
                .set_shared_text(self.0, text.clone(), Some(Box::new(info)));
            ctxt.dirty_text.insert(*self);
            return;
        }
        let old = self.get_text_userdata::<crate::TextRenderInfo>(ctxt);
        if old == Some(&info) {
            return;
        }
        let relayout =
            old.is_none_or(|old| old.style.layout_differs(&info.style) || old.spans != info.spans);
        ctxt.layout.set_text_userdata_only(self.0, info, relayout);
        ctxt.dirty_text.insert(*self);
    }

    /// Synchronizes `target` onto a plain text node (one without [`crate::TextRenderInfo`])
    /// without reallocating its text string, marking layout dirty only when
    /// geometry-affecting fields actually changed.
    pub(crate) fn sync_text_style(&self, ctxt: &mut Context, target: &crate::style::TextStyle) {
        if !ctxt.layout.texts.has(self.0)
            || self
                .get_text_userdata::<crate::TextRenderInfo>(ctxt)
                .is_some()
        {
            return;
        }
        if let Some(existing) = self.get_text_userdata_mut::<crate::style::TextStyle>(ctxt) {
            if existing == target {
                return;
            }
            let relayout = existing.layout_differs(target);
            *existing = target.clone();
            if relayout {
                ctxt.layout.invalidate_text_measurement(self.0);
            }
            ctxt.dirty_text.insert(*self);
        } else {
            let default_ts = crate::style::TextStyle::default();
            if *target == default_ts {
                return;
            }
            let relayout = target.layout_differs(&default_ts);
            ctxt.layout
                .set_text_userdata_only(self.0, target.clone(), relayout);
            ctxt.dirty_text.insert(*self);
        }
    }

    /// Remove text from a node.
    pub fn unset_text(&self, ctxt: &mut Context) {
        ctxt.layout.unset_text(self.0);
        ctxt.dirty_text.insert(*self);
    }

    /// Get the text associated with this node, if any.
    pub fn get_text<'a>(&self, ctxt: &'a Context) -> Option<&'a str> {
        ctxt.layout.get_text(self.0)
    }

    /// Get the userdata associated with this node, if any.
    pub fn get_text_userdata<'a, T: 'static>(&self, ctxt: &'a Context) -> Option<&'a T> {
        ctxt.layout.get_text_userdata::<T>(self.0)
    }

    /// Get a mutable reference to the userdata associated with this node, if any.
    pub fn get_text_userdata_mut<'a, T: 'static>(
        &self,
        ctxt: &'a mut Context,
    ) -> Option<&'a mut T> {
        ctxt.layout.get_text_userdata_mut::<T>(self.0)
    }

    /// Returns the bounding rectangles (in local coordinates `[x, y, w, h]`) of a byte range in the node's text.
    pub fn get_text_range_geometry(
        &self,
        ctx: &Context,
        range: std::ops::Range<usize>,
    ) -> Vec<[f32; 4]> {
        let Some(text) = self.get_text(ctx) else {
            return Vec::new();
        };

        let default_style = crate::TextStyle::default();
        let (style, spans): (_, crate::text::SpansRef) =
            if let Some(info) = self.get_text_userdata::<crate::TextRenderInfo>(ctx) {
                (&info.style, (&info.spans).into())
            } else if let Some(style) = self.get_text_userdata::<crate::TextStyle>(ctx) {
                (style, (&[]).into())
            } else {
                (&default_style, (&[]).into())
            };

        let computed = self.get_computed(ctx).unwrap_or_default();
        let inner_w = (computed.w - computed.padding.left - computed.padding.right).max(0.0);
        let inner_h = (computed.h - computed.padding.top - computed.padding.bottom).max(0.0);

        crate::text::get_range_geometry(
            Some(*self),
            text,
            style,
            inner_w,
            inner_h,
            range,
            &ctx.text_context,
            spans,
        )
    }
}

/// What `effects` paint outside the box, for culling: the outer shadows
/// that show (a transparent or inset one adds nothing).
fn ink_of(effects: &Effects) -> Option<crate::layout::InkOverflow> {
    let casts = |s: &&crate::effects::BoxShadow| !s.inset && s.color.a > 0.0;
    let all = || std::iter::once(&effects.box_shadow).chain(&effects.additional_shadows);
    if !all().any(|s| casts(&s)) && effects.blur <= 0.0 {
        return None;
    }
    let shadows = all()
        .filter(casts)
        .map(|s| crate::layout::InkShadow {
            offset: s.offset.clone(),
            blur_radius: s.blur_radius.clone(),
            spread_radius: s.spread_radius.clone(),
        })
        .collect();
    // Past 3 sigma a Gaussian is invisible.
    let spread = if effects.blur > 0.0 {
        3.0 * effects.blur + 1.0
    } else {
        0.0
    };
    Some(crate::layout::InkOverflow { shadows, spread })
}

#[cfg(test)]
mod tests {
    use crate::{BoxShadow, Context, Style};

    /// A style's outer shadow reaches the layout engine as ink, for culling;
    /// an inset one, or none, leaves no ink.
    #[test]
    fn test_shadow_syncs_ink_to_layout() {
        let mut ctx = Context::new();
        let node = ctx.create_node();
        let ink = |ctx: &Context| ctx.layout.ink.get(node.0).cloned();

        Style::new()
            .box_shadow(BoxShadow::drop(crate::rgba!(0, 0, 0, 90)).blur(20.0))
            .apply_to_node(&mut ctx, node);
        assert_eq!(ink(&ctx).map(|i| i.shadows.len()), Some(1));

        node.update_effects(&mut ctx, |e| e.box_shadow.inset = true);
        assert_eq!(ink(&ctx), None);

        Style::new().apply_to_node(&mut ctx, node);
        assert_eq!(ink(&ctx), None);
    }

    #[test]
    fn test_scrollbar_style_noop_does_not_mark_dirty() {
        let mut ctx = Context::new();
        let node = ctx.create_node();
        let style = crate::ScrollbarStyle::default();

        node.set_scrollbar_style(&mut ctx, style.clone());
        assert!(ctx.dirty_effects.contains(&node));
        ctx.dirty_effects.clear();

        node.set_scrollbar_style(&mut ctx, style);
        assert!(ctx.dirty_effects.is_empty());

        node.update_scrollbar_style(&mut ctx, |_| {});
        assert!(ctx.dirty_effects.is_empty());

        node.update_scrollbar_style(&mut ctx, |sb| sb.width = 12.0);
        assert!(ctx.dirty_effects.contains(&node));
    }

    #[test]
    fn test_set_effects_metadata_only_change_does_not_mark_dirty() {
        let mut ctx = Context::new();
        let node = ctx.create_node();

        let base = crate::Effects::default();
        node.set_effects(&mut ctx, base);
        assert!(ctx.dirty_effects.contains(&node));
        ctx.dirty_effects.clear();

        let with_meta = crate::Effects::default().opacity(1.0).scale(1.0);
        node.set_effects(&mut ctx, with_meta);
        assert!(ctx.dirty_effects.is_empty());

        node.update_effects(&mut ctx, |e| {
            e.explicit_opacity = false;
            e.transform_parts = crate::effects::TransformParts::NONE;
        });
        assert!(ctx.dirty_effects.is_empty());
    }

    #[test]
    fn test_set_text_noop_does_not_mark_dirty() {
        let mut ctx = Context::new();
        let node = ctx.create_node();

        node.set_text(&mut ctx, "hello");
        assert!(ctx.dirty_text.contains(&node));
        ctx.dirty_text.clear();

        node.set_text(&mut ctx, "hello");
        assert!(ctx.dirty_text.is_empty());

        node.set_text(&mut ctx, "world");
        assert!(ctx.dirty_text.contains(&node));
    }
}
