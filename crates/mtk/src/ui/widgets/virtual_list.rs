use super::scroll_view::ScrollOffset;
use crate::debugger::SourceLocation;
use crate::{
    Context, Node,
    style::{FlexDirection, Overflow, ScrollbarStyle, ScrollbarVisibility, Size, Style},
    ui::{Event, View, event::EventResult},
};

/// A virtualized list widget that renders only visible items within the viewport.
pub struct VirtualList<T, F, V> {
    pub(crate) count: usize,
    pub(crate) items: Option<Vec<T>>,
    pub(crate) item_height: f32,
    pub(crate) render_fn: F,
    pub(crate) buffer: usize,
    pub(crate) custom_style: Option<Style>,
    pub(crate) source_loc: Option<SourceLocation>,
    pub(crate) scrollbar_style: Option<ScrollbarStyle>,
    pub(crate) scrollbar_visible: bool,
    pub(crate) offset: Option<ScrollOffset>,
    pub(crate) _marker: std::marker::PhantomData<V>,
}

/// Creates a new `VirtualList` widget from a vector of items with a fixed item height.
#[track_caller]
pub fn virtual_list<T, F, V>(items: Vec<T>, item_height: f32, render_fn: F) -> VirtualList<T, F, V>
where
    F: Fn(usize, &T) -> V,
{
    let count = items.len();
    VirtualList {
        count,
        items: Some(items),
        item_height: item_height.max(1.0),
        render_fn,
        buffer: 4,
        custom_style: None,
        source_loc: Some(SourceLocation::here("VirtualList")),
        scrollbar_style: None,
        scrollbar_visible: true,
        offset: None,
        _marker: std::marker::PhantomData,
    }
}

/// Creates a new `VirtualList` widget from a total item count and an index-based render closure.
#[track_caller]
pub fn virtual_list_count<F, V>(
    count: usize,
    item_height: f32,
    render_fn: F,
) -> VirtualList<(), CountRenderFn<F>, V>
where
    F: Fn(usize) -> V,
{
    VirtualList {
        count,
        items: None,
        item_height: item_height.max(1.0),
        render_fn: CountRenderFn(render_fn),
        buffer: 4,
        custom_style: None,
        source_loc: Some(SourceLocation::here("VirtualList")),
        scrollbar_style: None,
        scrollbar_visible: true,
        offset: None,
        _marker: std::marker::PhantomData,
    }
}

impl<T, F, V> VirtualList<T, F, V> {
    /// Sets the number of overscan buffer items instantiated above and below the visible viewport.
    pub fn buffer(mut self, buffer: usize) -> Self {
        self.buffer = buffer;
        self
    }

    /// Sets custom layout and visual styling on the outer scroll container.
    pub fn style(mut self, style: Style) -> Self {
        self.custom_style = Some(style);
        self
    }

    pub fn scrollbar(mut self, scrollbar: ScrollbarStyle) -> Self {
        self.scrollbar_visible = scrollbar.visibility != ScrollbarVisibility::Never;
        self.scrollbar_style = Some(scrollbar);
        self
    }

    pub fn no_scrollbar(mut self) -> Self {
        self.scrollbar_visible = false;
        if let Some(sb) = &mut self.scrollbar_style {
            sb.visibility = ScrollbarVisibility::Never;
        }
        self
    }

    /// Sets the vertical scroll offset
    pub fn scroll_offset(mut self, offset: ScrollOffset) -> Self {
        self.offset = Some(offset);
        self
    }

    /// Sets the initial or programmatic scroll offset to a specific item index.
    pub fn start_offset_index(self, index: usize) -> Self {
        let px = index as f32 * self.item_height;
        self.scroll_offset(ScrollOffset::Pixel(px))
    }

    /// Sets the scroll offset to a specific item index (alias for [`start_offset_index`](Self::start_offset_index)).
    pub fn scroll_to_index(self, index: usize) -> Self {
        self.start_offset_index(index)
    }
}

pub struct VirtualListElement<V, E> {
    container_node: Node,
    content_node: Node,
    top_spacer: Node,
    bottom_spacer: Node,
    visible_elements: Vec<(usize, V, E)>,
    rendered_range: (usize, usize),
}

/// Makes `c` the list's scroll container.
///
/// A growing list starts from a zero flex basis rather than from its content:
/// the content is the full virtual height (36,000,000 px for a million 36 px
/// rows), and shrinking from there to the space available loses whole pixels
/// to `f32` rounding.
fn scroll_container(c: &mut crate::style::Constraints, scrollbar_visible: bool) {
    c.overflow = Overflow::Scroll;
    c.scrollbar_visible = scrollbar_visible;
    if c.flex_grow > 0.0 && c.flex_basis == Size::Fit {
        c.flex_basis = Size::px(0.0);
    }
}

impl<T, F, V, State, Msg: 'static> View<State> for VirtualList<T, F, V>
where
    F: VirtualListRenderHelper<T, V, State, Msg>,
    V: View<State, Message = Msg>,
    T: 'static,
{
    type Element = VirtualListElement<V, V::Element>;
    type Message = Msg;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let container_node = ctx.create_node();
        if let Some(loc) = self.source_loc {
            ctx.set_node_source(container_node, loc);
        }
        container_node.update_constraints(ctx, |c| {
            c.width = Size::percent(1.0);
            c.height = Size::percent(1.0);
            c.overflow = Overflow::Scroll;
            c.scrollbar_visible = self.scrollbar_visible;
        });

        if let Some(style) = &self.custom_style {
            style.apply_to_node(ctx, container_node);
        }

        container_node.update_constraints(ctx, |c| scroll_container(c, self.scrollbar_visible));
        if let Some(sb) = &self.scrollbar_style {
            container_node.set_scrollbar_style(ctx, sb.clone());
        }

        match self.offset {
            Some(ScrollOffset::Pixel(py)) => {
                container_node.update_constraints(ctx, |c| c.scroll.y = py);
            }
            Some(ScrollOffset::Percent(pct)) => {
                container_node.update_constraints(ctx, |c| c.scroll.y = -pct.abs() - 0.0001);
            }
            None => {}
        }

        let total_h = (self.count as f32 * self.item_height).round() as u32;
        let content_node = ctx.create_node();
        content_node.update_constraints(ctx, |c| {
            c.width = Size::percent(1.0);
            c.height = Size::px(total_h as f32);
            c.min_height = (total_h as f32).into();
            c.max_height = (total_h as f32).into();
            c.flex_shrink = 0.0;
            c.flex_grow = 0.0;
            c.flex_direction = FlexDirection::Column;
        });
        container_node.append(ctx, content_node);

        let top_spacer = ctx.create_node();
        top_spacer.update_constraints(ctx, |c| {
            c.width = Size::percent(1.0);
            c.height = Size::px(0.0);
            c.min_height = 0.0.into();
            c.max_height = 0.0.into();
            c.flex_shrink = 0.0;
            c.flex_grow = 0.0;
        });
        content_node.append(ctx, top_spacer);

        let bottom_spacer = ctx.create_node();
        bottom_spacer.update_constraints(ctx, |c| {
            c.width = Size::percent(1.0);
            c.height = Size::px(total_h as f32);
            c.min_height = (total_h as f32).into();
            c.max_height = (total_h as f32).into();
            c.flex_shrink = 0.0;
            c.flex_grow = 0.0;
        });
        content_node.append(ctx, bottom_spacer);

        let mut element = VirtualListElement {
            container_node,
            content_node,
            top_spacer,
            bottom_spacer,
            visible_elements: Vec::new(),
            rendered_range: (0, 0),
        };

        self.sync_visible_range(ctx, &mut element, true);
        element
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        if let Some(style) = &self.custom_style {
            style.apply_to_node(ctx, element.container_node);
        }
        element
            .container_node
            .update_constraints(ctx, |c| scroll_container(c, self.scrollbar_visible));
        if let Some(sb) = &self.scrollbar_style {
            element.container_node.set_scrollbar_style(ctx, sb.clone());
        }

        if self.offset != prev.offset {
            let total_h = (self.count as f32 * self.item_height).round();
            let viewport_h = element
                .container_node
                .get_computed(ctx)
                .map(|c| c.h)
                .unwrap_or(0.0);
            let max_scroll_y = (total_h - viewport_h).max(0.0);

            let is_already_at_offset = match self.offset {
                Some(ScrollOffset::Pixel(py)) => {
                    let cur_y = element
                        .container_node
                        .get_constraints(ctx)
                        .map(|c| c.resolved_scroll_y(max_scroll_y))
                        .unwrap_or(0.0);
                    (cur_y - py).abs() <= 1.0
                }
                Some(ScrollOffset::Percent(pct)) => {
                    if max_scroll_y > 0.0 {
                        let cur_y = element
                            .container_node
                            .get_constraints(ctx)
                            .map(|c| c.resolved_scroll_y(max_scroll_y))
                            .unwrap_or(0.0);
                        let target_y = pct.clamp(0.0, 1.0) * max_scroll_y;
                        (cur_y - target_y).abs() <= 1.0
                    } else {
                        false
                    }
                }
                None => true,
            };

            if !is_already_at_offset {
                match self.offset {
                    Some(ScrollOffset::Pixel(py)) => {
                        element
                            .container_node
                            .update_constraints(ctx, |c| c.scroll.y = py);
                    }
                    Some(ScrollOffset::Percent(pct)) => {
                        element
                            .container_node
                            .update_constraints(ctx, |c| c.scroll.y = -pct.abs() - 0.0001);
                    }
                    None => {}
                }
            }
        }

        let total_h = (self.count as f32 * self.item_height).round() as u32;
        element.content_node.update_constraints(ctx, |c| {
            c.height = Size::px(total_h as f32);
            c.min_height = (total_h as f32).into();
            c.max_height = (total_h as f32).into();
            c.flex_shrink = 0.0;
            c.flex_grow = 0.0;
        });

        self.sync_visible_range(ctx, element, true);
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        for (_idx, view, mut elem) in element.visible_elements.drain(..) {
            view.teardown(ctx, &mut elem);
        }
        element.top_spacer.remove(ctx);
        ctx.destroy_node(element.top_spacer);
        element.bottom_spacer.remove(ctx);
        ctx.destroy_node(element.bottom_spacer);
        element.content_node.remove(ctx);
        ctx.destroy_node(element.content_node);
        element.container_node.remove(ctx);
        ctx.destroy_node(element.container_node);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        element.container_node
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        let mut handled = EventResult::Ignored;
        let mut emitted_msg = None;

        for (_idx, view, elem) in element.visible_elements.iter_mut() {
            let extra_start = ctx.extra_messages_len();
            let (res, msg) = view.handle_event(elem, state, event.clone(), ctx);
            if res == EventResult::Handled {
                handled = EventResult::Handled;
            }
            crate::ui::append_child_message(&mut emitted_msg, msg, extra_start, ctx);
        }

        if matches!(
            event,
            Event::MouseWheel { .. }
                | Event::Tick { .. }
                | Event::ThumbScroll { .. }
                | Event::Scroll { .. }
                | Event::CursorMoved { .. }
                | Event::WindowResized(..)
        ) {
            self.sync_visible_range(ctx, element, false);
        }

        (handled, emitted_msg)
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        _computed: crate::layout::Computed,
        ctx: &mut Context,
    ) where
        F: VirtualListRenderHelper<T, V, State, Self::Message>,
        T: 'static,
    {
        self.sync_visible_range(ctx, element, false);
        for (_idx, view, elem) in element.visible_elements.iter_mut() {
            let comp = view.get_node(elem).get_computed(ctx).unwrap_or_default();
            view.on_layout(elem, comp, ctx);
        }
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        _parent: Option<Node>,
        _next_sibling: Option<Node>,
    ) {
        let mut next_sibling = element.bottom_spacer;
        for (_idx, view, elem) in element.visible_elements.iter_mut().rev() {
            view.recompose(elem, ctx, Some(element.content_node), Some(next_sibling));
            let node = view.get_node(elem);
            if node.is_valid() {
                next_sibling = node;
            }
        }
    }
}

impl<T, F, V> VirtualList<T, F, V> {
    fn sync_visible_range<State, Msg>(
        &self,
        ctx: &mut Context,
        element: &mut VirtualListElement<V, V::Element>,
        force_rebuild: bool,
    ) where
        F: VirtualListRenderHelper<T, V, State, Msg>,
        V: View<State, Message = Msg>,
        T: 'static,
    {
        let raw_scroll_y = element
            .container_node
            .get_constraints(ctx)
            .map(|c| c.scroll.y)
            .unwrap_or(0.0);

        let viewport_h = element
            .container_node
            .get_computed(ctx)
            .map(|c| c.h)
            .unwrap_or(800.0)
            .max(50.0);

        let item_h = self.item_height.max(1.0);
        let total_h = self.count as f32 * item_h;

        let scroll_y = if raw_scroll_y < 0.0 {
            let pct = (-raw_scroll_y - 0.0001).clamp(0.0, 1.0);
            let max_scroll = (total_h - viewport_h).max(0.0);
            pct * max_scroll
        } else {
            raw_scroll_y
        };

        let start_idx = ((scroll_y / item_h).floor() as usize)
            .saturating_sub(self.buffer)
            .min(self.count);
        let visible_count = ((viewport_h / item_h).ceil() as usize) + (self.buffer * 2);
        let end_idx = (start_idx + visible_count).min(self.count);

        let new_range = (start_idx, end_idx);

        if !force_rebuild
            && new_range == element.rendered_range
            && !element.visible_elements.is_empty()
        {
            return;
        }

        let (old_start, old_end) = element.rendered_range;
        let can_incremental =
            !element.visible_elements.is_empty() && start_idx < old_end && end_idx > old_start;

        if can_incremental {
            let keep_start = start_idx.max(old_start);
            let keep_end = end_idx.min(old_end);
            let mut survivors = Vec::with_capacity(keep_end - keep_start);
            let mut old_elements = std::mem::take(&mut element.visible_elements);
            // Backwards, so that each row knows the first node after it.
            let mut next_sibling = element.bottom_spacer;
            for (idx, prev_view, mut elem) in old_elements.drain(..).rev() {
                if idx < start_idx || idx >= end_idx {
                    prev_view.get_node(&elem).remove(ctx);
                    prev_view.teardown(ctx, &mut elem);
                } else if force_rebuild {
                    let new_view = self.render_fn.call(idx, self.items.as_ref());
                    new_view.rebuild_with_parent(
                        &prev_view,
                        ctx,
                        &mut elem,
                        element.content_node,
                        Some(next_sibling),
                    );
                    let node = new_view.get_node(&elem);
                    if node.is_valid() {
                        next_sibling = node;
                    }
                    survivors.push((idx, new_view, elem));
                } else {
                    survivors.push((idx, prev_view, elem));
                }
            }
            survivors.reverse();

            let mut anchor = element.top_spacer;
            for idx in start_idx..keep_start {
                let new_view = self.render_fn.call(idx, self.items.as_ref());
                let elem = new_view.build(ctx);
                let node = new_view.get_node(&elem);
                if node.is_valid() {
                    node.put_after(ctx, anchor);
                    anchor = node;
                }
                element.visible_elements.push((idx, new_view, elem));
            }
            element.visible_elements.extend(survivors);
            for idx in keep_end..end_idx {
                let new_view = self.render_fn.call(idx, self.items.as_ref());
                let elem = new_view.build(ctx);
                let node = new_view.get_node(&elem);
                node.put_before(ctx, element.bottom_spacer);
                element.visible_elements.push((idx, new_view, elem));
            }
        } else {
            // 1. Separate preserved elements from those outside the range
            let mut old_elements = std::mem::take(&mut element.visible_elements);
            let mut preserved = std::collections::HashMap::new();

            for (idx, prev_view, mut elem) in old_elements.drain(..) {
                if idx >= start_idx && idx < end_idx {
                    let node = prev_view.get_node(&elem);
                    node.remove(ctx);
                    preserved.insert(idx, (prev_view, elem));
                } else {
                    let node = prev_view.get_node(&elem);
                    node.remove(ctx);
                    prev_view.teardown(ctx, &mut elem);
                }
            }

            // 2. Detach spacers before appending children in strict sequential order
            element.top_spacer.remove(ctx);
            element.bottom_spacer.remove(ctx);

            // 3. Append in exact sequential order: top_spacer -> child[start..end] -> bottom_spacer
            element.content_node.append(ctx, element.top_spacer);

            for idx in start_idx..end_idx {
                if let Some((prev_view, mut elem)) = preserved.remove(&idx) {
                    let new_view = self.render_fn.call(idx, self.items.as_ref());
                    new_view.rebuild_with_parent(
                        &prev_view,
                        ctx,
                        &mut elem,
                        element.content_node,
                        None,
                    );
                    let node = new_view.get_node(&elem);
                    element.content_node.append(ctx, node);
                    element.visible_elements.push((idx, new_view, elem));
                } else {
                    let new_view = self.render_fn.call(idx, self.items.as_ref());
                    let elem = new_view.build(ctx);
                    let node = new_view.get_node(&elem);
                    element.content_node.append(ctx, node);
                    element.visible_elements.push((idx, new_view, elem));
                }
            }

            element.content_node.append(ctx, element.bottom_spacer);
        }

        // 4. Update spacer constraints
        let top_spacer_h = (start_idx as f32 * item_h).round() as u32;
        let bottom_spacer_h = ((self.count.saturating_sub(end_idx)) as f32 * item_h).round() as u32;

        element.top_spacer.update_constraints(ctx, |c| {
            c.width = Size::percent(1.0);
            c.height = Size::px(top_spacer_h as f32);
            c.min_height = (top_spacer_h as f32).into();
            c.max_height = (top_spacer_h as f32).into();
            c.flex_shrink = 0.0;
            c.flex_grow = 0.0;
        });

        element.bottom_spacer.update_constraints(ctx, |c| {
            c.width = Size::percent(1.0);
            c.height = Size::px(bottom_spacer_h as f32);
            c.min_height = (bottom_spacer_h as f32).into();
            c.max_height = (bottom_spacer_h as f32).into();
            c.flex_shrink = 0.0;
            c.flex_grow = 0.0;
        });

        let total_h = (self.count as f32 * item_h).round() as u32;
        element.content_node.update_constraints(ctx, |c| {
            c.width = Size::percent(1.0);
            c.height = Size::px(total_h as f32);
            c.min_height = (total_h as f32).into();
            c.max_height = (total_h as f32).into();
            c.flex_shrink = 0.0;
            c.flex_grow = 0.0;
            c.flex_direction = FlexDirection::Column;
        });

        let range_changed = new_range != element.rendered_range;
        element.rendered_range = new_range;
        if range_changed || !can_incremental {
            element.content_node.set_dirty(ctx);
            element.container_node.set_dirty(ctx);
        }
    }
}

pub trait VirtualListRenderHelper<T, V, State, Msg> {
    fn call(&self, index: usize, items: Option<&Vec<T>>) -> V;
}

impl<T, F, V, State, Msg> VirtualListRenderHelper<T, V, State, Msg> for F
where
    F: Fn(usize, &T) -> V,
    V: View<State, Message = Msg>,
{
    fn call(&self, index: usize, items: Option<&Vec<T>>) -> V {
        if let Some(items) = items
            && let Some(item) = items.get(index)
        {
            return (self)(index, item);
        }
        panic!("VirtualList: index out of bounds: {index}");
    }
}

pub struct CountRenderFn<F>(pub F);

impl<F, V, State, Msg> VirtualListRenderHelper<(), V, State, Msg> for CountRenderFn<F>
where
    F: Fn(usize) -> V,
    V: View<State, Message = Msg>,
{
    fn call(&self, index: usize, _items: Option<&Vec<()>>) -> V {
        (self.0)(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::style::ViewStyleExt;
    use crate::ui::widgets::text;

    #[test]
    fn test_virtual_list_lifecycle_and_virtualization() {
        let mut ctx = Context::new();
        let items: Vec<String> = (0..10_000).map(|i| format!("Row {i}")).collect();

        let widget = virtual_list(items, 30.0, |_idx, item| {
            text::<_, ()>(item.clone()).style(Style::new().height(Size::px(30.0)))
        });

        let mut element = View::<()>::build(&widget, &mut ctx);

        assert!(element.visible_elements.len() < 50);
        assert!(!element.visible_elements.is_empty());

        // Simulate scrolling down by 3,000 pixels (to item #100)
        element.container_node.update_constraints(&mut ctx, |c| {
            c.scroll.y = 3000.0;
        });

        View::<()>::rebuild(&widget, &widget, &mut ctx, &mut element);

        let (start, end) = element.rendered_range;
        assert!((90..=100).contains(&start));
        assert!(end > start && end <= 140);
        assert!(element.visible_elements.len() < 50);

        // Verify sequential scrolling and reverse scrolling
        for scroll in [500.0, 12000.0, 200.0, 8000.0, 0.0, 50000.0] {
            element.container_node.update_constraints(&mut ctx, |c| {
                c.scroll.y = scroll;
            });
            View::<()>::rebuild(&widget, &widget, &mut ctx, &mut element);
        }

        View::<()>::teardown(&widget, &mut ctx, &mut element);
    }

    #[test]
    fn test_virtual_list_1m_layout_and_render_list() {
        let mut ctx = Context::new();
        let header = crate::ui::widgets::text::<&str, ()>("Header")
            .style(Style::new().height(Size::px(50.0)));
        let vlist = virtual_list_count(1_000_000, 36.0, |idx| {
            crate::ui::widgets::text::<String, ()>(format!("Row {idx}"))
                .style(Style::new().height(Size::px(36.0)))
        })
        .style(
            Style::new()
                .width(Size::percent(1.0))
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_height(0.0),
        );

        let root_view = crate::ui::widgets::column((header, vlist)).style(
            Style::new()
                .width(Size::percent(1.0))
                .height(Size::percent(1.0)),
        );

        let mut element = View::<()>::build(&root_view, &mut ctx);
        let root_node = View::<()>::get_node(&root_view, &element);
        ctx.root_attach(root_node);

        let t0 = std::time::Instant::now();
        ctx.compute_layout(800.0, 600.0);
        println!("compute_layout took: {:?}", t0.elapsed());

        let t1 = std::time::Instant::now();
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        });
        println!("build_render_list took: {:?}", t1.elapsed());

        // Check computed dimensions
        let comp = root_node.get_computed(&ctx).unwrap();
        assert_eq!(comp.w, 800.0);
        assert_eq!(comp.h, 600.0);

        let container_comp = element.0.1.1.container_node.get_computed(&ctx).unwrap();
        assert_eq!(container_comp.h, 550.0);
        assert_eq!(container_comp.content_h, 36_000_000.0);

        for _ in 0..5 {
            root_view.handle_event(&mut element, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        }

        let (start, end) = element.0.1.1.rendered_range;
        assert_eq!(start, 0);
        assert!(end <= 30);
        assert!(element.0.1.1.visible_elements.len() <= 30);

        View::<()>::teardown(&root_view, &mut ctx, &mut element);
    }

    #[test]
    fn test_virtual_list_start_offset_pixel_and_index() {
        let mut ctx = Context::new();
        let items: Vec<String> = (0..1000).map(|i| format!("Row {i}")).collect();

        // 1. start_offset_index(50) with item_height = 30.0 -> pixel offset 1500.0
        let widget = virtual_list(items.clone(), 30.0, |_idx, item| {
            text::<_, ()>(item.clone()).style(Style::new().height(Size::px(30.0)))
        })
        .start_offset_index(50);

        let mut element = View::<()>::build(&widget, &mut ctx);

        let constraints = element.container_node.get_constraints(&ctx).unwrap();
        assert_eq!(constraints.scroll.y, 1500.0);

        let (start, end) = element.rendered_range;
        assert!((46..=50).contains(&start));
        assert!(end > 50);

        View::<()>::teardown(&widget, &mut ctx, &mut element);
    }

    #[test]
    fn test_virtual_list_start_offset_percent() {
        let mut ctx = Context::new();
        let items: Vec<String> = (0..1000).map(|i| format!("Row {i}")).collect();

        // 50% scroll offset on 1000 items (total height 30,000px)
        let widget = virtual_list(items, 30.0, |_idx, item| {
            text::<_, ()>(item.clone()).style(Style::new().height(Size::px(30.0)))
        })
        .scroll_offset(ScrollOffset::percent(0.5));

        let mut element = View::<()>::build(&widget, &mut ctx);

        // Pre-layout sync encodes negative percentage offset and translates to around 50%
        let (start, end) = element.rendered_range;
        assert!((450..=500).contains(&start), "start={start}");
        assert!(end > start);

        View::<()>::teardown(&widget, &mut ctx, &mut element);
    }

    #[test]
    fn test_virtual_list_rebuild_offset_change() {
        let mut ctx = Context::new();
        fn render_row(idx: usize) -> crate::ui::widgets::Text<()> {
            text::<String, ()>(format!("Row {idx}"))
        }

        let widget_v1 = virtual_list_count(1000, 30.0, render_row).scroll_to_index(10);

        let mut element = View::<()>::build(&widget_v1, &mut ctx);
        let (start1, _) = element.rendered_range;
        assert!(start1 <= 10);

        // Simulate manual user scrolling to item 30
        element.container_node.update_constraints(&mut ctx, |c| {
            c.scroll.y = 900.0;
        });

        // Rebuilding with SAME offset preserves user's manual scroll
        let widget_v1_same = virtual_list_count(1000, 30.0, render_row).scroll_to_index(10);

        View::<()>::rebuild(&widget_v1_same, &widget_v1, &mut ctx, &mut element);
        let cons = element.container_node.get_constraints(&ctx).unwrap();
        assert_eq!(cons.scroll.y, 900.0);

        // Rebuilding with DIFFERENT offset triggers programmatic jump
        let widget_v2 = virtual_list_count(1000, 30.0, render_row).scroll_to_index(100);

        View::<()>::rebuild(&widget_v2, &widget_v1_same, &mut ctx, &mut element);
        let cons2 = element.container_node.get_constraints(&ctx).unwrap();
        assert_eq!(cons2.scroll.y, 3000.0);

        let (start2, end2) = element.rendered_range;
        assert!((96..=100).contains(&start2));
        assert!(end2 > 100);

        View::<()>::teardown(&widget_v2, &mut ctx, &mut element);
    }

    #[test]
    fn test_virtual_list_percent_offset_resolved_scroll() {
        let mut ctx = Context::new();
        fn render_row(idx: usize) -> crate::ui::widgets::Text<()> {
            text::<String, ()>(format!("Row {idx}"))
        }

        let widget =
            virtual_list_count(1000, 30.0, render_row).scroll_offset(ScrollOffset::Percent(0.35));
        let mut element = View::<()>::build(&widget, &mut ctx);

        let constraints = element.container_node.get_constraints(&ctx).unwrap();
        assert!(constraints.scroll.y < 0.0);

        let total_h = 1000.0 * 30.0;
        let viewport_h = 600.0;
        let max_scroll_y = total_h - viewport_h;

        let resolved = constraints.resolved_scroll_y(max_scroll_y);
        assert!((resolved - 0.35 * max_scroll_y).abs() < 1.0);

        ctx.root_attach(element.container_node);
        ctx.compute_layout(800.0, 600.0);

        let scroll_ctx = crate::ScrollContext::from_node(
            element.container_node,
            &ctx,
            0.0,
            0.0,
            crate::ui::event::ScrollSource::Touchpad,
        )
        .unwrap();
        assert!((scroll_ctx.scroll_pct_y - 0.35).abs() < 0.01);
        assert!((scroll_ctx.scroll_y - 0.35 * scroll_ctx.max_scroll_y).abs() < 1.0);

        let widget_same =
            virtual_list_count(1000, 30.0, render_row).scroll_offset(ScrollOffset::Percent(0.35));
        View::<()>::rebuild(&widget_same, &widget, &mut ctx, &mut element);

        let cons_after = element.container_node.get_constraints(&ctx).unwrap();
        let resolved_after = cons_after.resolved_scroll_y(max_scroll_y);
        assert!((resolved_after - resolved).abs() < 1.0);

        View::<()>::teardown(&widget, &mut ctx, &mut element);
    }

    #[test]
    fn test_virtual_list_scroll_preserves_surviving_rows_without_rebuild() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let mut ctx = Context::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cb = Arc::clone(&calls);

        let widget = virtual_list_count(100, 40.0, move |idx| {
            calls_cb.fetch_add(1, Ordering::Relaxed);
            text::<String, ()>(format!("Row {idx}"))
        })
        .buffer(1);
        let mut element = View::<()>::build(&widget, &mut ctx);
        ctx.root_attach(element.container_node);
        ctx.compute_layout(400.0, 200.0);
        widget.sync_visible_range::<(), ()>(&mut ctx, &mut element, false);

        let (start0, end0) = element.rendered_range;
        let first_surviving_node = element
            .visible_elements
            .iter()
            .find(|(idx, _, _)| *idx == start0 + 1)
            .map(|(_, v, e)| View::<()>::get_node(v, e))
            .unwrap();
        let calls_before = calls.load(Ordering::Relaxed);

        // Scroll down past the 1-row buffer (2 rows = 80px) so start_idx advances by 1
        element
            .container_node
            .update_constraints(&mut ctx, |c| c.scroll.y = 80.0);
        widget.sync_visible_range::<(), ()>(&mut ctx, &mut element, false);

        let (start1, end1) = element.rendered_range;
        assert_eq!(start1, start0 + 1);
        assert!(end1 >= end0);

        // Surviving row kept exact same NodeId and was NOT re-rendered via render_fn
        let surviving_after = element
            .visible_elements
            .iter()
            .find(|(idx, _, _)| *idx == start0 + 1)
            .map(|(_, v, e)| View::<()>::get_node(v, e))
            .unwrap();
        assert_eq!(surviving_after, first_surviving_node);

        let new_calls = calls.load(Ordering::Relaxed) - calls_before;
        assert_eq!(new_calls, end1 - end0);

        // Verify DOM child order: top_spacer -> visible_elements -> bottom_spacer
        let children = element.content_node.children(&ctx);
        assert_eq!(children.first().copied(), Some(element.top_spacer));
        assert_eq!(children.last().copied(), Some(element.bottom_spacer));
        assert_eq!(children.len(), element.visible_elements.len() + 2);
        for (i, (_, v, e)) in element.visible_elements.iter().enumerate() {
            assert_eq!(children[i + 1], View::<()>::get_node(v, e));
        }

        // Scroll back up by 1 row
        element
            .container_node
            .update_constraints(&mut ctx, |c| c.scroll.y = 0.0);
        widget.sync_visible_range::<(), ()>(&mut ctx, &mut element, false);
        assert_eq!(element.rendered_range.0, start0);
        let children_up = element.content_node.children(&ctx);
        assert_eq!(children_up.first().copied(), Some(element.top_spacer));
        assert_eq!(children_up.last().copied(), Some(element.bottom_spacer));
        for (i, (_, v, e)) in element.visible_elements.iter().enumerate() {
            assert_eq!(children_up[i + 1], View::<()>::get_node(v, e));
        }

        View::<()>::teardown(&widget, &mut ctx, &mut element);
    }

    #[test]
    fn test_virtual_list_force_rebuild_same_range_does_not_dirty_or_detach() {
        let mut ctx = Context::new();
        let make = |label: &'static str| {
            virtual_list_count(100, 40.0, move |idx| {
                text::<String, ()>(format!("{label} {idx}"))
            })
            .buffer(1)
        };

        let w1 = make("Item");
        let mut element = View::<()>::build(&w1, &mut ctx);
        ctx.root_attach(element.container_node);
        ctx.compute_layout(400.0, 200.0);
        w1.sync_visible_range::<(), ()>(&mut ctx, &mut element, false);
        ctx.compute_layout(400.0, 200.0);
        assert!(!element.visible_elements.is_empty());

        let nodes_before: Vec<Node> = element
            .visible_elements
            .iter()
            .map(|(_, v, e)| View::<()>::get_node(v, e))
            .collect();

        // Rebuild with identical output -> nodes stay attached and layout stays clean
        ctx.dirty_text.clear();
        ctx.dirty_effects.clear();
        let w2 = make("Item");
        View::<()>::rebuild(&w2, &w1, &mut ctx, &mut element);

        let nodes_after: Vec<Node> = element
            .visible_elements
            .iter()
            .map(|(_, v, e)| View::<()>::get_node(v, e))
            .collect();
        assert_eq!(nodes_before, nodes_after);
        assert!(!ctx.layout.is_dirty(element.content_node.0));
        assert!(!ctx.layout.is_dirty(element.container_node.0));
        assert!(ctx.dirty_text.is_empty());

        View::<()>::teardown(&w2, &mut ctx, &mut element);
    }
}
