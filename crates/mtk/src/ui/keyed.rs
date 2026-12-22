use std::collections::HashMap;
use std::hash::Hash;

use crate::{
    Context, Node,
    ui::{Event, View, ViewSequence, event::EventResult},
};

/// An individual view item paired with a stable, unique key for dynamic sequence reconciliation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keyed<K, V> {
    /// Stable key identifying this item across frames.
    pub key: K,
    /// The inner view instance.
    pub view: V,
}

/// Constructs a new [`Keyed`] item pairing a stable key with a view.
///
/// # Examples
/// ```no_run
/// # use mtk::*;
/// # use mtk::ui::*;
/// # use mtk::ui::widgets::*;
/// # struct Item { id: u64, title: String }
/// # fn _doc(items: &[Item]) -> impl View<(), Message = ()> {
/// column(keyed_sequence(items.iter().map(|item| {
///     keyed(item.id, text(&item.title))
/// })))
/// # }
/// ```
pub fn keyed<K, V>(key: K, view: V) -> Keyed<K, V> {
    Keyed { key, view }
}

impl<K, V> From<(K, V)> for Keyed<K, V> {
    fn from((key, view): (K, V)) -> Self {
        Keyed { key, view }
    }
}

impl<State, K, V: View<State>> View<State> for Keyed<K, V> {
    type Element = V::Element;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        self.view.build(ctx)
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.view
            .rebuild_with_parent(&prev.view, ctx, element, parent, next_sibling);
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.view.rebuild(&prev.view, ctx, element);
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        self.view.teardown(ctx, element);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        self.view.get_node(element)
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        self.view.handle_event(element, state, event, ctx)
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        self.view.on_layout(element, computed, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<Node>,
        next_sibling: Option<Node>,
    ) {
        self.view.recompose(element, ctx, parent, next_sibling);
    }
}

/// A dynamic sequence of keyed views reconciled by stable key identity across frames.
///
/// Unlike standard positional `Vec<V>` sequences which diff children strictly by array index,
/// `KeyedViewSequence` tracks items by key. When items are inserted, deleted, or reordered:
/// - Existing widget states (cursor positions, text selections, scroll offsets, focus) are preserved.
/// - Unmodified layout nodes are retained rather than repeatedly destroyed and reallocated.
/// - Layout tree sibling order is reconciled with minimal tree mutations via [`Node::put_before`] and [`Node::append`].
pub struct KeyedViewSequence<K, V> {
    /// Ordered list of keyed child items.
    pub items: Vec<Keyed<K, V>>,
}

impl<K, V> KeyedViewSequence<K, V> {
    /// Creates a new `KeyedViewSequence` from a vector of [`Keyed`] items.
    pub fn new(items: Vec<Keyed<K, V>>) -> Self {
        Self { items }
    }

    /// Returns the number of keyed items in the sequence.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` if the sequence contains no items.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Creates a new [`KeyedViewSequence`] from an iterator of [`Keyed`] items.
pub fn keyed_sequence<K, V, I>(items: I) -> KeyedViewSequence<K, V>
where
    I: IntoIterator<Item = Keyed<K, V>>,
{
    KeyedViewSequence {
        items: items.into_iter().collect(),
    }
}

impl<K, V> FromIterator<Keyed<K, V>> for KeyedViewSequence<K, V> {
    fn from_iter<T: IntoIterator<Item = Keyed<K, V>>>(iter: T) -> Self {
        Self {
            items: iter.into_iter().collect(),
        }
    }
}

impl<K, V> FromIterator<(K, V)> for KeyedViewSequence<K, V> {
    fn from_iter<T: IntoIterator<Item = (K, V)>>(iter: T) -> Self {
        Self {
            items: iter.into_iter().map(Keyed::from).collect(),
        }
    }
}

impl<K, V> From<Vec<Keyed<K, V>>> for KeyedViewSequence<K, V> {
    fn from(items: Vec<Keyed<K, V>>) -> Self {
        Self { items }
    }
}

impl<State, Msg: 'static, K, V> ViewSequence<State> for KeyedViewSequence<K, V>
where
    K: Eq + Hash + Clone,
    V: View<State, Message = Msg>,
{
    type Elements = Vec<(K, V::Element)>;
    type Message = Msg;

    fn build(&self, ctx: &mut Context, parent: Node) -> Self::Elements {
        let mut elements = Vec::with_capacity(self.items.len());
        for item in &self.items {
            let el = item.view.build(ctx);
            let node = item.view.get_node(&el);
            parent.append(ctx, node);
            elements.push((item.key.clone(), el));
        }
        elements
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, elements: &mut Self::Elements, parent: Node) {
        let n = self.items.len();
        let m = prev.items.len();

        // Fast path 1: Unchanged sequence of keys
        if n == m
            && self
                .items
                .iter()
                .zip(prev.items.iter())
                .all(|(a, b)| a.key == b.key)
        {
            let mut next_sibling = None;
            for i in (0..n).rev() {
                self.items[i].view.rebuild_with_parent(
                    &prev.items[i].view,
                    ctx,
                    &mut elements[i].1,
                    parent,
                    next_sibling,
                );
                let node = self.items[i].view.get_node(&elements[i].1);
                if node.is_valid() {
                    next_sibling = Some(node);
                }
            }
            return;
        }

        // Fast path 2: Pure append to unchanged prefix
        if n > m
            && self.items[0..m]
                .iter()
                .zip(prev.items.iter())
                .all(|(a, b)| a.key == b.key)
        {
            let mut next_sibling = None;
            for i in (0..m).rev() {
                self.items[i].view.rebuild_with_parent(
                    &prev.items[i].view,
                    ctx,
                    &mut elements[i].1,
                    parent,
                    next_sibling,
                );
                let node = self.items[i].view.get_node(&elements[i].1);
                if node.is_valid() {
                    next_sibling = Some(node);
                }
            }
            for item in &self.items[m..n] {
                let el = item.view.build(ctx);
                let node = item.view.get_node(&el);
                parent.append(ctx, node);
                elements.push((item.key.clone(), el));
            }
            return;
        }

        // Fast path 3: Pure truncation of unchanged prefix
        if n < m
            && self
                .items
                .iter()
                .zip(prev.items[0..n].iter())
                .all(|(a, b)| a.key == b.key)
        {
            for i in n..m {
                let node = prev.items[i].view.get_node(&elements[i].1);
                node.remove(ctx);
                prev.items[i].view.teardown(ctx, &mut elements[i].1);
            }
            elements.truncate(n);
            let mut next_sibling = None;
            for i in (0..n).rev() {
                self.items[i].view.rebuild_with_parent(
                    &prev.items[i].view,
                    ctx,
                    &mut elements[i].1,
                    parent,
                    next_sibling,
                );
                let node = self.items[i].view.get_node(&elements[i].1);
                if node.is_valid() {
                    next_sibling = Some(node);
                }
            }
            return;
        }

        // General path: Arbitrary reordering, insertions, and deletions
        let old_elements = std::mem::take(elements);
        let mut old_map = HashMap::with_capacity(old_elements.len());
        for ((k, el), old_item) in old_elements.into_iter().zip(prev.items.iter()) {
            old_map.insert(k, (el, &old_item.view));
        }

        elements.reserve(n);
        for item in &self.items {
            let el = if let Some((mut old_el, old_view)) = old_map.remove(&item.key) {
                item.view
                    .rebuild_with_parent(old_view, ctx, &mut old_el, parent, None);
                old_el
            } else {
                item.view.build(ctx)
            };
            elements.push((item.key.clone(), el));
        }

        // Teardown and unmount removed items
        for (_key, (mut old_el, old_view)) in old_map {
            let node = old_view.get_node(&old_el);
            node.remove(ctx);
            old_view.teardown(ctx, &mut old_el);
        }

        // Resolve sibling layout order via reverse sweep
        for i in (0..n).rev() {
            let curr_node = self.items[i].view.get_node(&elements[i].1);
            if !curr_node.is_valid() {
                continue;
            }

            let next_valid_node = elements[(i + 1)..n]
                .iter()
                .enumerate()
                .map(|(offset, (_, el))| self.items[i + 1 + offset].view.get_node(el))
                .find(|n| n.is_valid());

            if let Some(next_node) = next_valid_node {
                if curr_node.next_sibling(ctx) != Some(next_node) {
                    curr_node.put_before(ctx, next_node);
                }
            } else if parent.last_child(ctx) != Some(curr_node) {
                parent.append(ctx, curr_node);
            }
        }
    }

    fn teardown(&self, ctx: &mut Context, elements: &mut Self::Elements) {
        for (item, (_key, el)) in self.items.iter().zip(elements.iter_mut()) {
            item.view.teardown(ctx, el);
        }
    }

    fn handle_event(
        &self,
        elements: &mut Self::Elements,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        let is_tick = matches!(event, Event::Tick { .. });
        let mut handled = EventResult::Ignored;
        let mut emitted_msg = None;

        for (item, (_key, el)) in self.items.iter().zip(elements.iter_mut()) {
            if is_tick || (handled == EventResult::Ignored && emitted_msg.is_none()) {
                let extra_start = ctx.extra_messages_len();
                let (res, msg) = item.view.handle_event(el, state, event.clone(), ctx);
                handled = handled.or(res);
                super::append_child_message(&mut emitted_msg, msg, extra_start, ctx);
            }
        }

        (handled, emitted_msg)
    }

    fn on_layout(&self, elements: &mut Self::Elements, ctx: &mut Context) {
        for (item, (_key, el)) in self.items.iter().zip(elements.iter_mut()) {
            let comp = item.view.get_node(el).get_computed(ctx).unwrap_or_default();
            item.view.on_layout(el, comp, ctx);
        }
    }

    fn recompose(&self, elements: &mut Self::Elements, ctx: &mut Context, parent: Node) {
        let mut next_sibling = None;
        for (item, (_key, el)) in self.items.iter().zip(elements.iter_mut()).rev() {
            item.view.recompose(el, ctx, Some(parent), next_sibling);
            next_sibling = Some(item.view.get_node(el))
                .filter(Node::is_valid)
                .or(next_sibling);
        }
    }
}

#[cfg(test)]
mod tests;
