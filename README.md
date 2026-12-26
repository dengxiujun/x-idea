# X IDEA

Rust + [gpui-kit](https://github.com/longbridge/gpui-kit) 桌面 IDE 原型。启动后先进入欢迎页，可从最近项目列表或目录选择器打开本地项目目录；进入工作台后能看到按需加载的文件树、可配置的隐藏/显示规则、跟随外部磁盘变化的刷新，以及可复用、可关闭的只读文件预览标签。

工作台提供跟随系统、浅色和深色主题（默认跟随系统）、可拖动调整并持久化的 Project/底部面板尺寸、IDEA 风格双击缩放（双击顶栏空白区放大/还原整窗、双击编辑器标签隐藏工具窗最大化代码区、双击底部工具窗标题栏最大化面板）、macOS 单行合并透明顶栏（原生红黄绿灯融入 40px 工具栏，与项目首字母徽章和分支同排），以及 Windows 自绘窗口三键；Linux 保留系统窗口装饰。左右两侧竖向工具窗口条贯通至状态栏上方，底部工具窗口夹在两条工具条之间；左侧工具栏下半段的 Build、Terminal、Problems、Git 入口可展开底部面板。Git 面板同时提供只读 **Local Changes** 与只读 **Log**：Local Changes 含左侧竖向操作图标栏、可拖拽调宽的真实 Git 状态分组列表（隐藏 `.DS_Store`，文件图标 + 状态色文件名）与右侧默认并排对比（Side-by-side）Diff；Log 含可折叠分支引用树、关键词/分支/作者/时间/路径过滤栏、分页彩色提交图、右侧上 Changed Files 压缩目录树与下 Commit Details（含异步 `In N branches`），点选历史变更文件可在主编辑区打开只读 `Repository Diff` 标签页，并支持一键在编辑器标签页与独立窗口间切换。未实现的构建、运行、搜索、AI 与 Java 语义入口保持禁用或明确说明。启动进入欢迎页，不自动恢复上次项目；最近项目按本机历史记录最近 20 个，可在欢迎页直接进入或移除。

尚不支持编辑文件、真实 Git 提交/远端写操作、构建或终端操作、Java 语义分析；这些功能目前只有设计或规格文档（Git 底层已提供只读元数据、状态、Diff 与 Log 服务）。

## 开发

安装 Rust 1.100.1（`rust-toolchain.toml`）和本机的 C/C++ 链接工具；Windows 使用 MSVC Build Tools，Linux 需安装 GPUI 所需系统依赖（参见 [CI 配置](.github/workflows/rust.yml)）。

```sh
cargo run -p x-idea --locked
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Windows、macOS 和 Linux 均由 [Rust CI](.github/workflows/rust.yml) 做编译检查。构建通过不等于已完成 GUI 实机启动验证。

macOS 上如需要应用菜单显示 `X IDEA`、并且不希望启动时拉起终端，请用打包脚本运行：

```sh
./scripts/bundle-macos.sh          # 或 ./scripts/bundle-macos.sh release
open "dist/X IDEA.app"
```

`cargo run` 直接运行裸二进制时，应用菜单标题取自进程名（显示 `x-idea`）。

## 设计

- [产品目标](goal-and-requirements.md)
- [系统架构](architecture.md)
- [工作区文件服务](crates/workspace/SPEC.md)
- [Git 仓库服务](crates/git/SPEC.md)
- [Java 语义引擎](crates/java-semantic/SPEC.md)
- [Git change list](crates/git-changelist/SPEC.md)
- [构建适配器](crates/build-adapter/SPEC.md)

Cargo workspace 目前包含 `crates/app`（工作台窗口）、`crates/workspace`（项目目录、过滤规则、只读预览与磁盘监听）与 `crates/git`（只读 Git 元数据、状态与 Diff，以及现有项目设置排除）。其余目录在模块真正实现前保持为设计文档。
