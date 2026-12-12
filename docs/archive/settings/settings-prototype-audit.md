# 设置功能半成品审计

> 已归档：本文件是阶段 A 的历史审计记录，仅供追溯。现行契约见 [`crates/workspace/SPEC.md`](../../../crates/workspace/SPEC.md)。
>
> 审计基线：`a1f2955 Implement the settings prototype`
>
> 审计依据：`architecture.md`、`crates/workspace/SPEC.md`、深浅设置设计稿和 [`settings-development-plan.md`](settings-development-plan.md)。

## 结论

半成品可作为技术探索参考，但不能作为正式功能继续直接扩展。入口、TOML 路径、glob 层级和后台保存已有部分可保留方向；配置原子性、Git 边界、规则语义、设置事务和整个设置页面均需返工。当前自动检查基线为：`cargo check --workspace` 通过但有未使用 `serde_json` 警告；`cargo test --workspace` 共 21 个测试，其中 workspace glob 测试 1 个失败。

## 架构边界决定

审计中已先行消解 durable spec 冲突：

- workspace 是项目文件的唯一直接访问模块，并允许读写 X IDEA 自有的 `.x-idea/settings.toml`。
- workspace 不得修改 `.git/info/exclude` 或其它 Git 元数据。
- Git 服务是 Git 元数据的唯一写入协调者。
- Git 项目保存项目设置时，应用必须先经 Git 服务确认 `.x-idea/` 已排除；成功后才允许 workspace 写项目 TOML。
- workspace API 保持同步、运行时无关；应用必须在后台执行器调用，并丢弃失效设置会话的陈旧结果。

## 保留

### 配置与规则

- `SettingsStore::for_x_idea` 采用平台配置目录下 `x-idea/settings.toml` 的方向。
- `ProjectSettingsStore::for_project` 采用项目根 `.x-idea/settings.toml` 的方向。
- 全局 `WorkspaceSettings`、`UiSettings` 和主题枚举的基本职责。
- 全局存储已有的唯一临时文件、刷盘、平台原子替换和损坏备份工具，可抽成两类 TOML 共用实现。
- glob 校验对否定、花括号、非独占 `**` 的拒绝方向。
- FilterEngine 的基础判定 → 全局规则 → 项目规则层级。
- 同作用域反向查找实现“最后匹配者胜出”的方向。
- `.git`、`.x-idea` 最终保护和大小写敏感 matcher 的方向。

### 应用与界面

- 顶栏窗口控制键左侧的设置齿轮位置。
- `Ctrl+Alt+S` 打开设置的方向。
- 居中遮罩、标题栏、关闭按钮和底部确定/取消/应用的基本骨架。
- 项目设置加载、项目重建和配置保存放入后台执行器的部分实现。
- 三种主题及即时预览方向。
- 打开设置时保留原值快照的思路。

## 返工

### 配置持久化

- 项目 TOML 增加版本字段及不支持版本的备份恢复。
- 全局和项目存储统一使用同一套跨平台原子写入；项目当前的固定临时文件和 `fs::rename` 不满足 Windows 重复保存。
- 非 UTF-8 TOML 也应备份并回退默认，不能直接阻止启动或打开项目。
- 精确清理旧 `data_local_dir()/x-idea/workspace-settings.json`，不迁移、不误删其它文件。
- 启动时异步加载全局配置；打开项目时异步加载项目配置。
- 删除未使用 `serde_json` 依赖和旧项目路径映射。

### glob 引擎

- 在任何拆分前拒绝原始输入中的反斜杠。
- 规则构建时预编译 glob matcher，避免每个节点和每条规则重复编译。
- 修正失败测试：`**/*.log` 应包含项目根 `root.log`。
- 补齐 `*.log` 根层、`**/*.log` 根层与深层、字符类、大小写、非法语法、目录后代、保护目录和作用域顺序测试。
- 实现确定字面祖先的露出，不递归探测广义 glob。

### 保存事务

- 分离已保存全局/项目配置、草稿、主题预览和保存状态。
- 应用成功后建立新的取消基线，而不是清空原始值。
- 确定必须等待所有必要保存成功后关闭；失败时窗口保持打开。
- 全局和项目分别显示 pending/success/error，只清除成功 dirty 状态。
- Git 项目按“exclude 成功 → 项目 TOML”顺序保存；exclude 失败时禁止项目 TOML。
- 关闭、Esc、遮罩退出和项目切换在 dirty 时统一二次确认。
- 保存结果绑定设置会话和项目上下文，过期结果不得更新 UI。

### 设置窗口与页面

- 齿轮先打开锚定菜单，再由“设置…”进入窗口；汉堡菜单保持独立。
- 模态主体改成左导航/右页面，而不是旧设置内容的单页纵向堆叠。
- 加入搜索、分组、高亮、面包屑和五个灰显未接入分类。
- 外观页面使用设计稿主题卡片和说明。
- 文件可见性页面展示内置与 `.gitignore` 只读来源、保护目录和优先级说明。
- 删除原生目录选择器及四个快捷规则按钮，改为动作选择 + glob 文本输入的行内表单。
- 支持规则排序、重复校验、相反动作并存及生效/覆盖状态。
- 无项目时项目规则明确禁用；全局规则不依赖已打开项目。
- 错误归属到具体字段或保存目标，不使用单个后写覆盖前写的 `settings_note`。

## 删除

- workspace 内直接运行 Git 并写 `.git/info/exclude` 的 `ensure_git_exclude` 逻辑及 `Command` 依赖。
- `WorkspaceSettings.projects`、`project`、`project_mut`、`set_project_rules` 等旧 JSON 项目映射。
- 当前设置页的四个“全局/项目 × 隐藏/显示”按钮和原生目录选择器流程。
- `upsert_rule` 按模式替换相反动作的行为。
- 用清空 `settings_original` 表示应用成功的状态处理。
- 与产品设置功能无关、误随原型提交的 `.idea/modules.xml`、`.idea/vcs.xml`、`.idea/x-idea.iml`；`.idea/.gitignore` 是否保留应由仓库统一的 JetBrains 配置策略决定。

## 自动检查基线

- `cargo check --workspace` → 通过；警告：`x-idea-workspace` 的 `serde_json` 依赖未使用。
- `cargo test --workspace` → 20 通过，1 失败。
- 失败：`glob_rules_are_root_anchored_ordered_and_project_scoped` 错误期待 `root.log` 可见；规范要求 `**/*.log` 匹配根层，因此测试预期应修正。

## 后续阶段映射

- 阶段 B 处理配置持久化、Git 协调接口和旧模型删除。
- 阶段 C 处理 glob 语义、预编译、祖先露出和规则测试。
- 阶段 D 处理草稿、部分成功、错误归属和异步生命周期。
- 阶段 E/F 完整替换旧设置页面。
- 阶段 G 清理误提交的个人 IDE 元数据并完成全量验证。
