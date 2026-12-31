<div align="center">
  <img src="https://raw.github.com/luxluth/mtk/master/assets/mtk-logo.png" alt="MTK Logo" width="200" />

# _Muse Toolkit_

</div>

MTK is a GUI toolkit for Rust. You describe the interface as a function of your state, and MTK keeps the real elements between frames and changes only what differs. It draws everything itself on the GPU.

> [!WARNING]
> _Still experimental and under active development. Not recommended for production use._

<div align="center">
  <a href="https://github.com/luxluth/orchestre">
    <img src="https://raw.github.com/luxluth/mtk/master/assets/orchestre.png" alt="Orchestre, a music player: the current song, its lyrics, a list of tracks and a visualizer" width="800" />
  </a>

_[Orchestre](https://github.com/luxluth/orchestre), a music player built with MTK_

</div>

## A first window

```rust,no_run
use mtk::ui::View;
use mtk::ui::widgets::{button, row, text};
use mtk::windowing::{Window, WindowAttributes};
use mtk::{AlignItems, JustifyContent, Size, Style, ViewStyleExt, clr};

#[derive(Clone)]
enum Msg {
    Add(i32),
}

fn update(count: &mut i32, msg: Msg) {
    match msg {
        Msg::Add(n) => *count += n,
    }
}

fn view(count: &i32) -> impl View<i32, Message = Msg> + use<> {
    row((
        button("-").on_click(Msg::Add(-1)),
        text(format!("{count}")),
        button("+").on_click(Msg::Add(1)),
    ))
    .style(
        Style::new()
            .bg_color(clr!(white))
            .width(Size::Fill)
            .height(Size::Fill)
            .align_items(AlignItems::Center)
            .justify_content(JustifyContent::Center)
            .gap(12.0),
    )
}

fn main() {
    Window::with(0, update, view).present_with(
        WindowAttributes::new()
            .with_title("Counter")
            .with_size((300, 120).into()),
    );
}
```

An event sends a message, `update` changes the state, and `view` runs again. MTK compares the new view with the previous one and updates the elements that changed.

## Installation

MTK moves faster than its releases on crates.io, so use the `master` branch:

```toml
[dependencies]
mtk-rs = { git = "https://github.com/luxluth/mtk.git", branch = "master" }
```

The package is called `mtk-rs`, and the library `mtk`. It needs Rust 1.96 or later.

## Working with state

### Reusing views with lenses

A text input edits a `String` and knows nothing about your app. A lens says which field it edits, and `adapt` turns what it sends into one of your messages:

```rust,no_run
use mtk::Lens;
use mtk::ui::widgets::{column, input_text, text_area};
use mtk::ui::{View, adapt};

#[derive(Lens)]
struct Profile {
    name: String,
    bio: String,
}

enum Msg {
    Name(String),
    Bio(String),
}

fn view(_: &Profile) -> impl View<Profile, Message = Msg> + use<> {
    column((
        adapt(input_text().placeholder("Name"), Profile::name, Msg::Name),
        adapt(text_area(), Profile::bio, Msg::Bio),
    ))
}
```

### Updating one part with signals

Some values change many times a second, such as the position in a song. Put them in a `Signal` and read them inside a `scope`: when the signal changes, only that scope runs again, not the whole `view`.

```rust,no_run
use mtk::ui::widgets::{column, text};
use mtk::ui::{Signal, View, scope};

struct Player {
    title: String,
    seconds: Signal<u32>,
}

fn view(player: &Player) -> impl View<Player, Message = ()> + use<> {
    let seconds = player.seconds.clone(); // the handle, not the value
    column((
        text(player.title.clone()),
        scope(move || {
            let s = seconds.get();
            text(format!("{}:{:02}", s / 60, s % 60))
        }),
    ))
}
```

A signal can be written from any thread. `derived` computes a value from other signals, and `#[derive(Observable)]` writes the getters and setters for you.

### Doing work outside of `update`

`update` can return a `Command`: a task to run on another thread, whose result comes back as a message, or an action such as copying text, moving the focus or closing the window.

```rust,no_run
use mtk::Command;

enum Msg {
    Open,
    Opened(String),
}

fn update(notes: &mut String, msg: Msg) -> Command<Msg> {
    match msg {
        Msg::Open => Command::perform_async(
            async { std::fs::read_to_string("notes.txt").unwrap_or_default() },
            Msg::Opened,
        ),
        Msg::Opened(content) => {
            *notes = content;
            Command::none()
        }
    }
}
```

## What's included

- **Widgets:** buttons, checkboxes, switches, radio groups, sliders, text inputs, dropdowns, modals, tooltips, progress bars, badges and more.
- **Layout:** flexbox and CSS grid, with `px`, `%`, `rem`, viewport units and `calc()`.
- **Text:** rich text with styled spans, font fallback, ligatures, complex scripts and input methods.
- **Styling:** gradients, shadows, rounded corners, 2D transforms, content blur and frosted glass.
- **Animation:** style transitions with curves or springs, enter and exit animations, page transitions, and elements that morph from one page to the next.
- **Large content:** virtual lists that only build the visible rows, and images loaded in the background.
- **Drawing it yourself:** canvases for your own pixels or your own `wgpu` pipelines.
- **Input:** clicks, drags, scrolling, keyboard shortcuts, focus and pen.
- **Windows:** your own title bar and window controls, with resizing and tiling.
- **Accessibility:** screen reader support through AccessKit, behind the `accessibility` feature.
- **Desktop:** the media keys and the system's panel for what plays, and on Linux the theme and title bar buttons the user has set, in the separate [`mtk-platform`](https://github.com/luxluth/mtk/tree/master/crates/mtk-platform) crate.

MTK prefers small pieces that combine well over a large set of finished widgets. The same pieces are public: you can write your own `View`, or work directly with the layout tree and the `Context` behind it.

### Not there yet

- An app has a single window.
- There is no screen reader support on Android.

## Platforms

MTK is developed on Linux and also runs on Android. The libraries it stands on support Windows and macOS too, but MTK gets little testing there.

## Examples

The gallery shows most of the widgets:

```bash
cargo run --release --example widget_gallery
```

A few of the others, all in [`crates/mtk/examples`](https://github.com/luxluth/mtk/tree/master/crates/mtk/examples):

| Example | What it shows |
|---|---|
| `todo_app` | a small complete app |
| `lenses` | splitting state between views |
| `multi_page_app` | pages and the transitions between them |
| `motion_demo`, `morph_demo` | animation |
| `virtual_list_demo` | long lists |
| `text_editor` | a small editor, to try with a lot of text |
| `canvas_wgpu_demo` | your own shader in a view |
| `csd_demo` | your own window frame |

## Documentation and tools

- **API documentation:** `cargo doc -p mtk-rs --no-deps --open`
- **Layout inspector:** turn on the `debugger` feature and call `window.enable_terminal_debugger()` to browse the element tree in your terminal, with the line of code each element comes from. Press `p` to select an element by clicking it in the window, `e` to try other styles on it while the app runs (and copy them as code), and `Tab` for the performance view: a graph of the last frames, where their time went, and what caused each rebuild.
- **Frame times:** run your app with `MTK_FRAME_STATS=1` to print slow frames and where their time went.

## Built on

- [wgpu](https://wgpu.rs/) for graphics
- [taffy](https://github.com/DioxusLabs/taffy) for the flexbox and grid algorithms
- [Parley](https://github.com/linebender/parley) and [Swash](https://github.com/dfrg/swash) for text
- [winit](https://github.com/rust-windowing/winit) for windows and input
- [resvg](https://github.com/linebender/resvg) and [zune-image](https://github.com/etemesi254/zune-image) for images
- [AccessKit](https://github.com/AccessKit/accesskit) for accessibility
- [Ratatui](https://github.com/ratatui/ratatui) for the inspector

MTK is inspired by [Xilem](https://github.com/linebender/xilem), and borrows from its way of describing views and adapting state.

## License

[MPL-2.0](https://github.com/luxluth/mtk/blob/master/LICENSE)
