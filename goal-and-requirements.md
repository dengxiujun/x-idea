---
id: x-idea-goal
type: goal-and-requirements
status: active
title: Rust IDEA 风格 IDE：目标与需求
---

# Rust IDEA 风格 IDE

以 Rust 和 gpui-kit 实现、面向 Java 开发的轻量可控桌面 IDE。

## Overview

独立于 IntelliJ Platform 的桌面 IDE，参照 [IntelliJ IDEA Community](https://github.com/JetBrains/intellij-community) 的布局、交互与快捷键，使用自制或获授权的图标与自有名称。面向 Windows、macOS 和 Linux；目标是承担日常 Java 项目开发，同时保留常见文件格式的查看、编辑、语法高亮与跳转。插件采用本 IDE 自己的接口，不承诺直接运行现有 IntelliJ 插件。

## Problem Statement

现有 IDEA 集成了用户不需要的功能；用户希望在保有熟悉操作方式和 Java 开发能力的同时，减少复杂度、内存占用和运行卡顿。

## Target Users

以 Maven 或 Gradle 管理项目、希望用 IDEA 风格工作流完成日常开发的 Java 开发者。

## Jobs to Be Done

当我打开现有 Java 仓库时，我希望在一个熟悉而流畅的工作环境中查看、编辑和跳转源码，提交 Git 修改并执行构建，以免在多个工具之间切换。

## Key User Story

开发者在 Windows、macOS 或 Linux 上打开 Maven/Gradle 项目，浏览和修改 Java 文件、跳转定义、查看 Git 差异并提交更改，然后运行构建。产品愿景是承担完整的日常 Java 开发；此场景只界定最小有用闭环，不表示补全、复杂重构或调试已经具备。

## Goals

- 在 Maven 与 Gradle 项目中完成上述编辑—提交—构建闭环。
- 在保持熟悉 IDEA 操作方式的前提下，显著减少空闲内存占用并维持流畅交互。

## Success Conditions

- Maven 与 Gradle 项目均能完成关键用户故事；验证项目分别为 `unireset-java`（Maven）和 `bzycxs-web-ls`（Gradle）。项目路径为用户本机测试输入，不是产品运行依赖。
- 同一机器、同一项目、相同测量口径下，项目就绪后的空闲驻留内存不超过 IntelliJ IDEA 的 50%；统计 IDE 主进程及其为该项目启动或持有的语言分析、插件与构建守护进程。编辑与导航交互无明显卡顿。启动速度与操作延迟的具体数值尚未确定。
- 一个文件的不同改动块可归入不同 change list；提交指定列表时，其他列表的改动不会进入该次提交。

## Non-Goals

- 核心产品不内置 AI、Kubernetes、Docker、HTTP Client、FTP/SFTP、数据库表格或 WSL 集成；这不限制第三方插件自行提供相关能力。
- 不直接运行 IntelliJ Platform 插件，也不复用 IDEA 品牌标识或未经授权的图标资源。

## Capabilities

- 打开现有 Maven、Gradle Java 项目，浏览项目文件树（按目录展开、可配置隐藏/显示规则、跟随外部磁盘变化）并以只读方式预览文本文件；随后可查看、编辑和构建；提供 Java 定义、引用、实现、类型及调用层级等 IDEA 风格导航，以及项目文件与符号搜索。
- 查看、编辑和高亮 Java、Maven/Gradle 构建脚本、XML、JSON、YAML、Markdown、properties、纯文本、HTML、CSS、JavaScript 与 TypeScript；按语言分别开关高亮，允许通过扩展增加语言支持。
- 提供 IDEA 风格的 Git 图形工作流，包括状态、差异、日志、分支、同步、冲突处理、变基、cherry-pick 等操作；支持多个 change list、按改动块归组和仅提交所选列表。
- 提供 IDEA 风格默认快捷键；允许导入 IDEA 导出的自定义快捷键设置，对无法映射的动作给出明确反馈。
- 安装、启用和禁用本 IDE 的原生插件；插件可以贡献命令/菜单、编辑器语言能力、工具窗口以及项目/构建能力。

## Non-Functional Requirements

- Windows、macOS 和 Linux 均为目标桌面平台；操作应保持流畅，空闲内存遵守上述对照验收条件。
- 界面布局与交互尽量接近 IntelliJ IDEA，但使用自有名称及自制或获授权图标。

## Technology

| Aspect | Choice | Rationale |
| --- | --- | --- |
| 桌面实现 | Rust + gpui-kit | 用户指定的跨平台桌面技术方向。 |
| 参照产品 | IntelliJ IDEA Community | 对齐熟悉的 Java 开发工作流及界面习惯，而非继承其运行平台。 |
| 插件生态 | 本 IDE 的原生接口 | 保持独立架构，不承诺 IntelliJ 插件二进制兼容。 |

## Alternatives Considered

- [Zed](https://github.com/zed-industries/zed)：高性能 Rust 编辑器，可扩展语言支持；但不是以完整 IDEA 风格的 Java 项目与 Git change list 工作流为目标。
- [Lapce](https://github.com/lapce/lapce)：Rust 编辑器及插件生态；其产品定位同样不同于此处要求的 IDEA 风格 Java IDE。
