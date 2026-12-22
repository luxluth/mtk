//! Stack-allocated heterogeneous view branching for conditional and multi-branch UI composition.
//!
//! Provides [`Either`], the [`either`] combinator, [`ViewEitherExt`], and the [`crate::switch!`] macro.
//! These allow different concrete [`View`] types to be unified conditionally without heap allocation
//! ([`BoxedView`](crate::ui::BoxedView)) or manual sum-type enums.

use crate::ui::event::EventResult;
use crate::ui::{Event, View, ViewSequence};
use crate::{Context, Node};

/// A sum type representing a view that is either of type `A` or type `B`.
///
/// Implements both [`View`] and [`ViewSequence`], enabling zero-allocation conditional rendering
/// in standalone positions, within tuple sequences, or directly as container children.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Either<A, B> {
    /// Left variant containing a view of type `A`.
    Left(A),
    /// Right variant containing a view of type `B`.
    Right(B),
}

impl<A, B> Either<A, B> {
    /// Returns `true` if this is [`Either::Left`].
    #[inline]
    pub const fn is_left(&self) -> bool {
        matches!(self, Either::Left(_))
    }

    /// Returns `true` if this is [`Either::Right`].
    #[inline]
    pub const fn is_right(&self) -> bool {
        matches!(self, Either::Right(_))
    }

    /// Returns an immutable reference to the left value, if present.
    #[inline]
    pub const fn left(&self) -> Option<&A> {
        match self {
            Either::Left(a) => Some(a),
            Either::Right(_) => None,
        }
    }

    /// Returns an immutable reference to the right value, if present.
    #[inline]
    pub const fn right(&self) -> Option<&B> {
        match self {
            Either::Left(_) => None,
            Either::Right(b) => Some(b),
        }
    }

    /// Returns a mutable reference to the left value, if present.
    #[inline]
    pub fn left_mut(&mut self) -> Option<&mut A> {
        match self {
            Either::Left(a) => Some(a),
            Either::Right(_) => None,
        }
    }

    /// Returns a mutable reference to the right value, if present.
    #[inline]
    pub fn right_mut(&mut self) -> Option<&mut B> {
        match self {
            Either::Left(_) => None,
            Either::Right(b) => Some(b),
        }
    }

    /// Converts `&Either<A, B>` into `Either<&A, &B>`.
    #[inline]
    pub const fn as_ref(&self) -> Either<&A, &B> {
        match self {
            Either::Left(a) => Either::Left(a),
            Either::Right(b) => Either::Right(b),
        }
    }

    /// Converts `&mut Either<A, B>` into `Either<&mut A, &mut B>`.
    #[inline]
    pub fn as_mut(&mut self) -> Either<&mut A, &mut B> {
        match self {
            Either::Left(a) => Either::Left(a),
            Either::Right(b) => Either::Right(b),
        }
    }

    /// Maps the left variant using the provided closure.
    #[inline]
    pub fn map_left<F, A2>(self, f: F) -> Either<A2, B>
    where
        F: FnOnce(A) -> A2,
    {
        match self {
            Either::Left(a) => Either::Left(f(a)),
            Either::Right(b) => Either::Right(b),
        }
    }

    /// Maps the right variant using the provided closure.
    #[inline]
    pub fn map_right<F, B2>(self, f: F) -> Either<A, B2>
    where
        F: FnOnce(B) -> B2,
    {
        match self {
            Either::Left(a) => Either::Left(a),
            Either::Right(b) => Either::Right(f(b)),
        }
    }

    /// Returns the left value, panicking if this is [`Either::Right`].
    #[inline]
    pub fn unwrap_left(self) -> A {
        match self {
            Either::Left(a) => a,
            Either::Right(_) => panic!("called `Either::unwrap_left` on a `Right` value"),
        }
    }

    /// Returns the right value, panicking if this is [`Either::Left`].
    #[inline]
    pub fn unwrap_right(self) -> B {
        match self {
            Either::Left(_) => panic!("called `Either::unwrap_right` on a `Left` value"),
            Either::Right(b) => b,
        }
    }
}

impl<A: Default, B> Default for Either<A, B> {
    fn default() -> Self {
        Either::Left(A::default())
    }
}

/// Creates an [`Either`] view by evaluating a boolean condition.
///
/// If `condition` is `true`, returns [`Either::Left`]. Otherwise returns [`Either::Right`].
///
/// # Examples
/// ```no_run
/// # use mtk::*;
/// # use mtk::ui::*;
/// # use mtk::ui::widgets::*;
/// # fn spinner() -> Text<()> { text("spinner") }
/// # fn user_profile() -> Text<()> { text("user_profile") }
/// # fn _doc(is_loading: bool) -> impl View<(), Message = ()> {
/// either(
///     is_loading,
///     spinner(),
///     user_profile(),
/// )
/// # }
/// ```
#[inline]
pub fn either<A, B>(condition: bool, true_view: A, false_view: B) -> Either<A, B> {
    if condition {
        Either::Left(true_view)
    } else {
        Either::Right(false_view)
    }
}

/// Extension trait providing `.either_left()` and `.either_right()` constructors on any view or element.
pub trait ViewEitherExt: Sized {
    /// Wraps this value in [`Either::Left`].
    #[inline]
    fn either_left<B>(self) -> Either<Self, B> {
        Either::Left(self)
    }

    /// Wraps this value in [`Either::Right`].
    #[inline]
    fn either_right<A>(self) -> Either<A, Self> {
        Either::Right(self)
    }
}

impl<T> ViewEitherExt for T {}

impl<State, Msg, A, B> View<State> for Either<A, B>
where
    A: View<State, Message = Msg>,
    B: View<State, Message = Msg>,
{
    type Element = Either<A::Element, B::Element>;
    type Message = Msg;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        match self {
            Either::Left(a) => Either::Left(a.build(ctx)),
            Either::Right(b) => Either::Right(b.build(ctx)),
        }
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        match (self, prev) {
            (Either::Left(new_a), Either::Left(old_a)) => {
                if let Either::Left(el_a) = element {
                    new_a.rebuild_with_parent(old_a, ctx, el_a, parent, next_sibling);
                }
            }
            (Either::Right(new_b), Either::Right(old_b)) => {
                if let Either::Right(el_b) = element {
                    new_b.rebuild_with_parent(old_b, ctx, el_b, parent, next_sibling);
                }
            }
            _ => switch_side(self, prev, ctx, element, Some(parent), next_sibling),
        }
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        match (self, prev) {
            (Either::Left(new_a), Either::Left(old_a)) => {
                if let Either::Left(el_a) = element {
                    new_a.rebuild(old_a, ctx, el_a);
                }
            }
            (Either::Right(new_b), Either::Right(old_b)) => {
                if let Either::Right(el_b) = element {
                    new_b.rebuild(old_b, ctx, el_b);
                }
            }
            _ => switch_side(self, prev, ctx, element, None, None),
        }
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        match (self, element) {
            (Either::Left(a), Either::Left(el)) => a.teardown(ctx, el),
            (Either::Right(b), Either::Right(el)) => b.teardown(ctx, el),
            _ => {}
        }
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        match (self, element) {
            (Either::Left(a), Either::Left(el)) => a.get_node(el),
            (Either::Right(b), Either::Right(el)) => b.get_node(el),
            _ => Node::get_invalid(),
        }
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        match (self, element) {
            (Either::Left(a), Either::Left(el)) => a.handle_event(el, state, event, ctx),
            (Either::Right(b), Either::Right(el)) => b.handle_event(el, state, event, ctx),
            _ => (EventResult::Ignored, None),
        }
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        match (self, element) {
            (Either::Left(a), Either::Left(el)) => a.on_layout(el, computed, ctx),
            (Either::Right(b), Either::Right(el)) => b.on_layout(el, computed, ctx),
            _ => {}
        }
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<Node>,
        next_sibling: Option<Node>,
    ) {
        match (self, element) {
            (Either::Left(a), Either::Left(el)) => a.recompose(el, ctx, parent, next_sibling),
            (Either::Right(b), Either::Right(el)) => b.recompose(el, ctx, parent, next_sibling),
            _ => {}
        }
    }
}

/// Replaces `element`, built from `prev`, with one built from `new`, the
/// other side, in the old node's place: before `next_sibling` (the old
/// node's next sibling by default) in `parent` (its parent by default, or
/// the root when it was the root). A side without a node leaves nothing to
/// place the new one by: only `parent` and `next_sibling` can.
///
/// Out of line on purpose: its locals hold whole elements (the new one, the
/// old one), as large as the tree below. Inline in `rebuild`, a debug build
/// reserves room for them in the frame of every `Either` a rebuild passes
/// through, and nested `switch!`es overflow the main thread's stack.
#[inline(never)]
fn switch_side<State, Msg, A, B>(
    new: &Either<A, B>,
    prev: &Either<A, B>,
    ctx: &mut Context,
    element: &mut Either<A::Element, B::Element>,
    parent: Option<Node>,
    next_sibling: Option<Node>,
) where
    A: View<State, Message = Msg>,
    B: View<State, Message = Msg>,
{
    let old_node = View::<State>::get_node(prev, element);
    let is_root = parent.is_none() && ctx.layout.root == Some(old_node.0);
    let parent = parent.or_else(|| old_node.parent(ctx));
    let next_sibling = next_sibling.or_else(|| old_node.next_sibling(ctx));

    let mut old_el = std::mem::replace(element, View::<State>::build(new, ctx));
    old_node.remove(ctx);
    View::<State>::teardown(prev, ctx, &mut old_el);

    let new_node = View::<State>::get_node(new, element);
    if is_root {
        ctx.root_attach(new_node);
    } else if let Some(parent) = parent {
        if let Some(sibling) = next_sibling {
            new_node.put_before(ctx, sibling);
        } else {
            parent.append(ctx, new_node);
        }
    }
}

impl<State, Msg, A, B> ViewSequence<State> for Either<A, B>
where
    A: View<State, Message = Msg>,
    B: View<State, Message = Msg>,
{
    type Elements = Either<A::Element, B::Element>;
    type Message = Msg;

    fn build(&self, ctx: &mut Context, parent: Node) -> Self::Elements {
        match self {
            Either::Left(a) => {
                let el = a.build(ctx);
                parent.append(ctx, a.get_node(&el));
                Either::Left(el)
            }
            Either::Right(b) => {
                let el = b.build(ctx);
                parent.append(ctx, b.get_node(&el));
                Either::Right(el)
            }
        }
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, elements: &mut Self::Elements, parent: Node) {
        match (self, prev) {
            (Either::Left(new_a), Either::Left(old_a)) => {
                if let Either::Left(el_a) = elements {
                    new_a.rebuild_with_parent(old_a, ctx, el_a, parent, None);
                }
            }
            (Either::Right(new_b), Either::Right(old_b)) => {
                if let Either::Right(el_b) = elements {
                    new_b.rebuild_with_parent(old_b, ctx, el_b, parent, None);
                }
            }
            _ => switch_side(self, prev, ctx, elements, Some(parent), None),
        }
    }

    fn teardown(&self, ctx: &mut Context, elements: &mut Self::Elements) {
        match (self, elements) {
            (Either::Left(a), Either::Left(el)) => a.teardown(ctx, el),
            (Either::Right(b), Either::Right(el)) => b.teardown(ctx, el),
            _ => {}
        }
    }

    fn handle_event(
        &self,
        elements: &mut Self::Elements,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        match (self, elements) {
            (Either::Left(a), Either::Left(el)) => a.handle_event(el, state, event, ctx),
            (Either::Right(b), Either::Right(el)) => b.handle_event(el, state, event, ctx),
            _ => (EventResult::Ignored, None),
        }
    }

    fn on_layout(&self, elements: &mut Self::Elements, ctx: &mut Context) {
        match (self, elements) {
            (Either::Left(a), Either::Left(el)) => {
                let comp = a.get_node(el).get_computed(ctx).unwrap_or_default();
                a.on_layout(el, comp, ctx);
            }
            (Either::Right(b), Either::Right(el)) => {
                let comp = b.get_node(el).get_computed(ctx).unwrap_or_default();
                b.on_layout(el, comp, ctx);
            }
            _ => {}
        }
    }

    fn recompose(&self, elements: &mut Self::Elements, ctx: &mut Context, parent: Node) {
        match (self, elements) {
            (Either::Left(a), Either::Left(el)) => a.recompose(el, ctx, Some(parent), None),
            (Either::Right(b), Either::Right(el)) => b.recompose(el, ctx, Some(parent), None),
            _ => {}
        }
    }
}

/// Internal macro helper for constructing nested `Either::Right(...)` chains at compile time.
#[macro_export]
#[doc(hidden)]
macro_rules! __either_wrap {
    ([] $expr:expr) => {
        $expr
    };
    ([Right $($rest:ident)*] $expr:expr) => {
        $crate::ui::Either::Right($crate::__either_wrap!([$($rest)*] $expr))
    };
}

/// Declarative multi-branch conditional view macro.
///
/// Constructs a statically-typed tree of [`Either`] views with zero heap allocations,
/// enabling `match` expressions or `if / else if / else` chains where each branch returns a different concrete view type.
///
/// # Examples
///
/// ### Match Syntax
/// ```no_run
/// # use mtk::*;
/// # use mtk::ui::*;
/// # use mtk::ui::widgets::*;
/// # #[derive(Clone, Copy, PartialEq)] enum Tab { Home, Profile, Settings }
/// # struct AppState { tab: Tab }
/// # fn home_view() -> Text<()> { text("home_view") }
/// # fn profile_view() -> Text<()> { text("profile_view") }
/// # fn settings_view() -> Text<()> { text("settings_view") }
/// # fn _doc(state: &AppState) -> impl View<(), Message = ()> {
/// switch! {
///     match state.tab {
///         Tab::Home => home_view(),
///         Tab::Profile => profile_view(),
///         Tab::Settings => settings_view(),
///     }
/// }
/// # }
/// ```
///
/// ### Shorthand Match Syntax
/// ```no_run
/// # use mtk::*;
/// # use mtk::ui::*;
/// # use mtk::ui::widgets::*;
/// # enum Status { Loading, Error(String), Success(String) }
/// # struct AppState { status: Status }
/// # fn error_banner(e: String) -> Text<()> { text(e) }
/// # fn content_view(data: String) -> Text<()> { text(data) }
/// # fn spinner() -> Text<()> { text("spinner") }
/// # fn _doc(state: AppState) -> impl View<(), Message = ()> {
/// switch! {
///     state.status,
///     Status::Loading => spinner(),
///     Status::Error(e) => error_banner(e),
///     Status::Success(data) => content_view(data),
/// }
/// # }
/// ```
///
/// ### If / Else If / Else Syntax
/// ```no_run
/// # use mtk::*;
/// # use mtk::ui::*;
/// # use mtk::ui::widgets::*;
/// # fn spinner() -> Text<()> { text("spinner") }
/// # fn error_view() -> Text<()> { text("error_view") }
/// # fn content_view() -> Text<()> { text("content_view") }
/// # fn _doc(is_loading: bool, has_error: bool) -> impl View<(), Message = ()> {
/// switch! {
///     if is_loading => spinner(),
///     else if has_error => error_view(),
///     else => content_view(),
/// }
/// # }
/// ```
#[macro_export]
macro_rules! switch {
    // 1. If / else if / else syntax
    (if $cond:expr => $then:expr, else if $($rest:tt)*) => {
        if $cond {
            $crate::ui::Either::Left($then)
        } else {
            $crate::ui::Either::Right($crate::switch!(if $($rest)*))
        }
    };
    (if $cond:expr => $then:expr, else => $else:expr $(,)?) => {
        if $cond {
            $crate::ui::Either::Left($then)
        } else {
            $crate::ui::Either::Right($else)
        }
    };

    // 2. Match syntax: match (expr) { ... }, match ident { ... }, match ident.field { ... }, or match expr, ...
    (match ($($val:tt)+) { $($arms:tt)* }) => {
        $crate::switch!(@munch ($($val)+), [], [], $($arms)*)
    };
    (match $val:ident { $($arms:tt)* }) => {
        $crate::switch!(@munch $val, [], [], $($arms)*)
    };
    (match $val:ident . $field:ident { $($arms:tt)* }) => {
        $crate::switch!(@munch ($val.$field), [], [], $($arms)*)
    };
    (match $val:ident . $field:ident . $sub:ident { $($arms:tt)* }) => {
        $crate::switch!(@munch ($val.$field.$sub), [], [], $($arms)*)
    };
    (match $val:expr, $($arms:tt)+) => {
        $crate::switch!(@munch $val, [], [], $($arms)+)
    };

    // 3. Shorthand match syntax: expr, pat => view...
    ($val:expr, $($arms:tt)+) => {
        $crate::switch!(@munch $val, [], [], $($arms)+)
    };

    // TT-muncher: intermediate arm (there is another arm following)
    (@munch $val:expr, [ $($rights:ident)* ], [ $($collected:tt)* ], $pat:pat $(if $guard:expr)? => $body:expr, $next_pat:pat $(if $next_guard:expr)? => $($rest:tt)*) => {
        $crate::switch!(
            @munch $val,
            [ $($rights)* Right ],
            [
                $($collected)*
                $pat $(if $guard)? => $crate::__either_wrap!([ $($rights)* ] $crate::ui::Either::Left($body)),
            ],
            $next_pat $(if $next_guard)? => $($rest)*
        )
    };

    // TT-muncher: last arm
    (@munch $val:expr, [ $($rights:ident)* ], [ $($collected:tt)* ], $pat:pat $(if $guard:expr)? => $body:expr $(,)?) => {
        match $val {
            $($collected)*
            $pat $(if $guard)? => $crate::__either_wrap!([ $($rights)* ] $body),
        }
    };
}

#[cfg(test)]
mod tests;
