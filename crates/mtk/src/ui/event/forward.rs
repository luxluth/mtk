//! The parts of [`View`](crate::ui::View) that a wrapper only passes on.

/// Writes the named [`View`](crate::ui::View) methods of a wrapper that only
/// call the same method of its `inner` view.
///
/// What stands before the arrow is where the inner view's element is:
/// `element` when the wrapper has none of its own, or a field of it.
///
/// ```text
/// forward_to_inner!(element.inner_element => rebuild, teardown, get_node);
/// ```
macro_rules! forward_to_inner {
    (element => $($method:ident),+ $(,)?) => {
        $( forward_to_inner!(@$method {}); )+
    };
    (element.$field:ident => $($method:ident),+ $(,)?) => {
        $( forward_to_inner!(@$method { .$field }); )+
    };

    (@build {}) => {
        fn build(&self, ctx: &mut $crate::Context) -> Self::Element {
            self.inner.build(ctx)
        }
    };
    (@rebuild { $($field:tt)* }) => {
        fn rebuild(&self, prev: &Self, ctx: &mut $crate::Context, element: &mut Self::Element) {
            self.inner.rebuild(&prev.inner, ctx, &mut (*element)$($field)*);
        }
    };
    (@rebuild_with_parent { $($field:tt)* }) => {
        fn rebuild_with_parent(
            &self,
            prev: &Self,
            ctx: &mut $crate::Context,
            element: &mut Self::Element,
            parent: $crate::Node,
            next_sibling: Option<$crate::Node>,
        ) {
            let element = &mut (*element)$($field)*;
            self.inner
                .rebuild_with_parent(&prev.inner, ctx, element, parent, next_sibling);
        }
    };
    (@teardown { $($field:tt)* }) => {
        fn teardown(&self, ctx: &mut $crate::Context, element: &mut Self::Element) {
            self.inner.teardown(ctx, &mut (*element)$($field)*);
        }
    };
    (@get_node { $($field:tt)* }) => {
        fn get_node(&self, element: &Self::Element) -> $crate::Node {
            self.inner.get_node(&(*element)$($field)*)
        }
    };
    (@on_layout { $($field:tt)* }) => {
        fn on_layout(
            &self,
            element: &mut Self::Element,
            computed: $crate::layout::Computed,
            ctx: &mut $crate::Context,
        ) {
            self.inner
                .on_layout(&mut (*element)$($field)*, computed, ctx);
        }
    };
    (@recompose { $($field:tt)* }) => {
        fn recompose(
            &self,
            element: &mut Self::Element,
            ctx: &mut $crate::Context,
            parent: Option<$crate::Node>,
            next_sibling: Option<$crate::Node>,
        ) {
            self.inner
                .recompose(&mut (*element)$($field)*, ctx, parent, next_sibling);
        }
    };
}

pub(super) use forward_to_inner;
