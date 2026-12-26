# X IDEA 应用图标 · 方案 10（已选定方向）

[打开评审页](review.html)。方案 10 的 IDE 工作台构图提供两套主题：

- [深色版](10-workbench-dark.svg)
- [浅色版](10-workbench-light.svg)

两版窗口形状、项目树、标签页、代码区和光标完全一致；只调整配色。旧版设计稿已删除，目录中仅保留本方案。

已基于方案 10 导出多分辨率程序图标并接入构建与界面：

- macOS 应用包图标：[AppIcon.icns](../../../crates/app/assets/AppIcon.icns)（含 16–1024px 全套 Retina 尺寸与 macOS 圆角留白，已由 [bundle-macos.sh](../../../scripts/bundle-macos.sh) 打包进 `X IDEA.app/Contents/Resources/AppIcon.icns` 并写入 `Info.plist` 的 `CFBundleIconFile`）。
- Windows / Linux 图标产物：[AppIcon.ico](../../../crates/app/assets/AppIcon.ico)（16–256px 6 档 PNG-in-ICO）与 [AppIcon.png](../../../crates/app/assets/AppIcon.png)（512px）。
- 欢迎页双主题图标：[icon-dark-128.png](../../../crates/app/assets/icon-dark-128.png) 与 [icon-light-128.png](../../../crates/app/assets/icon-light-128.png)，随深浅主题自动切换。
