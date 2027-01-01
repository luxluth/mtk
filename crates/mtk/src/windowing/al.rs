mod attributes;
mod debug;
mod dispatch;
mod events;
mod frame;
mod scroll;
#[cfg(any(target_os = "windows", test))]
mod snap;

pub use attributes::{WindowAttributes, WindowDimension};

use std::{sync::Arc, time::Instant};

use winit::{
    event_loop::{ControlFlow, EventLoop, EventLoopProxy},
    window::Window as WinitWindow,
};

use crate::{
    Context, Node, TextStyle,
    command::{Command, IntoCommand},
    ui::{ButtonLayout, Theme, View},
    windowing::renderer::Renderer,
};

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};

/// A thread-safe, cloneable handle to dispatch messages to the UI event loop from background threads.
pub struct WindowHandle<Msg: 'static + Send> {
    tx: Sender<Msg>,
    proxy: Arc<Mutex<Option<EventLoopProxy>>>,
}

impl<Msg: 'static + Send> Clone for WindowHandle<Msg> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            proxy: self.proxy.clone(),
        }
    }
}

impl<Msg: 'static + Send> WindowHandle<Msg> {
    /// Sends a message from any thread to the UI event loop, triggering `update` and view diffing.
    pub fn send(&self, msg: Msg) -> Result<(), Msg> {
        self.tx.send(msg).map_err(|e| e.0)?;
        wake_up(&self.proxy);
        Ok(())
    }
}

/// What the desktop is set to. See [`SystemHandle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemEvent {
    /// The theme the user prefers, or `None` without a preference. Views hear
    /// of it with [`on_theme_changed`](crate::ui::ViewEventExt::on_theme_changed).
    Theme(Option<Theme>),
    /// Where title bars have their buttons. Those of
    /// [`system_buttons`](crate::ui::ActionButtons::system_buttons) follow it.
    ButtonLayout(ButtonLayout),
}

/// Tells a window, from any thread, what the desktop is set to.
///
/// MTK knows by itself what the windowing system tells it: the theme on
/// Windows and macOS, and nothing on Linux. The `mtk-platform` crate finds the
/// rest there, and tells it through this handle, as anything else may.
#[derive(Clone)]
pub struct SystemHandle {
    tx: Sender<SystemEvent>,
    proxy: Arc<Mutex<Option<EventLoopProxy>>>,
}

impl SystemHandle {
    /// Fails once the window is gone.
    pub fn send(&self, event: SystemEvent) -> Result<(), SystemEvent> {
        self.tx.send(event).map_err(|e| e.0)?;
        wake_up(&self.proxy);
        Ok(())
    }
}

fn wake_up(proxy: &Mutex<Option<EventLoopProxy>>) {
    if let Ok(guard) = proxy.lock()
        && let Some(proxy) = guard.as_ref()
    {
        proxy.wake_up();
    }
}

pub struct Window<S, V>
where
    V: View<S>,
    V::Message: 'static + Send,
{
    msg_tx: Sender<V::Message>,
    msg_rx: Receiver<V::Message>,
    system_tx: Sender<SystemEvent>,
    system_rx: Receiver<SystemEvent>,
    event_proxy: Arc<Mutex<Option<EventLoopProxy>>>,
    renderer: Option<Renderer>,

    window: Option<Arc<dyn WinitWindow>>,
    context: Context,
    state: S,

    app_view_fn: Box<dyn FnMut(&S) -> V>,
    update_fn: Box<dyn FnMut(&mut S, V::Message) -> Command<V::Message>>,

    // Boxed: a view's type, and its element's, are as large as the whole
    // tree. Inline, they make the window as large, and a debug build copies
    // it on every move (`present`, `run_app`) until the main thread's stack
    // overflows.
    view: Box<V>,
    element: Box<V::Element>,
    attr: WindowAttributes,
    cursor_pos: (f32, f32),
    last_frame_time: Instant,
    force_redraw: bool,
    frame_stats: super::frame_stats::FrameStats,
    scroll: scroll::ScrollState,

    debug: Option<debug::DebugLink>,
    /// The nodes under the pointer (topmost first), empty while it is
    /// outside the window: what the pointer's shape is resolved against.
    pointer_hits: Vec<Node>,
    /// Whether the pointer left the window. It still moves out there while a
    /// button holds it.
    pointer_outside: bool,

    #[cfg(feature = "accessibility")]
    a11y_adapter: Option<crate::accessibility::adapter::A11yAdapter>,
    #[cfg(feature = "accessibility")]
    a11y_tx: Sender<crate::accessibility::adapter::A11yEvent>,
    #[cfg(feature = "accessibility")]
    a11y_rx: Receiver<crate::accessibility::adapter::A11yEvent>,
}

impl<S: 'static, V: 'static> Window<S, V>
where
    V: View<S>,
    V::Message: 'static + Send,
{
    pub fn with<U, F, C>(state: S, mut update_fn: U, mut view_fn: F) -> Self
    where
        U: FnMut(&mut S, V::Message) -> C + 'static,
        C: IntoCommand<V::Message>,
        F: FnMut(&S) -> V + 'static,
    {
        let (msg_tx, msg_rx) = channel();
        let (system_tx, system_rx) = channel();
        let event_proxy = Arc::new(Mutex::new(None));

        #[cfg(feature = "accessibility")]
        let (a11y_tx, a11y_rx) = channel();

        let mut ctx = Context::new();

        // Pay the font system's one-off costs off the main thread while the
        // window and GPU start up: the first text measured scans system fonts,
        // and the first character missing from the default font (a symbol like
        // "✕" or "▾") builds the fallback index, ~30 ms in all. Without this,
        // that lands mid-animation the first time such text appears. The
        // thread holds the text context's lock, so a layout that starts sooner
        // just waits for it.
        {
            let text_context = ctx.text_context.clone();
            std::thread::spawn(move || {
                crate::text::measure_text(
                    None,
                    "Aa \u{2715}",
                    &TextStyle::default(),
                    f32::INFINITY,
                    f32::INFINITY,
                    &text_context,
                    &[],
                );
            });
        }

        let view = view_fn(&state);
        let element = view.build(&mut ctx);

        let root_node = view.get_node(&element);
        ctx.root_attach(root_node);

        ctx.set_text_sizing_func(move |ctx, node, text, userdata, avail_w, avail_h| {
            let default_style = TextStyle::default();
            let (style, spans): (_, crate::text::SpansRef) = if let Some(info) =
                userdata.and_then(|u| u.downcast_ref::<crate::TextRenderInfo>())
            {
                (&info.style, (&info.spans).into())
            } else if let Some(style) = userdata.and_then(|u| u.downcast_ref::<TextStyle>()) {
                (style, (&[]).into())
            } else {
                (&default_style, (&[]).into())
            };

            let text_ctx = ctx.text_context.clone();
            crate::text::measure_text(Some(node), text, style, avail_w, avail_h, &text_ctx, spans)
        });

        Self {
            msg_tx,
            msg_rx,
            system_tx,
            system_rx,
            event_proxy,
            renderer: None,
            window: None,
            context: ctx,
            state,
            app_view_fn: Box::new(view_fn),
            update_fn: Box::new(move |s, msg| update_fn(s, msg).into_command()),
            view: Box::new(view),
            attr: WindowAttributes::default(),
            element: Box::new(element),
            cursor_pos: (0.0, 0.0),
            last_frame_time: Instant::now(),
            force_redraw: true,
            frame_stats: super::frame_stats::FrameStats::from_env(),
            scroll: Default::default(),
            debug: None,
            pointer_hits: Vec::new(),
            pointer_outside: false,

            #[cfg(feature = "accessibility")]
            a11y_adapter: None,
            #[cfg(feature = "accessibility")]
            a11y_tx,
            #[cfg(feature = "accessibility")]
            a11y_rx,
        }
    }

    /// Returns a thread-safe [`WindowHandle`] that can be cloned and moved to background threads to dispatch messages.
    pub fn handle(&self) -> WindowHandle<V::Message> {
        WindowHandle {
            tx: self.msg_tx.clone(),
            proxy: self.event_proxy.clone(),
        }
    }

    /// Returns a [`SystemHandle`], to tell this window what the desktop is set to.
    pub fn system_handle(&self) -> SystemHandle {
        SystemHandle {
            tx: self.system_tx.clone(),
            proxy: self.event_proxy.clone(),
        }
    }

    /// Executes a [`Command`] synchronously and/or asynchronously against this window.
    pub fn execute_command(&mut self, cmd: Command<V::Message>) {
        if cmd.is_empty() {
            return;
        }
        let (sync_actions, async_actions) = cmd.into_actions();
        for action in sync_actions {
            if let Some(msg) = action(&mut self.context) {
                let _ = self.msg_tx.send(msg);
            }
        }
        if !async_actions.is_empty() {
            let handle = self.handle();
            for action in async_actions {
                action(handle.clone());
            }
        }
    }

    /// Spawns the interactive Ratatui TUI Layout Debugger in the terminal.
    pub fn enable_terminal_debugger(&mut self) -> &mut Self {
        let proxy = self.event_proxy.clone();
        let debugger = crate::debugger::TerminalDebugger::spawn(move || {
            wake_up(&proxy);
        });
        self.debug = Some(debug::DebugLink::new(debugger));
        self
    }

    /// Registers raw font bytes (e.g. from `include_bytes!(...)`) into the window's text context.
    ///
    /// The bytes are not copied: embedded fonts are read from the binary.
    pub fn with_font_bytes(mut self, data: impl AsRef<[u8]> + Send + Sync + 'static) -> Self {
        self.context.register_fonts(data);
        self
    }

    /// Loads and registers a font file from disk into the window's text context.
    pub fn with_font_file(mut self, path: impl AsRef<std::path::Path>) -> std::io::Result<Self> {
        self.context.register_font_file(path)?;
        Ok(self)
    }

    pub fn present_with_event_loop(self, event_loop: EventLoop) {
        if let Ok(mut guard) = self.event_proxy.lock() {
            *guard = Some(event_loop.create_proxy());
        }
        event_loop.set_control_flow(ControlFlow::Wait);
        event_loop.run_app(Box::new(self)).unwrap();
    }

    pub fn present(self) {
        let event_loop = EventLoop::new().unwrap();
        self.present_with_event_loop(event_loop);
    }

    pub fn present_with(mut self, attr: WindowAttributes) {
        self.attr = attr;
        self.present();
    }

    #[cfg(target_os = "android")]
    pub fn present_android(self, app: winit::platform::android::activity::AndroidApp) {
        use winit::platform::android::EventLoopBuilderExtAndroid;

        let mut builder = EventLoop::builder();
        builder.with_android_app(app);
        let event_loop = builder.build().expect("Failed to build Android EventLoop");
        self.present_with_event_loop(event_loop);
    }

    #[cfg(target_os = "android")]
    pub fn present_with_android(
        mut self,
        app: winit::platform::android::activity::AndroidApp,
        attr: WindowAttributes,
    ) {
        self.attr = attr;
        self.present_android(app);
    }
}

#[cfg(test)]
mod tests;
