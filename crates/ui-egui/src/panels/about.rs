//! Help ▸ About FilmCraft: clean offline About dialog without upstream developer/contributor ads.

use std::sync::LazyLock;

use craft::ui::contract::Bind;
use craft::ui::patterns::form_dialogs::{AboutColumn, AboutDialog, AboutInfo, AboutLayout, Credits};

use crate::FilmcraftApp;

/// Empty credits table: upstream contributor/developer & promotional data removed.
static NO_CREDITS: LazyLock<Credits> = LazyLock::new(Credits::default);

/// Draws the dialog while it is open; true while it stays open (OK, Enter, Escape and the close
/// box close it).
pub(crate) fn show(_app: &mut FilmcraftApp, ui: &mut egui::Ui) -> bool {
    let info = info();
    let mut open = true;
    let out = AboutDialog::new(&info, &NO_CREDITS)
        .layout(AboutLayout::Column)
        .column(AboutColumn::Start)
        .open_links(false)
        .opened(Bind::bound(&mut open))
        .show(ui);
    open && out.closed.is_none()
}

/// The name, version and license line shown in the About window.
pub(crate) fn info() -> AboutInfo {
    AboutInfo::new(
        crate::os_window::name(),
        tl!("A clean-room, pure-Rust non-linear video editor.").to_owned(),
        crate::os_window::display_version(),
    )
    .built_with(tl!("MIT OR Apache-2.0. Fonts: Inter, Noto Serif and JetBrains Mono (SIL OFL 1.1).").to_owned())
}

