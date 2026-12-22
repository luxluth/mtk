use super::*;

#[test]
fn test_pixel_buffer_operations() {
    let mut data = vec![0u32; 100]; // 10x10
    let frame_requested = Cell::new(false);
    let mut buf = PixelBuffer::new(10, 10, 1.0, &mut data, &frame_requested);

    assert_eq!(buf.logical_width(), 10.0);
    assert_eq!(buf.logical_height(), 10.0);
    assert_eq!(buf.logical_to_physical(2.0, 3.0), (2, 3));

    buf.set_pixel(2, 3, 0xFF112233);
    assert_eq!(buf.get_pixel(2, 3), Some(0xFF112233));
    assert_eq!(buf.get_pixel(0, 0), Some(0));
    assert_eq!(buf.get_pixel(10, 10), None);

    buf.fill(0xFFAAAAAA);
    assert_eq!(buf.get_pixel(0, 0), Some(0xFFAAAAAA));
    assert_eq!(buf.get_pixel(9, 9), Some(0xFFAAAAAA));

    buf.clear();
    assert_eq!(buf.get_pixel(5, 5), Some(0));

    buf.fill_rect(2, 2, 4, 4, 0xFFEEFF00);
    assert_eq!(buf.get_pixel(2, 2), Some(0xFFEEFF00));
    assert_eq!(buf.get_pixel(5, 5), Some(0xFFEEFF00));
    assert_eq!(buf.get_pixel(6, 6), Some(0));

    let src = [0xFF010203, 0xFF040506, 0xFF070809, 0xFF0A0B0C];
    buf.blit(&src, 2, 2, 0, 0);
    assert_eq!(buf.get_pixel(0, 0), Some(0xFF010203));
    assert_eq!(buf.get_pixel(1, 0), Some(0xFF040506));
    assert_eq!(buf.get_pixel(0, 1), Some(0xFF070809));
    assert_eq!(buf.get_pixel(1, 1), Some(0xFF0A0B0C));
}

#[test]
fn test_pixel_buffer_color_operations() {
    let mut data = vec![0u32; 100]; // 10x10
    let frame_requested = Cell::new(false);
    let mut buf = PixelBuffer::new(10, 10, 1.0, &mut data, &frame_requested);

    let red = Color::from_rgba8(255, 0, 0, 255);
    let blue = Color::from_rgba8(0, 0, 255, 255);
    let green = Color::from_rgba8(0, 255, 0, 255);

    buf.fill_with_color(red);
    assert_eq!(buf.get_pixel_by_color(0, 0), Some(red));
    assert_eq!(buf.get_pixel_by_color(9, 9), Some(red));

    buf.set_pixel_with_color(4, 5, blue);
    assert_eq!(buf.get_pixel_by_color(4, 5), Some(blue));
    assert_eq!(buf.get_pixel_by_color(4, 6), Some(red));

    buf.fill_rect_with_color(1, 1, 3, 3, green);
    assert_eq!(buf.get_pixel_by_color(1, 1), Some(green));
    assert_eq!(buf.get_pixel_by_color(3, 3), Some(green));
    assert_eq!(buf.get_pixel_by_color(4, 4), Some(red));

    let color_src = [blue, green, red, blue];
    buf.blit_colors(&color_src, 2, 2, 0, 0);
    assert_eq!(buf.get_pixel_by_color(0, 0), Some(blue));
    assert_eq!(buf.get_pixel_by_color(1, 0), Some(green));
    assert_eq!(buf.get_pixel_by_color(0, 1), Some(red));
    assert_eq!(buf.get_pixel_by_color(1, 1), Some(blue));

    // Test as_colors slice view
    let colors = buf.as_colors();
    assert_eq!(colors.len(), 100);
    assert_eq!(colors[0], blue);
}

#[test]
fn test_canvas_view_lifecycle() {
    let mut ctx = Context::new();
    let canvas_widget = pixel_canvas::<_, (), ()>(|buf: &mut PixelBuffer| {
        buf.fill_with_color(Color::green);
    });

    let element = canvas_widget.build(&mut ctx);
    assert!(ctx.canvases.borrow().contains_key(&element));

    canvas_widget.teardown(&mut ctx, &mut { element });
    assert!(!ctx.canvases.borrow().contains_key(&element));
}

/// A GPU painter that records its tint, and stands for its GPU objects
/// with the number of the build that made them.
#[derive(Clone)]
struct Tint {
    color: u32,
    gpu: u32,
}

impl WgpuPainter for Tint {
    fn paint(&mut self, _ctx: &mut PaintContext) {}

    fn update(&mut self, new: Self) {
        self.color = new.color;
    }
}

#[derive(Clone)]
struct Other;

impl WgpuPainter for Other {
    fn paint(&mut self, _ctx: &mut PaintContext) {}
}

fn live_tint(ctx: &Context, node: Node) -> Option<(u32, u32)> {
    let canvases = ctx.canvases.borrow();
    let CanvasPainterKind::Wgpu(p) = &canvases.get(&node)?.painter else {
        return None;
    };
    let p: &dyn Any = p.as_ref();
    p.downcast_ref::<Tint>().map(|t| (t.color, t.gpu))
}

/// A later view's painter reaches the live one through `update`, which
/// keeps its GPU objects; a painter of another type replaces it and is
/// initialized again. The premultiplied flag follows the view.
#[test]
fn test_wgpu_canvas_rebuild_updates_its_painter() {
    let mut ctx = Context::new();
    let first = wgpu_canvas::<_, (), ()>(Tint { color: 1, gpu: 1 });
    let mut node = first.build(&mut ctx);
    ctx.canvases
        .borrow_mut()
        .get_mut(&node)
        .unwrap()
        .initialized = true;
    assert!(!ctx.canvases.borrow()[&node].premultiplied);

    let second = wgpu_canvas::<_, (), ()>(Tint { color: 2, gpu: 2 }).premultiplied(true);
    second.rebuild(&first, &mut ctx, &mut node);
    assert_eq!(live_tint(&ctx, node), Some((2, 1)));
    assert!(ctx.canvases.borrow()[&node].initialized);
    assert!(ctx.canvases.borrow()[&node].premultiplied);

    let third = wgpu_canvas::<_, (), ()>(Other);
    third.rebuild(&second, &mut ctx, &mut node);
    assert_eq!(live_tint(&ctx, node), None);
    assert!(!ctx.canvases.borrow()[&node].initialized);
    assert!(!ctx.canvases.borrow()[&node].premultiplied);

    third.teardown(&mut ctx, &mut node);
}

/// A closure painter is replaced: its captures are the view's values.
/// Replacing drops the live closure's captures (build 1), where keeping
/// it would drop the new one's (build 2).
#[test]
fn test_wgpu_canvas_closure_painter_is_replaced() {
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Clone)]
    struct Guard(Rc<RefCell<Vec<u32>>>, u32);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.borrow_mut().push(self.1);
        }
    }

    let dropped = Rc::new(RefCell::new(Vec::new()));
    let painter = |build: u32| {
        let guard = Guard(dropped.clone(), build);
        move |_: &mut PaintContext| {
            let _ = &guard;
        }
    };
    let mut ctx = Context::new();
    let first = wgpu_canvas::<_, (), ()>(painter(1));
    let mut node = first.build(&mut ctx);
    let second = wgpu_canvas::<_, (), ()>(painter(2));
    dropped.borrow_mut().clear();
    second.rebuild(&first, &mut ctx, &mut node);
    assert_eq!(*dropped.borrow(), [1]);

    second.teardown(&mut ctx, &mut node);
}
