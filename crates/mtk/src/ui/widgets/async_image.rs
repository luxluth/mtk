use std::marker::PhantomData;
use std::path::PathBuf;

use crate::debugger::SourceLocation;
use crate::image::{CacheKey, ImageCache, ObjectFit};
use crate::ui::event::EventResult;
use crate::ui::{Event, View};
use crate::{Context, Node};

/// A widget that asynchronously streams and displays an image from a file path without blocking the UI thread.
///
/// Automatically downscales large images in the background to match the node's computed layout resolution and display DPI.
pub struct AsyncImage<Msg> {
    pub(crate) path: PathBuf,
    pub(crate) fit: ObjectFit,
    pub(crate) max_dim: Option<(u32, u32)>,
    pub(crate) source_loc: Option<SourceLocation>,
    _marker: PhantomData<Msg>,
}

/// Creates a new `AsyncImage` widget that streams and automatically scales the image from disk in the background.
#[track_caller]
pub fn async_image<Msg>(path: impl Into<PathBuf>) -> AsyncImage<Msg> {
    AsyncImage {
        path: path.into(),
        fit: ObjectFit::default(),
        max_dim: None,
        source_loc: Some(SourceLocation::here("AsyncImage")),
        _marker: PhantomData,
    }
}

impl<Msg> AsyncImage<Msg> {
    /// Sets the object-fit mode (how the image scales to fit layout constraints).
    pub fn fit(mut self, fit: ObjectFit) -> Self {
        self.fit = fit;
        self
    }

    /// Explicitly overrides the maximum thumbnail bounds in physical pixels.
    pub fn max_dimension(mut self, width: u32, height: u32) -> Self {
        self.max_dim = Some((width.max(1), height.max(1)));
        self
    }

    /// Explicitly sets the desired thumbnail width in physical pixels.
    pub fn width(mut self, width: u32) -> Self {
        let h = self.max_dim.map(|(_, h)| h).unwrap_or(width);
        self.max_dim = Some((width.max(1), h.max(1)));
        self
    }

    /// Explicitly sets the desired thumbnail height in physical pixels.
    pub fn height(mut self, height: u32) -> Self {
        let w = self.max_dim.map(|(w, _)| w).unwrap_or(height);
        self.max_dim = Some((w.max(1), height.max(1)));
        self
    }

    /// Explicitly sets the desired thumbnail bounds in physical pixels.
    pub fn size(mut self, width: u32, height: u32) -> Self {
        self.max_dim = Some((width.max(1), height.max(1)));
        self
    }

    fn resolve_target_dim(&self, ctx: &Context, node: Node) -> Option<(u32, u32)> {
        if let Some(dim) = self.max_dim {
            return Some(dim);
        }

        let scale = ctx.scale_factor.max(1.0);
        let bucket = |v: u32| v.next_power_of_two().clamp(64, 4096);

        // 1. Check computed layout bounds from layout pass
        if let Some(comp) = node.get_computed(ctx)
            && comp.w > 0.0
            && comp.h > 0.0
        {
            let tw = bucket((comp.w * scale).ceil().max(1.0) as u32);
            let th = bucket((comp.h * scale).ceil().max(1.0) as u32);
            return Some((tw, th));
        }

        // 2. Check explicit style constraints on node
        if let Some(cons) = node.get_constraints(ctx) {
            let px = |size: &crate::style::Size| {
                size.length()
                    .and_then(crate::style::Length::as_px)
                    .filter(|v| *v > 0.0)
                    .map(|v| bucket((v * scale).ceil().max(1.0) as u32))
            };
            let (w, h) = (px(&cons.width), px(&cons.height));
            match (w, h) {
                (Some(tw), Some(th)) => return Some((tw, th)),
                (Some(tw), None) => return Some((tw, tw)),
                (None, Some(th)) => return Some((th, th)),
                (None, None) => {}
            }
        }

        None
    }
}

pub struct AsyncImageElement {
    pub(crate) node: Node,
    pub(crate) current_path: PathBuf,
    pub(crate) target_dim: Option<(u32, u32)>,
    pub(crate) attached_image_id: Option<u64>,
}

impl<State, Msg> View<State> for AsyncImage<Msg> {
    type Element = AsyncImageElement;
    type Message = Msg;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let node = ctx.create_node();
        if let Some(loc) = self.source_loc {
            ctx.set_node_source(node, loc);
        }

        let target_dim = self.resolve_target_dim(ctx, node);
        let key = CacheKey {
            path: self.path.clone(),
            max_dim: target_dim,
        };

        let mut attached_image_id = None;

        let cached = ImageCache::global()
            .get_keyed(&key)
            .or_else(|| ImageCache::global().get(&self.path));

        if let Some(data) = cached {
            if data.height > 0 && data.width > 0 {
                let intrinsic_ar = data.width as f32 / data.height as f32;
                node.update_constraints(ctx, |c| {
                    if c.aspect_ratio == 0.0 {
                        c.aspect_ratio = intrinsic_ar;
                    }
                });
            }
            ctx.images
                .borrow_mut()
                .insert(node, (data.clone(), self.fit));
            attached_image_id = Some(data.id);
        } else if target_dim.is_some() {
            let window = ctx.window();
            ImageCache::global().load_async_keyed(
                key,
                Some(move |_result| {
                    if let Some(win) = window {
                        win.request_redraw();
                    }
                }),
            );
        } else {
            // Target dimensions not yet resolved (layout pass has not run).
            // Request a frame so layout computes exact bounds before streaming from disk.
            ctx.request_frame();
        }

        AsyncImageElement {
            node,
            current_path: self.path.clone(),
            target_dim,
            attached_image_id,
        }
    }

    fn rebuild(&self, _prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        let target_dim = self.resolve_target_dim(ctx, element.node);
        let path_changed = element.current_path != self.path;
        let dim_increased = match (element.target_dim, target_dim) {
            (Some((ew, eh)), Some((tw, th))) => tw > ew || th > eh,
            (Some(_), None) => true,
            _ => false,
        };

        if path_changed {
            if element.attached_image_id.is_none() {
                ImageCache::global().cancel_load_path(&element.current_path);
            }
            element.current_path = self.path.clone();
            element.target_dim = target_dim;
            element.attached_image_id = None;
        }

        let key = CacheKey {
            path: self.path.clone(),
            max_dim: target_dim,
        };

        let cached = ImageCache::global().get_keyed(&key);

        if let Some(data) = cached {
            let needs_update = element.attached_image_id != Some(data.id);
            if needs_update {
                if data.height > 0 && data.width > 0 {
                    let intrinsic_ar = data.width as f32 / data.height as f32;
                    element.node.update_constraints(ctx, |c| {
                        if c.aspect_ratio == 0.0 {
                            c.aspect_ratio = intrinsic_ar;
                        }
                    });
                }
                ctx.images
                    .borrow_mut()
                    .insert(element.node, (data.clone(), self.fit));
                element.attached_image_id = Some(data.id);
                element.target_dim = target_dim;
                element.node.set_dirty(ctx);
            }
        } else if dim_increased || !ImageCache::global().is_loading_satisfying(&key) {
            let load_dim = target_dim.or(Some((1024, 1024)));
            let load_key = CacheKey {
                path: self.path.clone(),
                max_dim: load_dim,
            };
            let window = ctx.window();
            ImageCache::global().load_async_keyed(
                load_key,
                Some(move |_result| {
                    if let Some(win) = window {
                        win.request_redraw();
                    }
                }),
            );
        }
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        if element.attached_image_id.is_none() {
            ImageCache::global().cancel_load_path(&element.current_path);
        }
        ctx.images.borrow_mut().remove(&element.node);
        element.node.remove(ctx);
        ctx.destroy_node(element.node);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        element.node
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        _state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        if matches!(event, Event::Tick { .. }) {
            let target_dim = self.resolve_target_dim(ctx, element.node);
            let dim_increased = match (element.target_dim, target_dim) {
                (Some((ew, eh)), Some((tw, th))) => tw > ew || th > eh,
                (Some(_), None) => true,
                _ => false,
            };

            if element.attached_image_id.is_none() || dim_increased {
                let key = CacheKey {
                    path: element.current_path.clone(),
                    max_dim: target_dim,
                };
                let cached = ImageCache::global().get_keyed(&key);

                if let Some(data) = cached {
                    if data.height > 0 && data.width > 0 {
                        let intrinsic_ar = data.width as f32 / data.height as f32;
                        element.node.update_constraints(ctx, |c| {
                            if c.aspect_ratio == 0.0 {
                                c.aspect_ratio = intrinsic_ar;
                            }
                        });
                    }
                    ctx.images
                        .borrow_mut()
                        .insert(element.node, (data.clone(), self.fit));
                    element.attached_image_id = Some(data.id);
                    element.target_dim = target_dim;
                    element.node.set_dirty(ctx);
                    ctx.request_frame();
                } else if !ImageCache::global().is_loading_satisfying(&key) {
                    let load_dim = target_dim.or(Some((1024, 1024)));
                    let load_key = CacheKey {
                        path: element.current_path.clone(),
                        max_dim: load_dim,
                    };
                    let window = ctx.window();
                    ImageCache::global().load_async_keyed(
                        load_key,
                        Some(move |_result| {
                            if let Some(win) = window {
                                win.request_redraw();
                            }
                        }),
                    );
                }
            }
        }

        (EventResult::Ignored, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::ImageData;

    #[test]
    fn test_async_image_lifecycle() {
        let mut ctx = Context::new();
        let path = std::path::PathBuf::from("/tmp/test_mtk_sample_image.png");

        // Seed cache
        let dummy_data = ImageData::from_rgba8(10, 10, vec![255; 400]).unwrap();
        ImageCache::global().insert(path.clone(), dummy_data.clone());

        let widget: AsyncImage<()> = async_image(path.clone());
        let mut element = View::<()>::build(&widget, &mut ctx);

        assert_eq!(element.attached_image_id, Some(dummy_data.id));

        View::<()>::rebuild(&widget, &widget, &mut ctx, &mut element);
        View::<()>::teardown(&widget, &mut ctx, &mut element);
    }

    #[test]
    fn test_async_image_tick_resolution() {
        let mut ctx = Context::new();
        let path = std::path::PathBuf::from("/virtual/delayed_image.png");

        // Build before image is in cache
        let widget: AsyncImage<()> = async_image(path.clone());
        let mut element = View::<()>::build(&widget, &mut ctx);
        assert_eq!(element.attached_image_id, None);

        // Later, image finishes decoding into cache
        let dummy_data = ImageData::from_rgba8(4, 4, vec![100; 64]).unwrap();
        ImageCache::global().insert(path.clone(), dummy_data.clone());

        // Event::Tick arrives
        widget.handle_event(&mut element, &(), Event::Tick { dt: 0.016 }, &mut ctx);

        // Should now be attached immediately on first tick
        assert_eq!(element.attached_image_id, Some(dummy_data.id));
        assert!(ctx.images.borrow().contains_key(&element.node));

        View::<()>::teardown(&widget, &mut ctx, &mut element);
    }

    #[test]
    fn test_async_image_explicit_sizing() {
        let mut ctx = Context::new();
        let path = std::path::PathBuf::from("/virtual/sized_image.png");

        let widget: AsyncImage<()> = async_image(path.clone()).size(300, 200);
        let mut element = View::<()>::build(&widget, &mut ctx);

        assert_eq!(element.target_dim, Some((300, 200)));
        View::<()>::teardown(&widget, &mut ctx, &mut element);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn test_async_image_teardown_cancels_load() {
        let mut ctx = Context::new();
        // The decode blocks on the pipe, so the load is still pending when checked.
        let stalled = crate::image::cache::StalledImagePath::new("cancel_on_teardown");
        let path = stalled.path().to_path_buf();

        let widget: AsyncImage<()> = async_image(path.clone()).size(128, 128);
        let mut element = View::<()>::build(&widget, &mut ctx);

        // Should be queued in background
        assert!(ImageCache::global().is_loading_path(&path));

        // Teardown should cancel pending load
        View::<()>::teardown(&widget, &mut ctx, &mut element);
        assert!(!ImageCache::global().is_loading_path(&path));
    }

    #[test]
    fn test_async_image_auto_dim_is_bucketed() {
        let mut ctx = Context::new();
        let node = ctx.create_node();
        node.update_constraints(&mut ctx, |c| {
            c.width = crate::Size::px(180.0);
            c.height = crate::Size::px(180.0);
        });
        let auto_widget: AsyncImage<()> = async_image("/virtual/bucketed.png");
        assert_eq!(auto_widget.resolve_target_dim(&ctx, node), Some((256, 256)));

        node.update_constraints(&mut ctx, |c| {
            c.width = crate::Size::px(240.0);
            c.height = crate::Size::px(240.0);
        });
        assert_eq!(auto_widget.resolve_target_dim(&ctx, node), Some((256, 256)));

        let explicit_widget: AsyncImage<()> = async_image("/virtual/explicit.png").size(180, 180);
        assert_eq!(
            explicit_widget.resolve_target_dim(&ctx, node),
            Some((180, 180))
        );
    }
}
