//! The settings portal, which desktops answer on the session bus.

use futures_util::StreamExt;
use mtk::{
    Theme,
    ui::{ActionButton, ButtonLayout},
    windowing::{SystemEvent, SystemHandle},
};
use zbus::{OwnedVariant, proxy};

const THEME: (&str, &str) = ("org.freedesktop.appearance", "color-scheme");
// GNOME's, which other desktops answer too.
const BUTTONS: (&str, &str) = ("org.gnome.desktop.wm.preferences", "button-layout");

#[proxy(
    interface = "org.freedesktop.portal.Settings",
    default_service = "org.freedesktop.portal.Desktop",
    default_path = "/org/freedesktop/portal/desktop"
)]
trait Settings {
    fn read_one(&self, namespace: &str, key: &str) -> zbus::Result<OwnedVariant>;

    #[zbus(signal)]
    fn setting_changed(&self, namespace: &str, key: &str, value: OwnedVariant);
}

pub fn run(handle: &SystemHandle) -> Result<(), Box<dyn std::error::Error>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(watch(handle))?;
    Ok(())
}

async fn watch(handle: &SystemHandle) -> zbus::Result<()> {
    let conn = zbus::Connection::session().await?;
    let settings = SettingsProxy::new(&conn).await?;
    // Before they are read, for no change to be missed in between.
    let mut changes = settings.receive_setting_changed().await?;

    for (namespace, key) in [THEME, BUTTONS] {
        match settings.read_one(namespace, key).await {
            Ok(value) => {
                if let Some(event) = event(namespace, key, value)
                    && handle.send(event).is_err()
                {
                    return Ok(());
                }
            }
            Err(e) => log::info!("the desktop does not tell its {key}: {e}"),
        }
    }

    while let Some(change) = changes.next().await {
        let Ok(args) = change.args() else {
            continue;
        };
        if let Some(event) = event(args.namespace, args.key, args.value)
            && handle.send(event).is_err()
        {
            break;
        }
    }
    Ok(())
}

fn event(namespace: &str, key: &str, value: OwnedVariant) -> Option<SystemEvent> {
    match (namespace, key) {
        THEME => u32::try_from(value)
            .ok()
            .map(|scheme| SystemEvent::Theme(theme(scheme))),
        BUTTONS => String::try_from(value)
            .ok()
            .map(|layout| SystemEvent::ButtonLayout(button_layout(&layout))),
        _ => None,
    }
}

fn theme(scheme: u32) -> Option<Theme> {
    match scheme {
        1 => Some(Theme::Dark),
        2 => Some(Theme::Light),
        _ => None,
    }
}

/// Reads a layout such as `appmenu:minimize,maximize,close`: the left side,
/// then the right one. What is not a button of the window is left out.
fn button_layout(layout: &str) -> ButtonLayout {
    let side = |names: &str| {
        let mut buttons = Vec::new();
        for name in names.split(',') {
            let button = match name.trim() {
                "minimize" => ActionButton::Hide,
                "maximize" => ActionButton::Expand,
                "close" => ActionButton::Close,
                _ => continue,
            };
            if !buttons.contains(&button) {
                buttons.push(button);
            }
        }
        buttons
    };
    // As GTK has it, all are on the left without a colon.
    let (left, right) = layout.split_once(':').unwrap_or((layout, ""));
    ButtonLayout {
        left: side(left),
        right: side(right),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ActionButton::{Close, Expand, Hide};

    #[test]
    fn a_layout_has_the_buttons_of_each_side_in_order() {
        for (layout, left, right) in [
            (
                "appmenu:minimize,maximize,close",
                vec![],
                vec![Hide, Expand, Close],
            ),
            (
                "close,minimize,maximize:",
                vec![Close, Hide, Expand],
                vec![],
            ),
            ("icon,close : maximize,spacer", vec![Close], vec![Expand]),
            ("close,close:", vec![Close], vec![]),
            ("close", vec![Close], vec![]),
            (":", vec![], vec![]),
            ("", vec![], vec![]),
        ] {
            assert_eq!(
                button_layout(layout),
                ButtonLayout { left, right },
                "{layout:?}"
            );
        }
    }

    #[test]
    fn a_scheme_that_is_neither_is_no_preference() {
        assert_eq!(theme(1), Some(Theme::Dark));
        assert_eq!(theme(2), Some(Theme::Light));
        assert_eq!(theme(0), None);
        assert_eq!(theme(9), None);
    }
}
