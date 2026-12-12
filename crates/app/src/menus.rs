use gpui_kit::*;

actions!(
    x_idea_menu,
    [
        OpenProject,
        CloseProject,
        OpenSettings,
        ToggleFullscreen,
        MinimizeWindow,
        HideApp,
        QuitApp
    ]
);

use crate::workbench::{MenuCommand, Workbench};

/// Which window the menu bar currently describes. The launcher keeps a minimal menu (the
/// application menu, File and Help); the workbench exposes the full command set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuScope {
    Welcome,
    Workbench,
}

/// Installs the menu bar and its key equivalents. The menu is application-wide, so it is
/// reinstalled whenever the active window switches between the launcher and the workbench.
pub fn install(cx: &mut App, scope: MenuScope) {
    #[cfg(target_os = "macos")]
    {
        cx.bind_keys([
            KeyBinding::new("cmd-q", QuitApp, None),
            KeyBinding::new("cmd-h", HideApp, None),
            KeyBinding::new("cmd-m", MinimizeWindow, None),
            KeyBinding::new("cmd-o", OpenProject, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
            KeyBinding::new("ctrl-cmd-f", ToggleFullscreen, None),
        ]);
        cx.set_menus(menus(scope));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (cx, scope);
    }
}

/// Registers the application-wide handlers the menu items dispatch to. Called once at startup.
pub fn register_handlers(cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        cx.on_action(|_: &OpenProject, cx: &mut App| {
            Workbench::dispatch_menu(cx, MenuCommand::OpenProject)
        });
        cx.on_action(|_: &CloseProject, cx: &mut App| {
            Workbench::dispatch_menu(cx, MenuCommand::CloseProject)
        });
        cx.on_action(|_: &OpenSettings, cx: &mut App| {
            Workbench::dispatch_menu(cx, MenuCommand::OpenSettings)
        });
        cx.on_action(|_: &ToggleFullscreen, cx: &mut App| {
            Workbench::dispatch_menu(cx, MenuCommand::ToggleFullscreen)
        });
        cx.on_action(|_: &MinimizeWindow, cx: &mut App| {
            Workbench::dispatch_menu(cx, MenuCommand::Minimize)
        });
        cx.on_action(|_: &HideApp, cx: &mut App| Workbench::dispatch_menu(cx, MenuCommand::Hide));
        cx.on_action(|_: &QuitApp, cx: &mut App| Workbench::dispatch_menu(cx, MenuCommand::Quit));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = cx;
    }
}

#[cfg(target_os = "macos")]
fn menus(scope: MenuScope) -> Vec<Menu> {
    let app_menu = Menu::new("X IDEA").items([
        MenuItem::action("设置…", OpenSettings),
        MenuItem::separator(),
        MenuItem::os_submenu("服务", SystemMenuType::Services),
        MenuItem::separator(),
        MenuItem::action("隐藏 X IDEA", HideApp),
        MenuItem::action("退出 X IDEA", QuitApp),
    ]);
    let file_menu = Menu::new("文件").items([
        MenuItem::action("打开项目…", OpenProject),
        MenuItem::action("关闭项目", CloseProject).disabled(scope == MenuScope::Welcome),
    ]);
    let help_menu = Menu::new("帮助").items([placeholder("尚未提供")]);

    if scope == MenuScope::Welcome {
        // The launcher only opens projects, so it exposes no editing or view commands.
        return vec![app_menu, file_menu, help_menu];
    }

    vec![
        app_menu,
        file_menu,
        Menu::new("编辑").items([
            placeholder("撤销"),
            placeholder("重做"),
            MenuItem::separator(),
            placeholder("剪切"),
            placeholder("复制"),
            placeholder("粘贴"),
            placeholder("全选"),
        ]),
        Menu::new("视图").items([MenuItem::action("进入/退出全屏", ToggleFullscreen)]),
        Menu::new("导航").items([placeholder("尚未提供")]),
        Menu::new("代码").items([placeholder("尚未提供")]),
        Menu::new("运行").items([placeholder("尚未提供")]),
        Menu::new("工具").items([placeholder("尚未提供")]),
        Menu::new("Git").items([placeholder("尚未提供")]),
        Menu::new("窗口").items([MenuItem::action("最小化", MinimizeWindow)]),
    ]
}

/// A command the application does not provide yet: visible, but never pretends to work.
#[cfg(target_os = "macos")]
fn placeholder(name: &'static str) -> MenuItem {
    MenuItem::action(name, NoAction).disabled(true)
}
