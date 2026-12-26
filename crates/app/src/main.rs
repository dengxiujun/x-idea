mod diff_window;
mod file_icons;
mod git_log;
mod layout;
mod menus;
mod preview_tabs;
mod settings_flow;
mod theme;
mod workbench;

use gpui_kit::*;
use workbench::Workbench;

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            menus::register_handlers(cx);
            menus::install(cx, menus::MenuScope::Welcome);
            gpui_kit::open_window(workbench::welcome_window_options(cx), cx, |window, cx| {
                cx.new(|cx| Workbench::welcome(window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
