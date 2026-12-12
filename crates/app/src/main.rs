mod file_icons;
mod preview_tabs;
mod theme;
mod workbench;

use gpui_kit::*;
use workbench::Workbench;

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| Workbench::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}
