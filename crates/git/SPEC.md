---
id: git-service
type: module-design
title: Git 仓库服务
status: active
parent: x-idea-architecture
references: [x-idea-goal]
tags: [git, repository, background-service]
---

# Git 仓库服务

## Responsibility

**部分已实现。** `x-idea-git` 当前以后台调用的同步 API 发现项目所属 worktree，读取 HEAD、引用及 index 内容指纹，并提供只读的 Local Changes 状态与单文件 Diff；工作台分支查询、只读 Local Changes 面板和现有项目设置 `.git/info/exclude` 排除操作已迁入该服务。当前没有仓库会话、文件监听、提交历史或通用写入协调器。目标边界是由服务统一管理仓库会话和版本化快照，并串行协调未来提交、分支、同步等写操作；工作区服务、UI、插件及构建适配器不得绕过服务直接读写 Git 元数据。

首批 Git 工具窗口功能是只读的 Local Changes 与 Log；服务接管现有 `.git/info/exclude` 写入路径不代表开放新的 Git 写入操作。change list 归属和隔离提交由 `git-changelist` 在本服务的写入协调器内实现。远端同步、分支写操作、合并、变基和冲突解决尚未纳入首批界面功能，但后续必须复用同一仓库会话、快照和写入锁。

## Repository identity and lifecycle

打开项目时从项目根向上发现 worktree，并解析其 common Git directory、worktree Git directory、当前符号引用和对象格式。仓库身份由规范化的 common directory 与 worktree identity 共同确定：同一仓库的多个 worktree 共享对象和 refs，但拥有独立的 HEAD、index 与工作树状态。

非 Git 项目返回明确的 `NotRepository`，UI 显示空状态而非虚构分支。关闭项目时取消该工作区的查询与文件监听；共享仓库仍被其他工作区使用时不能终止其会话。仓库目录消失、权限改变或 worktree 被外部删除时，旧快照立即标为过期并报告原因。

## Read model

当前完整元数据快照携带 `RepositorySnapshotId`，绑定 worktree identity、HEAD 对象与符号引用、index 内容指纹、引用集合与本次读取代次；还不包含工作树文件观察代次。供工作台顶栏定期刷新的轻量 `current_head` 只双读 HEAD 并返回当前分支/游离/未提交状态，不扫描 refs 或 index，也不用于拼接状态、diff 等版本化结果。只读状态（`StatusSnapshot`）与 Diff（`DiffSnapshot`）各自绑定已验证的元数据快照，并额外校验本次状态/Diff 涉及路径的内容版本；这不是整仓库工作树原子一致证明。工作树观察代次用于主动失效而非一致性证明：监听可能漏报或延迟；状态与 diff 必须另行校验所读取路径的内容版本，不能只比较文件时间戳。身份不等于长期有效的“整仓库原子快照”，UI 只能组合已证实属于同一有效读取代次的结果；过期的选择、diff 或提交详情必须丢弃并重新请求。

### Consistent read and invalidation

当前完整元数据读取在请求内两次采集 HEAD、refs 和 index 内容指纹，不一致时有界重试；单次请求读取代次唯一，不能作为工作树内容的证明。工作台的 HEAD 轻量查询同样双读校验；应用约每 2 秒在后台检查分支，只在显示值变化时刷新，重新激活窗口时也复查。轮询绑定已打开项目生命周期：打开另一个项目的请求尚未成功时不停止原项目刷新，完成替换或关闭后旧查询结果不得覆盖新项目。已实现的只读状态在每次尝试内做两次 `git status`，比对两次状态、条目的工作树内容指纹及起止元数据，一致才发布 `StatusSnapshot`；单文件 Diff 比对请求路径的内容指纹与起止元数据，一致才发布 `DiffSnapshot`。关键输入改变时有界重试，仍变化返回 `StaleSnapshot`，不发布半旧半新的结果。工作树版本仅按本次请求实际读取/报告的路径核验，不为得到快照 ID 而递归读取整个仓库；目录不遍历，校验不充分时不得将结果标为一致。未来 Log 引用历史分页游标绑定查询参数、引用集合与起点和快照代次；refs 变化时丢弃游标并从第一页重新请求，不把新旧页拼接成一张图。外部 Git 不经过服务写锁，因此监听仅提示失效；显式刷新、使用缓存前及提交前均需重新核对相关输入。应用关闭工作区或替换项目后丢弃旧结果；服务级跨请求取消仍未实现。

### Status and local changes

状态模型必须区分：

- HEAD 到 index 的外部暂存差异；
- index 到工作树的未暂存差异；
- 未跟踪文件；
- 冲突与多阶段 index 条目；
- 重命名、复制、类型变化、文件模式变化、二进制和子模块；
- 被忽略文件（默认不进入 Local Changes，显式请求时另行读取）。

同一路径可同时含已暂存与未暂存内容，UI 必须分别表达，不得把 Git index 隐式归入 change list。当前只读面板尚未接入 change list 归属，临时按真实 Git 状态分组为“工作树改动 / 外部已暂存 / 未跟踪 / 冲突”，不把未暂存改动冒称为 Default Changelist。状态刷新由工作台项目监听、面板打开时的后台轮询和手动刷新触发；每次对外发布的是经校验的快照。未跟踪目录保持 Git 返回的目录条目，不递归展开整个项目。

### Diff

已实现的只读 Diff 按路径与明确基线请求，支持 HEAD↔index、index↔worktree 和 HEAD↔worktree；文本 diff 返回稳定的行与 hunk 标识、上下文和换行信息，二进制、子模块、冲突、目录以及仅模式变化返回结构化说明，不伪造文本差异。未跟踪文本文件按空内容基线生成真实新增 Diff；超过合成上限时返回截断。改动块范围选择、临时/全局忽略与更细的资源预算仍由后续阶段决定。

读取 diff 不改写 index 或工作树。达到服务输出上限的 Diff 返回可解释的不可显示状态；仅跟踪路径内容与元数据一致性，不承诺未读取路径同时稳定。应用丢弃过期请求的结果，但服务级取消尚未实现。

### References and log

引用模型区分当前 HEAD、本地分支、远端跟踪分支、标签及 detached HEAD。Log 查询支持引用范围、文本/作者/日期/路径过滤、分页游标和拓扑顺序；提交记录至少包含对象 ID、父提交、主题、作者、提交者时间与指向该提交的 refs。提交详情和 changed files 按需加载，不为初始列表预取每个提交的完整 diff。

提交图 lane 在稳定排序的查询结果上计算；分页追加不得重排已经展示的提交。浅克隆、缺失对象和损坏引用必须返回结构化错误，不能用不完整历史冒充完整结果。

## Execution boundary

Git 发现、状态、diff、对象读取、日志遍历、钩子和所有写操作都在后台执行器中运行；UI 渲染线程只提交请求和消费结果。外部 `git` 可作为经过能力检查的后端，但命令、环境、工作目录、编码、超时、取消和输出上限由服务封装，UI 不拼接 shell 字符串。已实现的元数据读取为子进程设置超时和输出预算，持续排空 stdout，避免输出管道填满时阻塞等待；跨请求取消仍待仓库会话接入。后端能力差异通过显式 capability 暴露，不通过猜测版本隐藏失败。

每个仓库的写操作串行化；只读查询可并发，但在写入开始和结束时按快照规则失效。读取不能持有阻塞外部 Git 的长期锁。写操作遵守 Git 原生锁并检测 IDE 外的并发变化，冲突时停止并要求刷新。

## UI contract

Git 工具窗口由应用层渲染，服务只提供数据、能力与命令结果：

- **Local Changes**：只读首版使用真实状态分组（工作树改动 / 外部暂存 / 未跟踪 / 冲突），选择项后按快照加载 diff；风险与非文本状态明确呈现。提交说明区和提交按钮在安全验收前一同禁用。后续接入 change list 后再切换为列表归属分组。
- **Log**：引用树、分页提交图和按需详情尚未实现；过滤器生成新查询并取消旧查询属于目标契约。
- 加载、空、非仓库、失败、仓库忙、快照过期均有独立状态；没有真实数据时不填造分支、提交、作者或统计。
- 未实现或当前后端不支持的写操作保持禁用，并显示原因。隔离提交未完成安全验收前，Local Changes 的提交说明输入区与提交按钮一同禁用；不能只禁用按钮却留下可编辑的提交说明。

已审定的深浅主题设计基准为 `docs/design/git-local-changes-dark-v1.html`、`docs/design/git-local-changes-light-v1.html`、`docs/design/git-log-dark-v1.html` 与 `docs/design/git-log-light-v1.html`。

## Safety and invariants

- UI 和其他模块不直接修改 `.git`、index、refs、worktree Git 元数据或 change list 存储。
- 任何会改变仓库的操作在执行前验证其预览所绑定的 HEAD、符号引用、index 与工作树输入仍然匹配；过期即中止。
- 外部暂存、未选 change list 和工作树内容不得因 IDE 操作丢失、覆盖或被夹带。
- 失败与取消不能留下被 IDE 持有的 Git 锁；需要跨 ref/index 的恢复语义由 `git-changelist` 规定。
- 凭据不写入日志、项目文件或 X IDEA 自有设置；认证交给受控凭据提供者，首个交付不实现远端认证。
- 路径始终按原始字节/平台路径处理；显示层的替换字符不能反向作为 Git 操作输入。

## Verification boundary

以临时真实仓库做端到端夹具，覆盖普通修改、同文件已暂存加未暂存、未跟踪、删除、重命名、二进制、文件模式、冲突、初始仓库、detached HEAD、多 worktree、浅克隆、外部 Git 并发写入和大历史分页。断言不仅检查 UI DTO，还要对照 Git 对象、refs、index stages 与工作树内容。

性能验收记录至少包括：大型仓库首次状态时间、增量刷新时间、Log 首屏与翻页延迟、diff 取消后的资源回收。测试不得依赖开发者全局 Git 配置、凭据或默认分支名。
