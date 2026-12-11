mod workbench;

use gpui_kit::*;
use workbench::Workbench;

fn main() {
    gpui_kit::application().run(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(Workbench::new))
            .detach_and_log_err(cx);
    });
}
