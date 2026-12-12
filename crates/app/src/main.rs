mod file_icons;
mod git_settings;
mod layout;
mod preview_tabs;
mod settings_flow;
mod theme;
mod workbench;

use gpui_kit::*;
use workbench::Workbench;

fn workbench_window_options(cx: &mut App) -> WindowOptions {
    let options = WindowOptions {
        // The welcome screen is a compact launcher; the workbench grows once a project opens.
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(900.), px(600.)),
            cx,
        ))),
        window_min_size: Some(size(px(720.), px(480.))),
        ..WindowOptions::default()
    };
    #[cfg(target_os = "windows")]
    {
        WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("X IDEA".into()),
                appears_transparent: true,
                ..TitlebarOptions::default()
            }),
            ..options
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        options
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(workbench_window_options(cx), cx, |window, cx| {
                cx.new(|cx| Workbench::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}
