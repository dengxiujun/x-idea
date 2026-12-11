# X IDEA

Rust + [gpui-kit](https://github.com/longbridge/gpui-kit) 桌面 IDE 原型。当前可启动工作台，并能**打开本地项目目录**：按需加载的文件树、可配置的隐藏/显示规则、跟随外部磁盘变化的刷新，以及明确标注的只读文件预览。尚不支持编辑文件、Git、构建或 Java 语义分析；这些模块目前只有规格文档。

## 开发

安装 Rust 1.100.1（`rust-toolchain.toml`）和本机的 C/C++ 链接工具；Windows 使用 MSVC Build Tools，Linux 需安装 GPUI 所需系统依赖（参见 [CI 配置](.github/workflows/rust.yml)）。

```sh
cargo run -p x-idea --locked
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
```

Windows、macOS 和 Linux 均由 [Rust CI](.github/workflows/rust.yml) 做编译检查。构建通过不等于已完成 GUI 实机启动验证。

## 设计

- [产品目标](goal-and-requirements.md)
- [系统架构](architecture.md)
- [工作区文件服务](crates/workspace/SPEC.md)
- [Java 语义引擎](crates/java-semantic/SPEC.md)
- [Git change list](crates/git-changelist/SPEC.md)
- [构建适配器](crates/build-adapter/SPEC.md)

Cargo workspace 目前包含 `crates/app`（工作台窗口）与 `crates/workspace`（项目目录、过滤规则、只读预览与磁盘监听）。其余目录在模块真正实现前保持为设计文档。
