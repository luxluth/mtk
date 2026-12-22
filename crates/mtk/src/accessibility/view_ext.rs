use crate::accessibility::AccessibleInfo;
use crate::ui::View;
use crate::{Context, Node};
use accesskit::Role;

/// Declarative extension trait for attaching accessibility metadata to any view.
///
/// [`accessible`](Self::accessible) replaces what the view says about itself.
/// The shortcuts change their own part of it and keep the rest: a button with
/// an [`accessible_label`](Self::accessible_label) is still a button, that
/// still can be clicked. On a view that says nothing, such as a column, they
/// make it a [`Role::Group`]; on a text, a [`Role::Label`].
pub trait AccessibleViewExt<State>: View<State> + Sized {
    /// Replaces all the accessibility metadata of this view.
    fn accessible(self, info: AccessibleInfo) -> AccessibleView<State, Self> {
        AccessibleView {
            info: Some(info),
            ..AccessibleView::new(self)
        }
    }

    /// Sets the accessible role of this view, and keeps the rest.
    fn accessible_role(self, role: Role) -> AccessibleView<State, Self> {
        AccessibleView::new(self).accessible_role(role)
    }

    /// Sets the accessible label of this view, and keeps the rest.
    fn accessible_label(self, label: impl Into<String>) -> AccessibleView<State, Self> {
        AccessibleView::new(self).accessible_label(label)
    }

    /// Sets the accessible description of this view, and keeps the rest.
    fn accessible_description(self, description: impl Into<String>) -> AccessibleView<State, Self> {
        AccessibleView::new(self).accessible_description(description)
    }
}

impl<State, V: View<State>> AccessibleViewExt<State> for V {}

/// A wrapper view that attaches semantic accessibility metadata to its child view.
pub struct AccessibleView<State, V> {
    inner: V,
    /// Stands in for what the view says about itself.
    info: Option<AccessibleInfo>,
    role: Option<Role>,
    label: Option<String>,
    description: Option<String>,
    _marker: std::marker::PhantomData<State>,
}

/// The element of an [`AccessibleView`].
pub struct AccessibleElement<E> {
    inner: E,
    /// The node described: the view's, or the part of it that is the control.
    node: Node,
    /// What the view says about itself.
    own: Option<AccessibleInfo>,
    /// What the node was given in its place.
    applied: Option<AccessibleInfo>,
}

impl<State, V> AccessibleView<State, V> {
    fn new(inner: V) -> Self {
        Self {
            inner,
            info: None,
            role: None,
            label: None,
            description: None,
            _marker: std::marker::PhantomData,
        }
    }

    pub fn accessible_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn accessible_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn accessible_role(mut self, role: Role) -> Self {
        self.role = Some(role);
        self
    }

    fn says_the_same(&self, prev: &Self) -> bool {
        self.info == prev.info
            && self.role == prev.role
            && self.label == prev.label
            && self.description == prev.description
    }

    /// The metadata of `node`, whose view says `own` about itself.
    fn resolve(&self, own: Option<&AccessibleInfo>, node: Node, ctx: &Context) -> AccessibleInfo {
        let mut info = self.info.as_ref().or(own).cloned().unwrap_or_else(|| {
            AccessibleInfo::new(if node.get_text(ctx).is_some() {
                Role::Label
            } else {
                Role::Group
            })
        });
        if let Some(role) = self.role {
            info.role = role;
        }
        if let Some(label) = &self.label {
            info.label = Some(label.clone());
        }
        if let Some(description) = &self.description {
            info.description = Some(description.clone());
        }
        info
    }
}

impl<State, V: View<State>> AccessibleView<State, V> {
    /// Sets the metadata again if it `changed`, if the view set its own since,
    /// or if the node is a new one.
    fn sync(&self, ctx: &mut Context, element: &mut AccessibleElement<V::Element>, changed: bool) {
        let node = ctx.accessible_part(self.inner.get_node(&element.inner));
        if node != element.node {
            element.node.remove_accessible(ctx);
            element.node = node;
            element.own = None;
            element.applied = None;
        }
        let current = node.get_accessible(ctx);
        if current != element.applied.as_ref() {
            element.own = current.cloned();
        } else if !changed && element.applied.is_some() {
            return;
        }
        let info = self.resolve(element.own.as_ref(), node, ctx);
        if node.get_accessible(ctx) != Some(&info) {
            node.set_accessible(ctx, info.clone());
        }
        element.applied = Some(info);
    }
}

impl<State, V: View<State>> View<State> for AccessibleView<State, V> {
    type Element = AccessibleElement<V::Element>;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let inner = self.inner.build(ctx);
        let mut element = AccessibleElement {
            node: ctx.accessible_part(self.inner.get_node(&inner)),
            inner,
            own: None,
            applied: None,
        };
        self.sync(ctx, &mut element, true);
        element
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner.rebuild(&prev.inner, ctx, &mut element.inner);
        self.sync(ctx, element, !self.says_the_same(prev));
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.inner
            .rebuild_with_parent(&prev.inner, ctx, &mut element.inner, parent, next_sibling);
        self.sync(ctx, element, !self.says_the_same(prev));
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        element.node.remove_accessible(ctx);
        self.inner.teardown(ctx, &mut element.inner);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        self.inner.get_node(&element.inner)
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: crate::ui::Event,
        ctx: &mut Context,
    ) -> (crate::ui::event::EventResult, Option<Self::Message>) {
        let result = self
            .inner
            .handle_event(&mut element.inner, state, event, ctx);
        // An input sets its own again as it is typed in.
        self.sync(ctx, element, false);
        result
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        self.inner.on_layout(&mut element.inner, computed, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<Node>,
        next_sibling: Option<Node>,
    ) {
        self.inner
            .recompose(&mut element.inner, ctx, parent, next_sibling);
        self.sync(ctx, element, false);
    }
}
