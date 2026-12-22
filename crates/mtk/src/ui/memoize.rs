//! View memoization utilities for caching layout subtrees based on value equality.
//!
//! Memoization prevents unnecessary view rebuilds and layout tree diffing when input parameters
//! (`data`) remain unchanged between render passes.

use std::sync::Arc;

use crate::{
    Context,
    ui::{
        Event, View,
        event::EventResult,
        reactive::{ScopeId, Subscription, eval_scope, recompose_in_place},
    },
};

/// A memoized view wrapper that caches sub-view layout trees based on key equality (`T: PartialEq`)
/// and on the signals its builder read.
pub struct Memoize<T, F> {
    pub(crate) data: T,
    pub(crate) builder: F,
}

/// Memoizes a view construction function.
///
/// The returned [`Memoize`] component will only rebuild its inner view if `data` compares unequal (`!=`)
/// to the key stored during the previous frame, or if a [`Signal`](crate::ui::Signal) or
/// [`Derived`](crate::ui::Derived) that `builder` read has changed. In the second case it
/// recomposes on its own, as a [`scope`](crate::ui::scope) does.
///
/// Plain values `builder` captures are not compared: take them from `data`. State held in
/// signals needs no place in the key.
///
/// # Requirements
/// - `T` must implement [`PartialEq`] and [`Clone`].
///
/// # Examples
/// ```no_run
/// use mtk::ui::memoize::memoize;
/// use mtk::ui::widgets::text;
///
/// let name = "Alice".to_string();
/// let view = memoize(name, |data| text(format!("Hello, {data}")));
/// # fn check<V: mtk::ui::View<(), Message = ()>>(_: &V) {}
/// # check(&view);
/// ```
pub fn memoize<T, V, F>(data: T, builder: F) -> Memoize<T, F>
where
    T: PartialEq + Clone,
    F: Fn(&T) -> V,
{
    Memoize { data, builder }
}

/// Persistent element state of a [`Memoize`].
pub struct MemoizeElement<T, V, E> {
    /// The key `view` was built for.
    data: T,
    scope_id: ScopeId,
    /// What the builder read when it returned `view`.
    subscription: Arc<Subscription>,
    view: V,
    element: E,
}

impl<T, F> Memoize<T, F>
where
    T: PartialEq + Clone,
{
    /// Runs the builder again if the key or a signal it read has changed.
    fn run_if_changed<V, E>(
        &self,
        ctx: &Context,
        element: &mut MemoizeElement<T, V, E>,
    ) -> Option<V>
    where
        F: Fn(&T) -> V,
    {
        if self.data == element.data && !element.subscription.changed() {
            return None;
        }
        let (subscription, view) = eval_scope(element.scope_id, &ctx.reactive, || {
            (self.builder)(&self.data)
        });
        element.data = self.data.clone();
        element.subscription = subscription;
        Some(view)
    }
}

impl<State, T, V, F> View<State> for Memoize<T, F>
where
    T: PartialEq + Clone,
    V: View<State>,
    F: Fn(&T) -> V,
{
    type Element = MemoizeElement<T, V, V::Element>;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let scope_id = ScopeId::next();
        let (subscription, view) =
            eval_scope(scope_id, &ctx.reactive, || (self.builder)(&self.data));
        let element = view.build(ctx);
        MemoizeElement {
            data: self.data.clone(),
            scope_id,
            subscription,
            view,
            element,
        }
    }

    fn rebuild(&self, _prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        if let Some(new_view) = self.run_if_changed(ctx, element) {
            new_view.rebuild(&element.view, ctx, &mut element.element);
            element.view = new_view;
        }
    }

    fn rebuild_with_parent(
        &self,
        _prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: crate::Node,
        next_sibling: Option<crate::Node>,
    ) {
        if let Some(new_view) = self.run_if_changed(ctx, element) {
            new_view.rebuild_with_parent(
                &element.view,
                ctx,
                &mut element.element,
                parent,
                next_sibling,
            );
            element.view = new_view;
        }
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        ctx.reactive.clear_scope(element.scope_id);
        element.view.teardown(ctx, &mut element.element);
    }

    fn get_node(&self, element: &Self::Element) -> crate::Node {
        element.view.get_node(&element.element)
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        // routing the event to the cached view
        element
            .view
            .handle_event(&mut element.element, state, event, ctx)
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        element.view.on_layout(&mut element.element, computed, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<crate::Node>,
        next_sibling: Option<crate::Node>,
    ) {
        if let Some(new_view) = self.run_if_changed(ctx, element) {
            recompose_in_place(
                new_view,
                &mut element.view,
                &mut element.element,
                ctx,
                parent,
                next_sibling,
            );
        } else {
            element
                .view
                .recompose(&mut element.element, ctx, parent, next_sibling);
        }
    }
}
