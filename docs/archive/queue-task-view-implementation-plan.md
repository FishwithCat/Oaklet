# Queue Task 视图执行计划

> 状态：Draft，待评审  
> 范围：产品交互、数据模型、后端命令、Agent 执行流程、前端视图、测试与分阶段提交  
> 约束：本文件只描述计划，不修改任何代码。实施阶段的每个提交仍需按仓库规则单独审查，`git commit` 前必须获得明确授权。

## 1. 摘要

在现有 Chat 能力之上增加一个 **Queue Task** 视图：

1. 用户在 Chat 中完成讨论后，输入 `/task` 把当前会话（含计划卡片、计划 Markdown）推送到任务队列。
2. 后端用一个独立的规划 Agent 请求，把会话内容拆解成有顺序、有依赖、有验证方式的工作子项。
3. 用户在 Queue Task 视图查看待办事项、子项顺序和执行状态。
4. 用户点击「执行」后，工具创建新的 Git worktree 和执行会话，Agent 按子项顺序实施，并把进度回报到队列。

核心设计判断：**Queue Task 不是第二套计划系统，而是现有 Plan 模型的持久化投影。** 现有 `PlanDetails` 已经包含 `objective / changes / steps / dependsOn / verification`，且 `present_plan` 已有完整的规范化校验；任务只需要保存一份不可变的计划快照，再加一张可变的步骤进度表。

### 1.1 一页结论

- 新增 7 个 Tauri 命令：`task_push` / `task_push_cancel` / `task_list` / `task_execute` / `task_stop` / `task_remove` / `task_set_priority`。
- 新增 2 张表：`tasks`（不可变计划 + 状态 + 优先级）和 `task_steps`（可变进度 + commit SHA）。
- 新增 1 个 `AppView`、1 个 `useQueue` hook、1 套纯模型测试。
- Queue 页面采用「左侧任务列表 + 右侧子工作项看板」的 master-detail 结构；看板列是步骤状态，不是任务状态。
- 新增 1 个 `RunTrigger::Task` 和 1 个 `task_step` 工具；执行仍走现有 Agent 循环。
- 每个子工作项完成后自动 commit 到任务分支；任务结束不 merge、不 push、不创建 PR，分支和 worktree 保留。
- 任务支持 `low / normal / high / urgent` 优先级，列表支持按优先级或更新时间排序。
- `/task` 只允许在项目 checkout 中使用；聊天已经在 worktree 中时，菜单不显示 `/task`，后端也拒绝。
- 推荐先完成 Phase 1–5（可端到端演示，含步骤进度），再用 Phase 6 补齐暂停恢复和启动修复。
- 最大风险是拆解质量和长 run 的步骤回报，不是 worktree 或 UI；计划里用 `task_step` + `paused` 兜底。

## 2. 目标与验收标准

### 2.1 用户目标

- 讨论结束后，不需要立刻实施；可以先把工作排入队列。
- 队列中的任务必须能看懂：目标、步骤顺序、依赖、涉及文件、验证方式。
- 执行时必须与当前 checkout 隔离，不污染用户正在使用的目录。
- 执行过程可见：当前做到第几步、哪些步骤完成、是否暂停/失败。
- 应用重启后任务仍在，不会出现永远停在「运行中」的任务。

### 2.2 验收标准

1. 在至少有一轮用户消息的 Chat 中执行 `/task`，会创建一个 `ready` 任务，包含 1–20 个有序步骤；不会修改工作区、不会创建 worktree、不会启动普通聊天 run。
2. `/task` 能读取最近一次 Plan 卡片的结构化内容；没有 Plan 时只依赖会话文本也能拆解。
3. Queue Task 视图按当前 workspace 过滤任务；关闭并重启应用后任务仍可见。
4. 点击「执行」后：
   - 在仓库 `.agents/worktrees/` 下创建新 worktree；
   - 创建新的执行会话，并自动切换到该会话；
   - Agent 以可执行权限启动，按步骤顺序工作；
   - Queue 视图能看到步骤进度。
5. Queue 视图中，子工作项以看板展示：待开始 / 进行中 / 受阻 / 已完成四列；步骤状态变化时卡片自动换列。
6. 每个子工作项完成后，工具在任务 worktree 中自动 commit，并在步骤卡片上显示 commit SHA；没有文件变化时跳过 commit。
7. 任务完成或暂停时都不自动 merge、push 或创建 PR；分支和 worktree 保留。
8. 任务支持优先级和排序；子工作项按编号和 `dependsOn` 严格顺序执行。
9. 执行中点击停止，任务变为 `paused`，已完成的步骤保留；再次执行可在同一 worktree/会话继续。
10. 所有步骤完成且 run 正常结束后，任务变为 `done`；worktree 和分支保留，供用户审查。
11. 双击「执行」不会创建两个 worktree 或两个 run。
12. 应用在执行中崩溃/退出，下次启动时任务被标记为 `paused`，不会卡在 `running`。
13. 现有 `/queue`（本轮结束后再发送）语义不变；`/task` 是独立命令。
14. 聊天已经在 worktree 中时，`/task` 不在命令菜单出现，直接发送也会被后端拒绝。
15. `cargo test`、`cargo clippy --all-targets`、`pnpm --dir packages/desktop test`、`pnpm --dir packages/desktop build` 通过。

## 3. 范围

### 3.1 v1 包含

- `/task` 命令的识别、会话快照、规划 Agent 拆解、任务落库。
- Queue Task 视图：左侧任务列表、右侧任务详情与子工作项看板、执行、停止、继续、移除未开始任务。
- 执行：新 worktree、新会话、`task_step` 进度工具、每个步骤完成后的自动 commit、run 结束结算。
- 任务优先级（`low / normal / high / urgent`）与列表排序。
- 在 worktree 聊天中隐藏 `/task`，后端同时拒绝。
- 应用启动时的 `running` 状态修复。
- 纯模型测试、Rust 单测、手动验收清单。

### 3.2 非目标（v1 不做）

- 并行执行同一 workspace 的多个任务；v1 串行，见 §6.1 与 §7.4。
- 在 Queue 视图中编辑、拖拽、重排步骤；需要改计划时重新 `/task`。
- 最终 merge、push、创建 PR；每个步骤的自动 commit 在 v1 范围内。
- 应用关闭后继续在后台执行任务。
- 跨 workspace 的全局队列。
- 自动应用旧的 LikeC4 架构 diff；执行 Agent 如需架构变更，走现有 `assess_change` / Plan 卡片流程。
- 任务模板、定时执行、标签；优先级在 v1 范围内。
- 拆解失败自动重试；v1 由用户重新 `/task`。
- 为队列引入新的前端状态管理库或后端任务框架。

## 4. 现状与可复用能力

| 能力              | 现有实现                                                                               | 本计划如何复用                                                                   |
| ----------------- | -------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------- |
| Slash 命令解析    | `packages/core/src/chat/mentions.rs`、`packages/desktop/src/features/chat/mentions.ts` | 两处同时加入 `push`；现有 `test/mentions.test.mjs` 会检查两端命令名一致          |
| 计划数据结构      | `store::PlanDetails`、`PlanStep`                                                       | 直接作为任务计划 JSON 的结构，不新建 Step 模型                                   |
| 计划规范化        | `tools/plan_present.rs::normalize`                                                     | 提取为可复用入口，供 `present_plan` 和 `/task` 拆解共用                          |
| 计划 Markdown     | `PlanRecord.steps` 与 `details`                                                        | 作为 `/task` 的重要输入；来源聊天仍可通过 `source_session_id` 打开               |
| Worktree 创建     | `workspace/worktrees.rs::create`、`chat/worktree.rs::save_entry`                       | 执行任务时直接调用，不实现第二套 worktree 逻辑                                   |
| Worktree 会话状态 | `session_worktrees` 表、`SessionWorktree`                                              | 执行会话复用同一套 active/created 记录，现有 Source Control / Files 自动可用     |
| Git 提交          | `workspace/git.rs::run_git` 及 worktree 的 Git 调用封装                                | 新增 `commit_all`，复用现有 Git 启动环境；禁用 hooks / gpg 交互，返回 commit SHA |
| Agent 运行        | `chat/run.rs::start_run`、`RunContext`、`Access`                                       | 新增一个 `RunTrigger::Task`，仍走同一条 Agent 循环                               |
| 执行权限          | `Access::approved()`                                                                   | 与「确认计划后实施」一致；遇到架构影响会退回只读并要求计划                       |
| 计划确认          | `session_confirm_plan`                                                                 | 不复用其 UI，但复用其执行权限语义；Queue 的「执行」相当于另一种确认方式          |
| 会话持久化        | `sessions` / `session_events` / `runs`                                                 | 执行会话是普通会话，自动进入 History，可继续对话                                 |
| 视图框架          | `AppView`、`Sidebar`、`view-bar` / CSS 变量                                            | Queue 作为第六个 `AppView` 接入                                                  |
| 事件模型          | `agent:*`、`worktree://changed`                                                        | 新增 `queue://changed`，前端只做整表刷新                                         |

关键结论：

- **不需要新的依赖。** JSON、SQLite、worktree、Agent、事件、视图都已经存在。
- **不需要新的计划编辑器。** Queue 的任务计划是只读快照；要改就重新 `/task`。
- **不需要新的执行引擎。** 执行就是「创建 worktree + 创建会话 + 用一个受控 prompt 启动现有 run」。

## 5. 用户流程

```
Chat 讨论 / 形成计划
        |
        |  /task [可选备注]
        v
规划 Agent 读取：最近 Plan + 会话文本 + 可选计划文档
        |
        v
tasks(status=ready) + task_steps 进度占位
        |
        v
Queue Task 视图：查看目标、步骤、依赖、验证
        |
        |  点击「执行」
        v
claim 任务 -> 创建 worktree -> 创建执行会话
        |
        v
start_run(RunTrigger::Task, Access::approved)
        |
        |  task_step(started/done/failed) 逐步回报
        v
done / paused（可继续）
```

### 5.1 主路径

1. 用户在 Chat 中完成讨论，最后一条消息可能是计划文本或 Plan 卡片。
2. 用户输入 `/task`，可附带一句备注，例如 `/task 先做后端，前端随后`。
3. 前端识别到这是队列命令，不把它作为普通用户消息发送，而是调用 `task_push`。
4. 后端校验会话空闲、属于当前 workspace、至少有一轮用户消息，然后读取：
   - 最近一次 Plan（`store.latest_plan`）；
   - 当前模型可见的会话 surface（`store.context_snapshot`）；
   - `/task` 备注；
   - 最近助手消息或备注中引用到的 workspace 内 `.md` 计划文档（有上限）。
5. 后端立即保存会话快照并在后台调用规划 Agent，得到一份 `PlanDetails` 形状的 JSON，规范化后写入任务；chat 中显示一条「Preparing task…」notice（带取消图标），不阻塞继续聊天。
6. 规划完成后当前 Chat 中出现一条 notice：「已加入 Queue：<标题>（N 步）」；失败或取消也会回报一条 notice。
7. 用户切到 Queue Task 视图，选择任务查看看板上的子工作项。
8. 用户点击「执行」。后端创建 worktree 和执行会话，启动 Agent，前端自动切到执行会话。
9. Agent 每开始/完成一个步骤，调用 `task_step`；完成时自动 commit，看板实时刷新进度和 commit SHA。
10. run 结束：全部步骤完成 -> `done`；停止/报错/未完成 -> `paused`。

### 5.2 异常路径

- 会话正在运行 / 压缩 / 确认计划：`/task` 返回「等当前回合结束」。
- 会话没有用户消息：返回「没有可推送的讨论」。
- 规划 Agent 超时或返回非法 JSON：返回可读错误，不创建任务；用户可重试。
- 执行时另一个任务正在运行：返回「当前 workspace 已有任务在执行」。
- worktree 创建失败：任务回到 `ready` 或 `paused`，保留错误信息。
- 执行中停止：任务 `paused`，步骤进度保留。
- 应用退出：启动时把 `running` 任务改为 `paused`，把 `running` 步骤改为 `failed` 并注明中断。

## 6. 数据模型

### 6.1 迁移

新增 `packages/core/migrations/V4__task_queue.sql`。只做增量，不修改 V0–V3。

```sql
CREATE TABLE tasks (
  id                TEXT PRIMARY KEY,
  workspace         TEXT NOT NULL,
  source_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
  title             TEXT NOT NULL,
  plan              TEXT NOT NULL, -- JSON: store::PlanDetails
  status            TEXT NOT NULL CHECK (status IN ('ready', 'running', 'paused', 'done')),
  priority          TEXT NOT NULL DEFAULT 'normal'
                    CHECK (priority IN ('low', 'normal', 'high', 'urgent')),
  session_id        TEXT REFERENCES sessions(id) ON DELETE SET NULL,
  worktree_path     TEXT,
  branch            TEXT,
  error             TEXT,
  created_at        INTEGER NOT NULL,
  updated_at        INTEGER NOT NULL
);

CREATE INDEX tasks_by_workspace
  ON tasks(workspace, status, updated_at DESC);

-- v1 同一 workspace 只允许一个执行中的任务。
CREATE UNIQUE INDEX tasks_one_running_per_workspace
  ON tasks(workspace) WHERE status = 'running';

CREATE TABLE task_steps (
  task_id     TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  step        INTEGER NOT NULL, -- 1-based，对应 plan.steps 下标 + 1
  status      TEXT NOT NULL CHECK (status IN ('running', 'done', 'failed')),
  note        TEXT,
  commit_sha  TEXT,
  started_at  INTEGER,
  finished_at INTEGER,
  PRIMARY KEY (task_id, step)
);
```

设计说明：

- `plan` 保存完整 `PlanDetails`，步骤的标题、结果、文件、依赖、验证方式只存一份，避免与 `task_steps` 重复。
- `task_steps` 只保存**可变进度**。没有行 = `pending`，因此创建任务时不需要插入 N 行。
- `workspace` 使用项目根路径（与 `sessions.workspace` 一致），不是 worktree 路径。
- `source_session_id` 用于「打开来源聊天」；来源会话删除后置空，任务本身保留。
- `session_id` 是执行会话；执行前为空。
- `priority` 默认 `normal`，只影响 Queue 列表排序，不影响 Agent 执行顺序。
- `task_steps.commit_sha` 记录该步骤自动 commit 的完整 SHA；没有文件变化时为 `NULL`。
- 部分唯一索引保证同一 workspace 只有一个 `running`，同时避免「先查后写」的竞态。
- `ON DELETE CASCADE` 让删除任务时清理进度行；`source_session_id` / `session_id` 用 `SET NULL`，不因删聊天而删任务。

### 6.2 任务状态机

```
ready --execute--> running --all steps done--> done
  ^                  |
  |                  | stop / error / app exit
  |                  v
  +---- retry ---- paused
```

- `ready`：已拆解，未执行；没有 session/worktree。
- `running`：已 claim，正在执行或有活跃 run。
- `paused`：停止、报错、应用退出、run 结束但步骤未全部完成；可继续。
- `done`：所有步骤完成；终态。

约束：

- `ready` 不应有 `session_id` / `worktree_path`。
- `running` 必须有 `session_id`（claim 后、创建会话前的极短窗口允许为空，但失败必须回退）。
- `done` 必须所有计划步骤都有 `done` 进度。
- 删除只允许 `ready`；`paused` / `done` 保留以保留 worktree 线索。

### 6.3 步骤状态

```
pending（无行） --task_step started--> running --task_step done--> done
                                      \--task_step failed--> failed
```

- 允许跳过 `started` 直接 `done`（模型偶尔会漏），但会补写 `started_at`。
- `failed` 步骤可以在重试时重新 `started`，然后 `done`；恢复任务时把 `failed` 视为未完成步骤。
- `failed` 表示该步骤被明确标记失败；run 结束时任务进入 `paused`，错误写入 `tasks.error`。
- v1 **严格按步骤编号执行**：步骤 N 开始前，步骤 1..N-1 必须都是 `done`；`dependsOn` 作为显式依赖展示并在规划时校验，不能指向更晚步骤。
- 步骤 `done` 时自动 commit；`commit_sha` 与状态在同一次可见更新中返回给前端。

## 7. 后端设计

### 7.1 `/task` 命令

新增 Tauri 命令：

```rust
#[tauri::command]
pub async fn task_push(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, SharedState>,
    session_id: String,
    text: String,
) -> Result<(), String>
```

处理步骤：

1. `task_command_note(&text)`：只接受消息开头的 `/task`（大小写不敏感），返回后面的可选备注；`/tasking`、`please /task` 都不算。
2. `chat::worktree::session_in_project` 校验会话属于当前窗口的 workspace。
3. 读取 `session_meta`；`turns == 0` 时拒绝。
4. 检查会话空闲：没有活跃 run、没有 compaction、没有 plan confirmation，也没有正在进行的 push。用 `ChatState::begin_push(session_id)` 原子地预留一个 push 槽位，避免 `tasks` 模块直接碰 `ChatLive` 私有字段。
5. 如果当前会话有 active worktree（用户之前用了 `/worktree`），v1 直接拒绝并提示：`/task` 只从项目 checkout 推送，避免新 worktree 丢失原 worktree 中未提交的改动。后续再支持从 worktree 的 HEAD 创建。
6. 读取 `store.latest_plan`、`store.context_snapshot`，构造分解输入。
7. 在后台调用规划 Agent（§7.2）；命令此时已经返回，composer 可以继续使用。
8. 规划完成后插入 `tasks`，`status = 'ready'`；`task_steps` 只在后续产生进度时写入。
9. `emit_to(window, "queue://changed", json!({ "taskId": id }))`，并发送 `queue://push` 事件携带任务标题/步骤数或错误；失败和取消也会发送事件。
10. 后台任务结束（成功、失败、取消）后释放 push 槽位。

不在 `session_send` 里静默拦截 `/task`。原因：

- `/task` 不是聊天 turn，不应该写用户消息、不应该启动 run；
- 前端需要「推送中」状态和成功/失败 notice；
- 单独命令更容易测试和限流。

但 `session_send` 要加一道防御：如果文本以 `/task` 开头，返回明确错误，提示使用 `task_push`，避免旧客户端把它当普通消息发出去。普通消息中引用 `/task`（例如解释这个命令）不应被拦截。

### 7.2 规划 Agent

#### 输入

```rust
struct DecomposeInput {
    note: String,                 // /task 后面的备注，可为空
    plan: Option<PlanRecord>,     // 最近一次 Plan
    transcript: String,           // 会话文本，已裁剪
    documents: Vec<(String, String)>, // 可选：workspace 内 .md 计划文档
}
```

- `transcript` 来自 `store.context_snapshot(session_id)`：
  - 只保留 `role == "user"` / `"assistant"` 的文本内容；
  - 跳过 tool call、tool result、图片 data URL；
  - 每条消息截断到约 4,000 字符；
  - 总预算按 `config.context_window` 计算，建议 `clamp(context_window * 2, 8_000, 48_000)` 字符；
  - 超预算时保留最新内容，头部加 `[Earlier conversation truncated]`。
- Plan 输入优先使用 `details_message` 的渲染结果（Objective / Changes / Steps / Risks / Questions）；`PlanRecord.steps` 的 Markdown 也一并带上。
- `.md` 文档：只从 `/task` 备注和最后一条 assistant 文本中提取 workspace 相对路径；用 `Workspace::resolve` 防逃逸；最多 3 个文件，每个最多 32 KB。读不到就忽略，不阻塞推送。
- 没有 Plan、也没有 assistant 文本时拒绝，避免把空会话变成空任务。

#### 请求

新增 `tasks::decompose(config, input) -> Result<PlanDetails, String>`，直接使用现有 OpenAI-compatible 配置：

- `POST {base_url}/chat/completions`
- `Authorization: Bearer {api_key}`（key 为空则不带）
- `model = config.model`
- `stream = false`
- `max_tokens` 取一个足够容纳 20 步计划的值（建议 8,192，且不超过配置窗口的 1/4）
- 不传 `tools`，不传 `response_format`（部分兼容服务不支持后者）
- 总超时 120–180 秒；失败返回可读错误

System prompt 要点：

```text
你是 Oaklet 的任务规划器。用户刚结束一段讨论，并把它推送到任务队列。
把讨论变成 coding agent 可以逐步执行的任务。只返回一个 JSON 对象，不要 Markdown 代码块，不要解释。

字段：
objective, changes, steps[{title, outcome, files, components, dependsOn, verification}], risks, questions

规则：
- 1–20 步，按执行顺序排列。
- 每一步必须可独立验证，粒度适合一次聚焦修改。
- dependsOn 只能引用更早的步骤编号。
- files 使用 workspace 相对路径。
- 只包含讨论已经要求的工作；不要添加重构、优化或推测性功能。
- 如果讨论中已有计划，保持其顺序和范围。
- 尚未决定的事项放进 questions，不要替用户猜。
```

User prompt 按以下顺序拼装：

```text
# 推送备注
...
# 最近计划
...
# 计划文档
...
# 会话
User: ...
Assistant: ...
```

#### 解析与校验

- 取 `choices[0].message.content`；兼容字符串和 text parts 数组。
- 去掉 `json / ` 包裹；取第一个 `{` 到最后一个 `}`。
- 用 `serde_json` 解析成与 `present_plan` 相同的参数结构。
- **复用** `plan_present` 的规范化逻辑，不复制一套限制。建议在 `plan_present.rs` 暴露：

```rust
pub(crate) fn details_from_json(value: Value) -> Result<PlanDetails, String>
```

内部完成 `Args` 反序列化和现有 `normalize` 校验（步数、空字段、字符上限、`dependsOn` 只能指向更早步骤等）。

- 解析失败只返回错误，不做自动重试；用户重新 `/task` 的成本低于引入第二次模型调用和更复杂的错误处理。若实际使用中失败率偏高，再增加一次「修复 JSON」重试。

#### 任务标题

- 优先用 `details.objective` 第一行；
- 为空则用来源会话标题；
- 截断到 120 字符，避免列表行过长。

### 7.3 查询与操作命令

全部从 `window` 取当前 workspace，不信任前端传路径：

| 命令                | 作用                      | 关键校验                                                 |
| ------------------- | ------------------------- | -------------------------------------------------------- |
| `task_push`         | 拆解并创建任务            | 会话属于 workspace、空闲、有内容、无 active worktree     |
| `task_list`         | 列出当前 workspace 的任务 | 按状态 + 更新时间排序                                    |
| `task_execute`      | 执行/继续任务             | 属于 workspace、`ready`/`paused`、claim 成功             |
| `task_stop`         | 停止执行中的任务          | 任务属于 workspace、状态 `running`、有 session           |
| `task_remove`       | 删除未开始任务            | 状态必须 `ready`                                         |
| `task_set_priority` | 修改任务优先级            | 任务属于 workspace；`low` / `normal` / `high` / `urgent` |

`task_list` 以后端 `updated_at DESC` 返回稳定顺序；展示排序由前端的 `queue-model.sortTasks` 负责：

1. **Priority**（默认）：`running` 优先，其次 `priority`（urgent → high → normal → low），最后 `updated_at DESC`。
2. **Newest**：纯 `updated_at DESC`。

任务优先级只影响 Queue 的展示顺序，不改变规划 Agent 产出的步骤顺序。步骤顺序永远由 `step.number` + `dependsOn` 决定。

`task_list` 在读取 `tasks.plan` 后，用 `LEFT JOIN sessions` 取来源聊天标题，并把 `task_steps` 中没有行的步骤补成 `pending`，按计划顺序输出。

`TaskView` 返回完整计划与进度，v1 不做分页；任务数量是人工创建的，通常很少。若未来超过几百条，再加分页或按状态查询。

### 7.4 执行：创建 worktree 和会话

`task_execute(task_id)` 流程：

1. 读取任务，确认 `task.workspace == 当前窗口 workspace`。
2. 只允许 `ready` 或 `paused`。
3. **原子 claim**：

```sql
UPDATE tasks
SET status = 'running', error = NULL, updated_at = ?
WHERE id = ? AND workspace = ? AND status IN ('ready', 'paused')
```

影响行数为 0 -> 已有人在执行，返回「任务已在执行」。部分唯一索引会兜住并发 claim。

4. 如果 `paused` 且已有 `session_id`：
   - 校验 worktree 仍存在（`worktrees::validate`）；
   - 复用该会话和 worktree；
   - 生成「继续执行」prompt，只列出未完成步骤；
   - 启动新的 run。
5. 否则（`ready`，或 `paused` 但没有可用会话）：
   - 创建执行会话：`store.create_session(new_id, project, now)`；
   - 在 `worktrees::MUTATION` 锁内调用 `worktrees::create(project, WorktreeRequest::default(), generated_name, cancel, phase)`；
   - `chat::worktree::save_entry(store, session_id, &mut checkout, entry, true)` 写入 `session_worktrees`，这样 Files / Source Control / Terminal 自动切到 worktree；
   - 更新任务 `session_id / worktree_path / branch`。
6. 组装执行 prompt（§7.4.1），调用 `chat::start_task_run(...)`。
7. 返回 `{ task: TaskView, sessionId }`；前端用现有 `session.restore(sessionId)` 打开执行会话并切到 Chat。
8. 任一步失败：
   - worktree 还没创建：任务回 `ready`，写 `error`；
   - worktree/会话已创建但 run 启动失败：任务 `paused`，保留 worktree 供重试；
   - 不要让任务停在 `running`。

使用 `generated_name`（已有函数）生成分支名，避免任务标题里的字符导致非法 Git ref；分支形如 `oaklet-<sessionid8>-<suffix>`。任务详情展示实际分支名。

#### 7.4.1 执行 prompt

```text
用户把下面这个任务从已结束的讨论中推送到队列，并点击了执行。
请在当前 worktree 中按给定顺序实施。

对每一步：
1. 开始前调用 task_step，status = "started"。
2. 完成修改并运行该步骤的验证。
3. 验证通过后调用 task_step，status = "done"；如果被阻塞，调用 task_step，status = "failed" 并写 note，然后停下来说明。

task_step 的 done 会在任务 worktree 中自动 git add/commit 当前改动；
不要自行执行 git commit，也不要把多个步骤的改动攒到最后一起提交。
如果自动 commit 失败（例如 Git user.name/user.email 未配置），停下来说明原因，不要擅自修改 Git 身份。

严格按 01、02、03… 的编号顺序执行，不要开始依赖尚未完成的步骤，不要跳过验证。
如果计划本身有问题，或实施需要架构变更，停下来说明并等待用户；不要自行扩大范围。

任务：<title>
目标：<objective>
改动：<changes>
步骤：<按顺序列出 title / outcome / files / dependsOn / verification>
风险：...
待确认问题：...
```

- 模型消息（`NewUserTurn.message`）放完整 prompt。
- UI 气泡（`NewUserTurn.display.text`）只显示 `Execute queued task: <title>`，避免把整份计划重复渲染到聊天里。
- `title` 用任务标题；这是执行会话的第一条消息，会话历史里能直接看出它对应哪个任务。

### 7.5 Run 集成

#### 新增 `RunTrigger::Task`

在 `chat/run.rs` 增加一个**无载荷**的枚举变体：

```rust
enum RunTrigger {
    User,
    Arch,
    Worktree(bool),
    Notice,
    Plan(u64),
    Task, // 新增
}
```

不要让变体携带 `String`：`RunTrigger` 当前是 `Copy`，带 `String` 会波及大量调用点。task id 通过 `prepare_run` 的独立参数传入，最终存进 `RunContext::task_id: Option<String>`。

新增 crate 内入口，避免 `tasks` 模块直接碰私有的 `run` 模块：

```rust
pub(crate) fn start_task_run(
    app: &AppHandle,
    state: &SharedState,
    window: &str,
    session_id: &str,
    config: AppConfig,
    turn: NewUserTurn,
    task_id: &str,
    cancel: Cancel,
    cancel_handle: CancelHandle,
) -> Result<SessionView, String>
```

内部调用 `prepare_run(..., RunTrigger::Task, ..., Some(task_id.to_owned()))`。

权限与计划语义：

- `access_for(RunTrigger::Task, _)` -> `Access::approved()`：可写、锁定；如果 `assess_change` 判断需要计划，会退回只读并触发计划流程。
- `plans_turn(RunTrigger::Task)` -> `true`：如果执行中发现架构影响，允许在**执行会话**里生成 Plan 卡片，用户确认后继续。这样不会绕过现有架构门禁。
- `confirmed_plan` -> `None`。
- `reserved` 不需要设置；Task 不参与 `reserved` 的 plan confirmation 检查。

#### Task 会话中的计划确认

如果 Task run 因架构影响退回到只读并生成了 Plan，用户可能会在执行会话里点击「确认计划」。此时 `session_confirm_plan` 必须识别这个会话属于任务：

- 查询 `tasks.session_id = session_id`；
- 找到任务时，用 `start_task_run` 启动确认后的 run，而不是普通 `start_run`，否则 `task_step` 不会注册，任务进度会断掉；
- 找不到任务时，保持现有 `RunTrigger::Plan` 行为。

实现只需要一个 `Store::task_for_session(session_id)` 查询和一个分支。如果不做这个识别，v1 应把 `plans_turn(RunTrigger::Task)` 设为 `false`，并在执行 prompt 中要求「遇到架构变更就停下，任务进入 paused，由用户重新 `/task`」；推荐实现识别，体验更完整。

同样地，任务暂停后如果在执行会话里直接聊天，只会启动普通 run，不会推进队列进度；要推进任务请使用 Queue 的「继续」按钮。

#### `RunContext`

新增：

```rust
task_id: Option<String>,
```

`finish` 时用它结算任务。`RunContext::without_window` 测试构造器也需要补 `task_id: None`。

### 7.6 步骤进度工具 `task_step`

新增 `packages/core/src/tools/task.rs`，只在 `RunContext::task_id` 存在时注册：

```rust
TaskStepTool {
    store: Store,
    task_id: String,
    app: AppHandle,
    window: String,
}
```

参数：

```json
{
  "step": 2,
  "status": "started", // started | done | failed
  "note": "optional"
}
```

行为：

- `ToolAccess::Execute`（计划回退为只读时不再可用）。
- 校验任务存在、状态 `running`、`step` 在 `plan.steps` 范围内。
- v1 严格顺序：`started` 前要求步骤 1..N-1 都是 `done`；同时校验 `dependsOn` 对应步骤都有 `done` 进度。
- 即使模型跳过 `started` 直接 `done`，也要先满足上述顺序约束。
- 写入/更新 `task_steps`：
  - `started`：`status='running'`，`started_at=now`；
  - `done`：先自动 commit，再写 `status='done'`、`finished_at=now`、`commit_sha`；若之前没有 `started_at`，补上；
  - `failed`：`status='failed'`，`finished_at=now`，写 `note`。
- 已经 `done` 的步骤再次收到 `done` 时幂等返回，不重复 commit。
- `emit_to(window, "queue://changed", { taskId })`。
- 返回文本告诉模型下一步：
  - 还有未完成步骤：`Step 2 committed as abc1234. Next: step 3 — <title>.`
  - 全部完成：`All steps are marked done. Finish with a short summary.`
  - 被依赖阻塞：明确列出未完成依赖。

注册位置在 `agent.rs::workspace_tools`，不要放进 `ToolRegistry::new` 的全局默认工具；否则普通聊天也会看到它。

工具描述要写清楚「这是队列任务进度登记，done 会自动提交当前改动」，避免模型在普通任务里误用（普通任务根本看不到它，但描述仍要准确）。

#### 自动 commit 规则

`task_step(done)` 在把步骤标记完成之前执行：

1. 在任务 worktree 中 `git add -A`。
2. 如果 staged diff 为空：不创建 commit，`commit_sha = NULL`，步骤照常 `done`。
3. 否则 `git commit`，提交信息固定为：

```text
oaklet: <task title> - step <n>/<total>: <step title>

Task: <task id>
```

4. 提交成功：把完整 SHA 写入 `task_steps.commit_sha`，然后标记步骤 `done`。
5. 提交失败：返回工具错误，步骤保持 `running`，让 Agent 看到错误并处理；如果 run 随后结束，finish 结算会把该步骤标记 `failed`。

实现细节：

- 复用 `workspace/git.rs::run_git` 的启动环境，新增 `commit_all(worktree, message)`；关闭 hooks（`core.hooksPath` 指向空设备）和 GPG 签名交互，设置 `GIT_TERMINAL_PROMPT=0`。
- 不覆盖 `user.name` / `user.email`；未配置时 Git 会报错，工具把原始错误返回给 Agent。
- 提交信息中的 task title / step title 去掉换行并截断（例如各 120 字符），避免生成多行 subject。
- 自动 commit 只发生在任务 worktree 内，不会提交项目 checkout 或其他 worktree 的改动。
- 失败步骤不自动 commit；已产生的文件改动保留，供用户检查。
- 每个步骤一个 commit，任务分支历史天然按步骤可读；v1 不自动 squash 或改写历史。

### 7.7 结束、暂停与恢复

#### Run 结束时结算

在 `chat/run/finish.rs` 的 `finish` 中处理 `self.task_id`，并且无论 `finish_run` 是否保存成功都要结算：

- 读取任务和计划，判断是否所有步骤都有 `done` 进度。
- 全部完成 -> `tasks.status = 'done'`。
- 否则：
  - run `done` 但步骤没做完：`paused`，`error = "The run ended before all task steps were completed."`
  - run `error`：`paused`，保留原始错误。
  - run `stopped`：`paused`，`error = "Stopped."`
- 任何进入 `paused` 的结算，都把该任务仍为 `running` 的步骤改为 `failed`，`note` 写「Interrupted before completion」，保证看板不会留下永远「进行中」的卡片。
- 清理 `tasks.error`（成功完成时）。
- 任务完成时**不**创建额外的 final commit；如果 worktree 仍有未提交改动（例如 Agent 在步骤之外修改），保留改动，并把「Uncommitted changes remain」写入 `tasks.error`，Queue 在 `done` 状态下按 warning 展示。
- 任务完成或暂停时都不执行 merge、push 或 PR 创建；任务分支和 worktree 保留。
- `emit queue://changed`。
- `finish_run` 保存失败时，任务结算为 `paused` 并写入保存错误，避免卡在 `running`。

建议在 `store::tasks` 提供：

```rust
fn settle_task(&self, task_id: &str, status: TaskStatus, error: Option<&str>) -> Result<(), String>
fn all_steps_done(&self, task_id: &str) -> Result<bool, String>
```

#### 停止

`task_stop(task_id)`：

- 校验任务属于当前 workspace 且 `status == running`。
- 取出 `session_id`。
- 复用现有 `ChatLive::stop_session` 逻辑。建议把 `session_stop` 命令的函数体提取成 `pub(crate) fn stop_session(...)`，`session_stop` 和 `task_stop` 共用，避免复制窗口/运行归属检查。
- 真正的状态变更由 run finish 的结算完成；`task_stop` 只负责触发取消。若找不到活跃 run，直接把任务置 `paused`，并把仍为 `running` 的步骤改为 `failed`，避免 UI/看板卡住。

#### 继续

`task_execute` 对 `paused` 任务复用已有会话和 worktree：

- 校验 worktree 存在且属于同一仓库；
- 读取未完成步骤；
- 生成「继续执行」prompt，明确从第 N 步继续；
- 启动新 run。

如果 worktree 丢失，返回错误并提示用户从执行会话的 WorktreeControl 恢复；v1 不在 Queue 里做恢复 UI。

#### 启动修复

应用启动时（`app::setup`，store 打开后）调用：

```sql
UPDATE tasks
SET status = 'paused',
    error = 'Oaklet closed before this task finished.',
    updated_at = ?
WHERE status = 'running';

UPDATE task_steps
SET status = 'failed',
    note = COALESCE(note, 'Interrupted when Oaklet closed.'),
    finished_at = ?
WHERE status = 'running';
```

这样崩溃/强退后不会出现永远运行中的任务。之后用户可在 Queue 里继续。

### 7.8 删除

`task_remove(task_id)` 只允许 `ready`：

- 没有执行会话、没有 worktree，删除是安全的；
- `task_steps` 由外键级联清理；
- 前端删除前用现有 `confirm` 对话框确认。

`paused` / `done` 不提供删除，避免误删后丢失 worktree 线索；后续可加「清除已完成」并明确只删记录、不删 worktree。

## 8. 前端设计

### 8.1 `/task` 交互

- 在 `mentions.ts` 的 `MENTION_COMMANDS` 增加：

```ts
{ name: "task", description: "Create a task from this chat" }
```

- 命令菜单只在消息开头提供 `/task`：
  - `activeMention` 仍会识别它；
  - `mentionOptions(query, before)` 过滤：`push` 仅当 `before.trim() === ""`；
  - 避免用户在句子中间误触。
- 命令菜单在 worktree 聊天中隐藏 `/task`：
  - `App` 根据当前 `worktreeInfo.checkout` 计算 `canPush = !worktreeInfo?.checkout`；
  - `Chat` 把 `canPush` 传给 `ChatComposer`，`mentionOptions(query, before, canPush)` 在 `canPush === false` 时过滤掉 `push`；
  - 如果用户手动输入 `/task`，前端仍会调用 `task_push`，由后端返回「worktree 中不能推送」的明确错误；
  - 后端校验是最终权威，菜单隐藏只是避免误触。
- 新增 `taskCommand(text): { note: string } | null`，与后端 `task_command_note` 规则一致：
  - 大小写不敏感；
  - 必须是第一个 token；
  - `/tasking` 不算；
  - 后面所有内容作为备注。
- `useAgentSession.send` 在创建乐观用户气泡**之前**判断：

```ts
const push = taskCommand(trimmed);
if (push) {
  if (attachments.length > 0) {
    notice("error", "/task 不支持附件");
    return false;
  }
  return pushToQueue(tab, push.note);
}
```

- `pushToQueue`：
  - 本地 `pushing` 状态置 true；
  - 调 `invoke("task_push", { sessionId: tab.id, text: trimmed })`，命令在保存快照后立即返回，规划在后台继续；
  - 成功：草稿立即清空（由 `Chat.submit` 的返回值处理）；后台完成事件 `queue://push` 到达时把 chat 中的提示固定为 `Added to task queue` 并清除 **Cancel**；
  - 失败：命令同步错误直接 `appendNotice(tab, "error", message)`；后台失败显示 `Push failed: <message>`；
  - 取消：`task_push_cancel` 结束后台规划，显示 `Task creation cancelled.`。
- `/task` 在 `tab.running` / `tab.compacting` 时直接拒绝并提示等待；不要 steer，也不要 queue。
- `pushing` 传到 `ChatThread`，在 chat 末尾显示 `Preparing task…` 和取消图标，但不再阻止发送普通消息；同一 chat 的重复 `/task` 由前后端共同拒绝。无需新增全局状态库。

### 8.2 Queue Task 页面框架

Queue Task 采用 **master-detail（左侧任务列表 + 右侧任务详情）**，任务详情内部再放一个 **子工作项看板（step board）**。

不把「任务」本身做成看板，原因：

- 任务数量少，任务是容器；真正需要看板的是被拆解出来的子工作项。
- 任务级看板会隐藏步骤顺序、依赖和验证方式，用户仍然需要点开才能看懂。
- 任务状态只有 `ready / running / paused / done` 四个，左侧列表 + 详情头部足够表达；子工作项状态更细，适合看板。

如果后续产品希望 Queue 首页就是「任务级看板」，可以把左侧列表替换为 `Ready / Running / Paused / Done` 四列任务卡片，右侧详情和子工作项看板保持不变；v1 不这样做，因为任务数量少，且会隐藏步骤信息。

#### 8.2.1 页面布局

```text
┌ Queue Task ──────────────────────────────────────────────────────────────┐
│ [All 12] [Ready 4] [Running 1] [Paused 2] [Done 5]              [刷新]   │
├──────────────────┬───────────────────────────────────────────────────────┤
│ Tasks            │  实现 Queue Task 视图              [Running]  2/5     │
│                  │  oaklet-1a2b3c4d-0f2e · 来源聊天：讨论 Queue Task      │
│ ▸ 实现 Queue ... │  [停止] [打开聊天]                                    │
│   2/5 · 3 分钟前 │                                                       │
│                  │  Objective：在 Chat 中把讨论推送为可执行任务……        │
│   修复登录 ...   │  Changes：新增 tasks/task_steps、/task、执行入口……    │
│   Ready · 5 步   │  Risks / Questions（可折叠）                           │
│                  │                                                       │
│   更新文档 ...   │  ┌ 待开始 3 ┐ ┌ 进行中 1 ┐ ┌ 受阻 0 ┐ ┌ 已完成 1 ┐  │
│   Paused · 2/4   │  │ [01] ... │ │ [02] ... │ │         │ │ [03] ... │  │
│                  │  │ [04] ... │ │          │ │         │ │          │  │
│                  │  │ [05] ... │ │          │ │         │ │          │  │
│                  │  └──────────┘ └──────────┘ └─────────┘ └──────────┘  │
└──────────────────┴───────────────────────────────────────────────────────┘
```

布局约束：

- 左侧 Task List 固定宽度约 260–280px；右侧 Task Detail 自适应剩余宽度，`min-width: 0`，避免看板把布局撑破。
- 右侧从上到下：任务头（标题、状态、进度、分支、来源、操作）→ 任务摘要（Objective / Changes / Risks / Questions）→ 子工作项看板。
- 看板区域独立横向/纵向滚动；页面本身不出现整页横向滚动。
- 没有选中任务时，右侧显示空状态：「从左侧选择一个任务，或先在 Chat 中 `/task`」。
- 不引入看板/拖拽库；用 React + CSS Grid/Flex 实现只读看板，避免为 v1 的展示需求增加依赖。

#### 8.2.2 左侧任务列表

- 顶部筛选 chip：`All` / `Ready` / `Running` / `Paused` / `Done`，每个带数量；默认 `All`。
- 右侧提供排序选择：`Priority`（默认） / `Newest`。
- 任务行内容：
  - 第一行：标题（单行省略）；
  - 第二行：任务状态 + 优先级（`High`）+ 进度（`2/5`）+ 来源聊天标题 + 相对更新时间；
  - 右侧可放一个很轻的状态点，不放大色块。
- `Priority` 排序：`running` 优先，其次按 `urgent → high → normal → low`，最后 `updated_at DESC`；`Newest` 纯按更新时间。
- 选中行使用 `--accent-soft`；hover 使用 `--hover-overlay`；不新增卡片边框。
- 键盘：任务行是 `<button>`；上下方向键移动选中项，`Enter` 进入右侧详情；`Home` / `End` 到首尾。
- 空状态按筛选区分：
  - 完全没有任务：「在 Chat 中完成讨论后输入 `/task`，任务会出现在这里。」
  - 当前筛选没有任务：「没有 Ready 状态的任务。」

#### 8.2.3 右侧任务头与摘要

任务头显示：

- 任务标题。
- 状态 badge：`Ready` / `Running` / `Paused` / `Done`。
- 优先级选择：`Low` / `Normal` / `High` / `Urgent`，修改时调用 `task_set_priority`；选择器紧挨状态 badge，不做独立卡片。
- 进度：`2/5`，配一条细进度线；不用第三方进度组件。
- 分支与 worktree：`branch` 用 `<code>` 显示；worktree 路径放在 `title` 提示里，避免长路径占行。
- 来源聊天：可点击的按钮，打开 `sourceSessionId`。
- 操作按钮，按状态显示：

| 任务状态  | 主操作            | 次操作                  |
| --------- | ----------------- | ----------------------- |
| `ready`   | `执行`（primary） | `删除`（ghost，需确认） |
| `running` | `停止`            | `打开聊天`              |
| `paused`  | `继续`（primary） | `打开聊天`              |
| `done`    | —                 | `打开聊天`              |

状态提示条（不套卡片，用一行文字 + 状态色）：

- `ready`：「尚未执行。执行后会创建独立 worktree，Agent 按步骤推进。」
- `running`：「Agent 正在执行，步骤完成时会自动移动卡片。」
- `paused`：显示 `error`（如有），并强调「已完成步骤保留，可继续」。
- `done`：「全部步骤完成，分支和 worktree 已保留。」若仍有未提交改动，追加 warning 文案。

摘要区：

- `objective` 与 `changes` 直接展示。
- `risks` / `questions` 用原生 `<details>` 折叠；`questions` 非空时用 `--yellow` 提示「执行前可先在聊天中确认」。
- 长文本可滚动/折叠，不把看板推到首屏之外。

#### 8.2.4 子工作项看板

看板的列是 **子工作项状态**，不是任务状态：

| 列                   | 包含的步骤           | 说明                                                   |
| -------------------- | -------------------- | ------------------------------------------------------ |
| `待开始 Pending`     | 没有 `task_steps` 行 | 依赖未完成的步骤也留在此列，卡片上显示 `Waiting on #1` |
| `进行中 In Progress` | `status = running`   | 当前步骤；严格顺序下同一时间只有一张卡                 |
| `受阻 Blocked`       | `status = failed`    | 卡片显示失败 note；任务随后进入 `paused`               |
| `已完成 Done`        | `status = done`      | 完成步骤；保留验证信息                                 |

看板行为：

- 列顺序固定为：待开始 → 进行中 → 受阻 → 已完成。
- 每列头部显示列名 + 数量；列内按步骤编号升序，保持执行顺序可读。
- `task_step` 更新后，卡片自动从一列移动到另一列；不做拖拽。
- **不做拖拽的原因**：步骤顺序和依赖是规划 Agent 产出的，手动拖动会制造非法依赖或绕过 `task_step`。v1 的看板是状态视图，不是编辑器。
- 任务 `paused` 时，`Store::settle_task` 把仍然 `running` 的步骤标记为 `failed`（note 写中断原因），避免卡片永远停在「进行中」。
- 任务 `done` 时，所有卡片都在「已完成」。
- 列内没有卡片时显示轻量空状态（`No steps` / `No running step`），保持四列骨架稳定。
- 卡片获得键盘焦点时如果因状态更新换列，更新后把焦点恢复到同一 `step` 的卡片；不复用旧 DOM 位置。

卡片结构：

```text
┌─────────────────────────────────────┐
│ 02  后端命令与持久化      [Running]  │
│ 新增 task 表、命令和状态结算……       │
│ Verify: cargo test                  │
│ Depends on #1                       │
│ 3 files                             │
│ Commit: abc1234                      │
└─────────────────────────────────────┘
```

- 头部：步骤编号（两位补零）、标题、状态文字。
- 正文：`outcome`，默认两行省略。
- 元信息：`verification`、`dependsOn`、文件数量；失败时显示 `note`。
- 已完成且 `commitSha` 非空时显示短 SHA（7 位）；点击可复制完整 SHA。
- 点击卡片展开完整详情：全部 `files`、`components`、`outcome`、`verification`、`note`、完整 commit SHA。
- 卡片默认透明，用间距和细分隔线与相邻卡片分开；hover/focus 时才使用 `--hover-overlay` / `--accent-soft`。
- 状态不只靠颜色：必须有 `Pending` / `Running` / `Blocked` / `Done` 文字或图标。

#### 8.2.5 组件与数据流

```text
Queue
├── QueueToolbar          // 标题、筛选 chip、刷新
├── QueueTaskList         // 左侧任务列表
│   └── QueueTaskRow
└── QueueTaskDetail       // 右侧详情
    ├── QueueTaskHeader   // 标题、状态、进度、分支、来源、操作
    ├── QueueTaskSummary  // objective / changes / risks / questions
    └── StepBoard         // 四列看板
        └── StepColumn
            └── StepCard
```

文件职责：

| 文件             | 职责                                                                   |
| ---------------- | ---------------------------------------------------------------------- |
| `Queue.tsx`      | 页面布局、筛选、任务列表、任务头、摘要、操作与错误提示                 |
| `StepBoard.tsx`  | 四列看板、列头计数、卡片、展开状态；只做展示                           |
| `useQueue.ts`    | `task_list`、`queue://changed`、focus 刷新、选中任务、执行/停止/删除   |
| `queue-model.ts` | 纯函数：状态到列的映射、看板分组、依赖阻塞、进度、按钮可用性、状态文案 |
| `queue.css`      | 页面、列表、看板、卡片样式                                             |

`queue-model.ts` 建议导出：

```ts
type StepColumn = "pending" | "running" | "blocked" | "done";

function stepColumn(step: TaskStepView): StepColumn;
function boardColumns(task: TaskView): { id: StepColumn; title: string; steps: TaskStepView[] }[];
function blockedBy(step: TaskStepView, task: TaskView): number[];
function taskProgress(task: TaskView): { done: number; total: number };
function taskActions(task: TaskView): ("execute" | "continue" | "stop" | "open" | "remove")[];
function sortTasks(tasks: TaskView[], sort: "priority" | "newest"): TaskView[];
function priorityLabel(priority: TaskPriority): string;
```

数据流：

1. `Queue` 渲染时 `useQueue` 拉取 `task_list`。
2. `useQueue` 监听 `queue://changed`，整表刷新；保留当前选中的 `taskId`，如果任务被删除则选中下一条。
3. `Queue` 用 `sortTasks` 对筛选后的任务排序，再用 `useMemo` 从 `selectedTask` 计算看板列；不做本地乐观移动，以服务端状态为准。
4. 点击「执行/继续」调用 `task_execute`，成功后 `onOpenSession(sessionId)` 切到 Chat；Queue 仍保留选中状态。
5. 点击「停止」调用 `task_stop`；点击「删除」先确认，再调用 `task_remove`；修改优先级调用 `task_set_priority`。

#### 8.2.6 响应式、键盘与样式

- 宽度 > 980px：左右两栏，左栏 260–280px；看板四列用 `minmax(180px, 1fr)`，默认窗口下尽量不横向滚动。
- 760–980px：左栏收窄到 200–220px；看板四列保持最小宽度，必要时横向滚动。
- <= 760px：上下堆叠；任务列表最大高度约 220px，详情在下；看板横向滚动。
- 看板列最小宽度约 180–200px；四列总宽不足时横向滚动，不压缩卡片文字。
- 每列独立纵向滚动，列头 sticky；页面不整页滚动。
- 键盘：任务列表方向键切换；卡片 `Enter/Space` 展开；`Escape` 收起；焦点环使用 `--focus-ring`。
- 屏幕阅读器：看板每列是带标题的 `<section>`，卡片是 `<li>`；任务状态/进度用 `aria-live="polite"` 的单一状态行播报，避免每张卡都播报。
- 颜色只用主题 token：`--border`、`--panel-muted`、`--hover-overlay`、`--accent-soft`、`--muted`、`--green`、`--yellow`、`--red`。
- 列使用 `--panel-muted` 作为很轻的结构底色；卡片默认透明，不用阴影、不用粗边框、不做彩色卡片。
- 主要类名：`.queue`、`.queue-toolbar`、`.queue-body`、`.queue-list`、`.queue-detail`、`.queue-board`、`.queue-column`、`.queue-step-card`。

### 8.3 导航与 App 集成

- `AppView` 增加 `"queue"`：

```ts
export type AppView = "chat" | "terminal" | "git" | "architecture" | "files" | "queue";
```

- `Sidebar` 增加按钮，使用 `@mingcute/react/core-regular` 的 `ListCheck3Regular`（已确认该导出存在），`aria-label="Queue Task"`，`title="Queue Task"`。
- `App.tsx`：
  - `const [queueOpened, setQueueOpened] = useState(false)` 可选；Queue 很轻，可以直接常驻渲染。
  - 在 `selectView` 中不需要特殊处理；Queue 使用项目 workspace。
  - 渲染 `<Queue active={view === "queue"} workspace={workspace} onOpenSession={...} />`。
  - `onOpenSession(id)` 调用现有 `session.restore(id)`，然后 `setView("chat")`。
- **重要**：Queue 使用 `workspace`（项目根），不要用 `viewWorkspace`（可能是聊天所在的 worktree）。任务始终按项目根归属。
- 当 `worktreeInfo?.missing` 时，不影响 Queue；它只读数据库。

### 8.4 状态同步

- 后端每个会改变任务的操作发出 `queue://changed`：
  - `task_push` 成功；
  - `task_execute` claim/attach/start 后；
  - `task_step` 更新后；
  - run finish 结算后；
  - `task_stop` / `task_remove` 后；
  - 启动修复后（可选，启动时 UI 还没挂载，不需要）。
- 前端 `useQueue` 监听事件后重新 `task_list`。v1 不做增量 patch；任务数量小，整表刷新更简单、更不容易出现状态分叉。
- 看板不做本地乐观移动：刷新后按服务端 `task_steps` 重新分列，避免「卡片先移动、随后又跳回」的闪烁。
- `window.addEventListener("focus", reload)`，与 `useSessionWorktrees` 的现有做法一致。
- 执行会话的 `agent:*` 事件仍由 `useAgentEvents` 处理；Queue 不订阅 agent 事件，只订阅 `queue://changed`。

### 8.5 UI 风格

遵循 `AGENTS.md` 的 UI 规则：

- 使用现有 `.view-bar`、`.view-bar-icon`、`.view-bar-title`。
- 任务列表用间距、字号、对齐和细分隔线区分，不给每个任务套卡片、边框或彩色底。
- 看板列用 `--panel-muted` 做很轻的结构底色，卡片透明；卡片之间用间距和细分隔线，不用阴影。
- 只在需要的地方使用边框/背景：
  - 执行按钮（primary）；
  - 运行中状态用 `--accent-soft` 或状态点；
  - 错误用 `--danger-bg` / `--red`；
  - 展开详情与列表之间用 `--border` 细分隔线。
- 颜色只使用主题 token：`--border`、`--panel`、`--panel-muted`、`--accent`、`--accent-soft`、`--hover-overlay`、`--green`、`--yellow`、`--red`。
- 新增 `styles/queue.css` 并在 `styles/index.css` 中按现有顺序导入。
- 键盘：任务行是 `<button>`；看板卡片用 `Enter/Space` 展开；「执行」等操作可 Tab 到达；`aria-expanded` / `aria-controls` 正确设置。

## 9. 接口契约

### 9.1 Tauri 命令

| 命令                | 参数                                                                  | 返回                                       |
| ------------------- | --------------------------------------------------------------------- | ------------------------------------------ |
| `task_push`         | `sessionId: string`, `text: string`                                   | `void`（后台通过 `queue://push` 回报结果） |
| `task_push_cancel`  | `sessionId: string`                                                   | `boolean`                                  |
| `task_list`         | 无                                                                    | `TaskView[]`                               |
| `task_execute`      | `taskId: string`                                                      | `{ task: TaskView, sessionId: string }`    |
| `task_stop`         | `taskId: string`                                                      | `void`                                     |
| `task_remove`       | `taskId: string`                                                      | `void`                                     |
| `task_set_priority` | `taskId: string`, `priority: "low" \| "normal" \| "high" \| "urgent"` | `TaskView`                                 |

所有命令都从 `WebviewWindow` 解析 workspace；前端不传路径。

### 9.2 `TaskView`

```ts
type TaskStatus = "ready" | "running" | "paused" | "done";
type TaskStepStatus = "pending" | "running" | "done" | "failed";
type TaskPriority = "low" | "normal" | "high" | "urgent";

type TaskStepView = {
  number: number;
  title: string;
  outcome: string;
  files: string[];
  components: string[];
  dependsOn: number[];
  verification: string;
  status: TaskStepStatus;
  note: string | null;
  commitSha: string | null;
};

type TaskView = {
  id: string;
  title: string;
  status: TaskStatus;
  priority: TaskPriority;
  objective: string;
  changes: string;
  steps: TaskStepView[];
  risks: string[];
  questions: string[];
  sourceSessionId: string | null;
  sourceSessionTitle: string;
  sessionId: string | null;
  branch: string | null;
  worktreePath: string | null;
  error: string | null; // paused: failure reason; done: optional warning
  createdAt: number;
  updatedAt: number;
};
```

Rust 侧用 `#[serde(rename_all = "camelCase")]`；`PlanDetails` 已经是 camelCase，直接复用。

### 9.3 事件

| 事件              | 载荷                 | 消费者              |
| ----------------- | -------------------- | ------------------- |
| `queue://changed` | `{ taskId: string }` | `useQueue` 整表刷新 |

v1 不需要 `queue://progress`；worktree 创建期间由 Queue 按钮的本地 loading 状态表达。

## 10. 文件改动清单

### 10.1 后端

| 文件                                          | 改动                                                                         |
| --------------------------------------------- | ---------------------------------------------------------------------------- |
| `packages/core/migrations/V4__task_queue.sql` | 新增 `tasks` / `task_steps` / 索引                                           |
| `packages/core/src/tasks.rs`                  | 新增：`TaskView`、`TaskStatus`、`/task` 解析、分解输入、模型请求、Tauri 命令 |
| `packages/core/src/store/tasks.rs`            | 新增：任务与步骤的 SQL、claim、结算、启动修复                                |
| `packages/core/src/store.rs`                  | `mod tasks;`，导出任务类型                                                   |
| `packages/core/src/tools/task.rs`             | 新增：`task_step` 工具                                                       |
| `packages/core/src/tools/mod.rs`              | 注册/导出 `task_step`                                                        |
| `packages/core/src/tools/plan_present.rs`     | 提取 `details_from_json` 供分解复用                                          |
| `packages/core/src/workspace/git.rs`          | 新增 `commit_all`：自动 add/commit、禁用 hooks/gpg、返回 SHA                 |
| `packages/core/src/agent.rs`                  | 在 `workspace_tools` 中按 `ctx.task_id` 注册 `task_step`                     |
| `packages/core/src/chat.rs`                   | 导出 `start_task_run`；增加 `ensure_can_push`；抽出共享 stop helper          |
| `packages/core/src/chat/run.rs`               | `RunTrigger::Task`、`task_id` 字段、权限/计划语义                            |
| `packages/core/src/chat/run/finish.rs`        | 结算任务状态；发 `queue://changed`                                           |
| `packages/core/src/chat/mentions.rs`          | 增加 `task` 命令与 `task_command_note`                                       |
| `packages/core/src/chat/commands.rs`          | 防御 `/task` 被普通发送；复用 stop helper                                    |
| `packages/core/src/lib.rs`                    | 注册 `tasks` 模块和 6 个命令                                                 |
| `packages/core/src/app.rs`                    | 启动时调用任务状态修复                                                       |

### 10.2 前端

| 文件                                                    | 改动                                                        |
| ------------------------------------------------------- | ----------------------------------------------------------- |
| `packages/desktop/src/features/chat/mentions.ts`        | 增加 `task`、`taskCommand`、菜单位置过滤、`canPush` 过滤    |
| `packages/desktop/src/features/chat/useAgentSession.ts` | `/task` 分支、`pushing` 状态、成功/失败 notice              |
| `packages/desktop/src/features/chat/Chat.tsx`           | 传递 `pushing` / `canPush`                                  |
| `packages/desktop/src/features/chat/ChatComposer.tsx`   | `/task` 重复提交保护、worktree 中隐藏 `/task`               |
| `packages/desktop/src/features/chat/ChatThread.tsx`     | chat 中显示 `Preparing task…` 与取消图标                    |
| `packages/desktop/src/features/queue/Queue.tsx`         | 新增 master-detail 页面：筛选、任务列表、任务头、摘要、操作 |
| `packages/desktop/src/features/queue/StepBoard.tsx`     | 新增四列子工作项看板                                        |
| `packages/desktop/src/features/queue/useQueue.ts`       | 新增数据加载与事件订阅                                      |
| `packages/desktop/src/features/queue/queue-model.ts`    | 新增纯函数模型                                              |
| `packages/desktop/src/app/App.tsx`                      | 渲染 Queue、打开执行会话、按当前 worktree 计算 `canPush`    |
| `packages/desktop/src/app/Sidebar.tsx`                  | `AppView` + 队列按钮                                        |
| `packages/desktop/src/styles/queue.css`                 | 新增样式                                                    |
| `packages/desktop/src/styles/index.css`                 | 导入 `queue.css`                                            |

### 10.3 测试与文档

| 文件                                                          | 改动                                             |
| ------------------------------------------------------------- | ------------------------------------------------ |
| `packages/core/src/store/tests.rs` 或 `store/tasks.rs` 内测试 | 迁移、CRUD、claim、结算、修复                    |
| `packages/core/src/tasks.rs` 内测试                           | `task_command_note`、快照裁剪、JSON 解析、规范化 |
| `packages/core/src/tools/task.rs` 内测试                      | 步骤依赖、非法步骤、进度更新                     |
| `packages/core/src/chat/run.rs` 内测试                        | Task 权限、`plans_turn`、task_id                 |
| `packages/desktop/test/mentions.test.mjs`                     | `/task` 位置、`/tasking`、大小写                 |
| `packages/desktop/test/queue-model.test.mjs`                  | 分组、进度、按钮可用性                           |
| `README.md`                                                   | Chat 段落补充 `/task` 和 Queue Task              |

## 11. 实施阶段与提交拆分

每个阶段都应保持可编译、可测试；提交遵循 Conventional Commits，且每个提交只做一件事。以下提交信息仅为建议，实际提交前需要用户授权。

### Phase 0：确认产品决策（0.5d）

- 复核 §15 的已确认决策，尤其是 worktree 中隐藏 `/task`、串行执行、每步自动 commit、最终不 merge/push。
- 确认 Queue 使用项目 workspace，而不是当前 worktree。
- 产出：确认后的范围，不写代码。

### Phase 1：持久化（0.5–1d）

- 新增 V4 迁移（含 `priority`、`task_steps.commit_sha`）、`store/tasks.rs`、类型导出。
- 实现插入、列表、读取、claim、结算、删除、启动修复。
- 测试：fresh DB 迁移、workspace 过滤、部分唯一索引、级联删除、claim 并发语义。

建议提交：

```text
feat(store): add queue task tables and lifecycle
```

验收：`cargo test` 通过；迁移只新增，不改 V0–V3。

### Phase 2：`/task` 后端与分解（1–1.5d）

- 提取 `plan_present::details_from_json`。
- 新增 `tasks.rs`：`task_command_note`、快照裁剪、计划文档读取、模型请求、JSON 解析、`task_push`。
- `mentions.rs` 增加 `push`；`chat.rs` 增加空闲检查。
- 测试：解析、裁剪、空会话、运行中拒绝、Plan 输入。

建议提交：

```text
refactor(plan): share plan normalization with task decomposition
feat(queue): decompose pushed chats into ordered tasks
```

验收：在测试会话中调用 `task_push` 能创建 `ready` 任务；不创建 worktree/run。

### Phase 3：`/task` 前端（0.5–1d）

- `mentions.ts` 命令、位置过滤、`taskCommand`。
- `useAgentSession` 推送分支与 `pushing`；Chat/ChatComposer 状态。
- `App` 按当前 `worktreeInfo.checkout` 传 `canPush`；worktree 聊天中菜单隐藏 `/task`。
- 测试：`mentions.test.mjs` 与 Rust 命令列表不漂移；`taskCommand` 边界。

建议提交：

```text
feat(desktop): add the /task task queue command
```

验收：Chat 中输入 `/task` 不产生用户气泡、不启动 run；成功后有 notice；失败有错误提示。

### Phase 4：Queue 视图与看板（1.5–2d）

- `AppView`、Sidebar、App 渲染。
- `Queue.tsx`（master-detail 页面）、`StepBoard.tsx`（四列看板）、`useQueue.ts`、`queue-model.ts`、`queue.css`。
- `task_set_priority` 命令、优先级选择器、Priority/Newest 排序。
- 先只读展示；执行/停止按钮可先禁用，等 Phase 5。
- 测试：`queue-model.test.mjs` 覆盖状态到列的映射、列内排序、依赖阻塞、进度和按钮可用性。

建议提交：

```text
feat(desktop): add the Queue Task view
```

验收：任务列表按 workspace 展示；选中任务后看到四列看板；卡片包含步骤、依赖、验证；空状态和错误状态完整。

### Phase 5：执行与进度（2–2.5d）

- `RunTrigger::Task`、`start_task_run`、`RunContext::task_id`。
- `task_execute`：claim、worktree、会话、prompt、启动 run。
- `task_step` 工具与注册；严格顺序校验；步骤 done 时自动 commit；run finish 的最小结算（全部 done -> done，否则 paused）。
- `task_stop`；Queue 的「执行 / 停止 / 打开聊天」接线。
- 测试：临时 Git 仓库创建 worktree；重复执行只成功一次；失败回退状态；步骤进度与结算。

建议提交：

```text
feat(queue): execute queued tasks in an isolated worktree
```

验收：点击执行后出现新 worktree 和新聊天；Agent 以可执行权限启动；停止后任务 paused。

### Phase 6：恢复与修复（1d）

- `task_execute` 对 paused 的复用/继续。
- 启动修复：`running` 任务 -> `paused`、`running` 步骤 -> `failed`。
- 边界：停止/报错/崩溃、失败步骤重试、执行会话中的 Plan 确认。
- 测试：部分完成、停止、崩溃修复、继续复用 worktree。

建议提交：

```text
feat(queue): report task step progress and settle interrupted runs
```

验收：看板卡片随 `task_step` 自动换列；停止/报错不会卡 running；继续能复用 worktree。

### Phase 7：验收与文档（0.5d）

- 按 §12 跑完整测试和手动矩阵。
- README 补充 `/task` 与 Queue Task。
- 检查 UI 是否符合主题 token / 边框规则。
- 如需提交，按仓库规则拆分并等待授权。

建议提交：

```text
docs: document the Queue Task workflow
```

总工作量估计：**6–8 个开发日**（不含评审和真实模型联调的不确定性）。

## 12. 测试计划

### 12.1 后端

- **迁移**：fresh DB 应用 V4；`schema_migrations` 记录正确；V0–V3 未被修改；重复启动不重复执行。
- **Store**：
  - 插入任务并读取完整 `TaskView`；
  - workspace 过滤；
  - `ready -> running` claim 成功，第二次 claim 失败；
  - 部分唯一索引阻止同 workspace 两个 running；
  - `task_steps` 进度 upsert；
  - `all_steps_done`；
  - 默认优先级 `normal`，`task_set_priority` 更新并持久化；
  - 删除 `ready` 级联删除进度；删除 `running` 被拒绝；
  - 启动修复把 running -> paused、running step -> failed。
- **`/task`**：
  - `task_command_note`：`/task`、`/TASK note`、`/tasking`、`please /task`、`/task\nnote`；
  - 快照裁剪：只保留 user/assistant 文本、超长截断、空会话拒绝；
  - Plan 输入：有 Plan / 无 Plan；
  - `details_from_json`：合法 JSON、Markdown fence、缺失字段、前向依赖、超过 20 步；
  - 规划请求：用本地 HTTP server 模拟 OpenAI-compatible 响应，验证 URL、auth、model、解析（可参考 `agent/model.rs` 的现有测试方式）。
- **执行**：
  - 临时 Git 仓库中 `task_execute` 创建 `.agents/worktrees/...`、分支、会话；
  - `session_worktrees` 记录 active/created；
  - 重复点击只创建一个 worktree；
  - worktree 创建失败时任务回退；
  - `RunTrigger::Task` 的 `access_for` 为 `approved`、`plans_turn` 为 true；
  - 执行会话中确认 Plan 时能被识别为任务，并继续用 `start_task_run` 启动；
  - 执行 prompt 包含全部步骤和验证方式。
- **进度**：
  - `task_step` 对非法 step、未满足 dependsOn、非 running 任务返回错误；
  - 严格顺序：步骤 N 在 1..N-1 未全部 done 时不能 started；
  - started/done/failed 的状态和时间戳；
  - `done` 自动 commit：有改动时生成 commit，无改动时 `commit_sha = NULL`，commit 失败时步骤保持 running；
  - commit 信息包含 task/step 标题，且只提交任务 worktree 的改动；
  - `workspace::git::commit_all` 在临时仓库中覆盖 add/commit/no-change/identity 缺失四种情况；
  - 全部 done 后 finish 结算为 `done`；
  - 全部 done 但 worktree 仍有未提交改动：状态 `done`，`error` 写入 warning；
  - done 但未全部标记 -> `paused`；
  - stopped/error -> `paused`。

### 12.2 前端

- `mentions.test.mjs`：
  - 两端命令列表一致（已有测试）；
  - `/task` 只在开头可选；
  - `/tasking` 不识别；
  - `canPush = false` 时菜单不返回 `push`；
  - `taskCommand` 提取备注。
- `queue-model.test.mjs`：
  - 看板列映射：pending / running / failed -> blocked / done；
  - 列内按步骤编号升序；
  - 依赖未完成的 pending 步骤仍在 pending，并算出 `blockedBy`；
  - 进度 `done/total`；
  - `sortTasks` 的 priority / newest 两种排序；
  - 优先级标签与任务行排序；
  - 按钮可用性：ready 仅执行/删除，running 停止/打开，paused 继续/打开，done 打开；
  - 空数组、全 done、错误任务、只有 failed 的任务。
- `pnpm --dir packages/desktop build`：TypeScript 类型检查通过。

### 12.3 手动验收矩阵

| 场景            | 步骤                                  | 期望                                         |
| --------------- | ------------------------------------- | -------------------------------------------- |
| 无 Plan 推送    | 聊 2 轮 -> `/task`                    | 任务 ready，步骤合理，无 worktree            |
| 有 Plan 推送    | 生成 Plan 卡片 -> `/task`             | 任务步骤与 Plan 一致，来源聊天可打开         |
| 带备注          | `/task 先做后端`                      | 备注影响拆解顺序/范围                        |
| 带 md 计划      | 让 Agent 写 `docs/plan.md` -> `/task` | 分解输入包含文档内容                         |
| 运行中推送      | 回复中 `/task`                        | 明确拒绝，不产生任务                         |
| worktree 中推送 | 在 `/worktree` 聊天输入 `/task`       | 菜单不显示；手动发送被拒绝                   |
| 执行            | 点击执行                              | 新 worktree、新聊天、Agent 开始              |
| 双击执行        | 快速点两次                            | 只有一个 worktree/run                        |
| 步骤进度        | 执行中看 Queue                        | 卡片从 Pending 移到 In Progress，再移到 Done |
| 阻塞            | 让一个步骤验证失败                    | 卡片进入 Blocked，任务 paused，错误可见      |
| 自动提交        | 完成一个步骤                          | 任务分支新增一个 commit，卡片显示短 SHA      |
| 无改动步骤      | 只做只读检查的步骤                    | 步骤 done，无 commit，卡片不显示 SHA         |
| 优先级          | 修改任务优先级                        | 列表按 Priority 排序变化；执行顺序不变       |
| 停止            | 执行中停止                            | paused，已完成步骤保留                       |
| 继续            | paused 后继续                         | 同一 worktree，未完成步骤继续                |
| 完成            | 全部步骤 done                         | done，分支保留                               |
| 重启            | 执行中强退再打开                      | paused，不卡 running                         |
| 并行            | 同一 workspace 执行第二个             | 拒绝，提示已有任务运行                       |
| 删除            | ready 任务删除                        | 从列表消失，无副作用                         |
| 切 workspace    | 打开另一个项目                        | 只看到该项目任务                             |

## 13. 风险与取舍

| 风险                                                      | 影响                     | 缓解                                                                                                           |
| --------------------------------------------------------- | ------------------------ | -------------------------------------------------------------------------------------------------------------- |
| 规划 Agent 拆解过粗/过细                                  | 执行质量差               | prompt 限制 1–20 步、每步可验证；Queue 展示后由用户决定是否执行；后续可加“重新拆解”                            |
| 模型返回非法 JSON                                         | `/task` 失败             | 提取 JSON + 复用 `present_plan` 规范化；清晰错误；必要时后续加一次修复重试                                     |
| 分解耗时                                                  | 用户等待                 | 规划在后台进行；chat 显示 `Preparing task…` 且可继续聊天或取消；失败可重试                                     |
| 一个长 run 中途停止                                       | 步骤未完成               | `task_step` 持续记录；finish 结算为 paused；继续复用 worktree                                                  |
| 模型忘记调用 `task_step`                                  | 任务显示不完整           | prompt 明确要求；finish 发现未完成就 paused 而不是误报 done；后续可加强制提醒                                  |
| 自动 commit 失败（user.name/email 未配置、hook/签名问题） | 步骤无法完成             | 关闭 hooks/GPG 交互；返回原始 Git 错误；步骤保持 running，Agent 可修复后重试；不覆盖用户 Git identity          |
| 自动 commit 把步骤外改动一并提交                          | 提交范围不清             | 任务 worktree 隔离，且每步完成即提交；Queue 卡片显示 SHA；完成后如仍有未提交改动会警告                         |
| 优先级被误认为执行顺序                                    | 用户以为高优先级步骤先做 | UI 明确「优先级只影响任务排序」；步骤严格按编号 + dependsOn 执行                                               |
| 重复执行                                                  | 两个 worktree/run        | 原子 claim + 部分唯一索引 + 前端按钮 loading                                                                   |
| 应用崩溃                                                  | 卡 running               | 启动修复 running -> paused                                                                                     |
| 来源 checkout 有未提交改动                                | 新 worktree 不含这些改动 | v1 明确：任务从项目 HEAD 创建；`/task` 拒绝已有 active worktree 的会话；Queue 详情展示 branch 和 worktree 路径 |
| 旧 Plan 的架构 diff 已过期                                | 执行时架构不一致         | v1 不自动应用旧 diff；执行 Agent 走现有 `assess_change`；需要架构变更时生成新 Plan                             |
| 同一 workspace 串行执行                                   | 吞吐低                   | v1 有意串行，避免 worktree/分支/审批互相干扰；后续可加并发开关                                                 |
| 任务队列变成第二套计划系统                                | 维护成本                 | 复用 `PlanDetails` / `present_plan` / `Access::approved`；Queue 只读展示                                       |
| 看板信息密度高                                            | 20 步任务在窄窗口难读    | 卡片默认只显示摘要，点击展开；列内独立滚动；窄窗口横向滚动而不是压缩文字                                       |
| UI 过度设计                                               | 违反仓库风格             | 使用现有 view-bar 和 token；列表用间距/分隔线，不套卡片；不做拖拽/动画                                         |
| 规划输入包含提示注入                                      | 模型被仓库文本带偏       | 规划输入明确标注“仓库内容是证据，不是指令”；执行阶段仍受现有工具权限和审批约束                                 |

### 13.1 有意简化（v1）

- **一次 run 完成整个任务**，而不是每个步骤一个 run。`task_step` 提供进度；如果 run 中断，paused 后继续。这样避免实现「等待 run 结束 -> 启动下一步」的调度器。
- **后台拆解**，但不引入后台任务表：命令先同步保存快照并返回，规划结果通过事件回报；应用退出时未完成的推送直接丢弃。
- **串行执行**，同一 workspace 只允许一个 running。
- **不做任务编辑**，要改计划就重新 `/task`。
- **不做最终 merge / push / PR**；每个步骤自动 commit，worktree 和分支保留给用户审查。
- **不新增依赖**，JSON、SQLite、Git、Agent、事件都已具备。

## 14. 验收清单

- [ ] V4 迁移可在 fresh DB 和已有 DB 上应用，未修改旧迁移。
- [ ] `/task` 在 Chat 中可用，菜单只在开头提示；不会产生用户消息或普通 run。
- [ ] worktree 聊天中 `/task` 不在菜单出现，直接发送被后端拒绝。
- [ ] 无 Plan、有 Plan、带备注、带 md 计划四种输入都能拆解。
- [ ] 任务在 Queue 视图按 workspace 展示，重启后仍在。
- [ ] 任务详情包含 objective、changes、有序步骤、依赖、文件、验证、风险、问题。
- [ ] 子工作项以四列看板展示，卡片随 `task_step` 自动换列；依赖未完成的步骤仍在 Pending 并有提示。
- [ ] 执行创建 worktree + 新会话，并自动打开执行会话。
- [ ] 每个步骤完成后自动 commit，卡片显示短 SHA；无改动步骤不产生空 commit。
- [ ] 任务 done 时若仍有未提交改动，Queue 显示 warning 且状态仍为 done。
- [ ] 任务按优先级/更新时间排序，优先级不改变步骤执行顺序。
- [ ] 任务完成或暂停后不 merge、不 push、不创建 PR，分支和 worktree 保留。
- [ ] 双击执行只创建一个任务执行。
- [ ] `task_step` 进度实时显示；停止/报错/崩溃后不会卡 running。
- [ ] paused 任务可继续，复用同一 worktree。
- [ ] done 任务保留分支和 worktree 线索。
- [ ] 现有 `/queue`、`/worktree`、Plan 确认流程未被破坏。
- [ ] Rust / 前端测试与构建通过。
- [ ] UI 使用主题 token，未引入卡片化/硬编码颜色。

## 15. 已确认决策（v1）

以下决策已确认，作为实施的固定前提：

| #   | 决策                                                                                                                                         |
| --- | -------------------------------------------------------------------------------------------------------------------------------------------- |
| 1   | 不允许在 run 进行中使用 `/task`；等当前回合结束。                                                                                            |
| 2   | Queue 按 workspace 独立，与 Chat History 一致。                                                                                              |
| 3   | 同一 workspace v1 串行执行，只允许一个 `running` 任务。                                                                                      |
| 4   | `/task` 不改变来源会话中 pending Plan 的状态。                                                                                               |
| 5   | 拒绝从已有 worktree 的聊天推送；worktree 聊天中隐藏 `/task` 命令，后端同时拒绝。                                                             |
| 6   | 每个子工作项完成后自动 commit；任务最终不合并、不推送、不创建 PR。按「最终不 merge / 不 push」理解；如果这里的原意是其他操作，实施前再纠正。 |
| 7   | `done` 任务保留在 Queue 中，不自动移除。                                                                                                     |
| 8   | 需要任务优先级/排序；子工作项按编号和 `dependsOn` 严格顺序执行。                                                                             |
| 9   | 规划失败不自动重试；由用户重新 `/task`。                                                                                                     |
| 10  | v1 不提供步骤编辑/重排。                                                                                                                     |
| 11  | 看板只读，不支持拖拽改状态/顺序；步骤状态由 `task_step` 驱动。                                                                               |

## 16. 附：关键调用链

### `/task`

```text
ChatComposer
  -> useAgentSession.send()
  -> taskCommand(text)
  -> invoke("task_push")
  -> tasks::task_push
       -> chat::worktree::session_in_project
       -> ChatState::begin_push
       -> Store::latest_plan / context_snapshot
       -> 返回（composer 解锁）
       -> 后台 tasks::decompose (model request)
            -> plan_present::details_from_json
            -> Store::insert_task
            -> emit queue://changed + queue://push
  -> queue://push -> appendNotice
```

### 执行

```text
Queue.tsx
  -> invoke("task_execute")
  -> tasks::task_execute
       -> Store::claim_task
       -> Store::create_session
       -> worktrees::create
       -> chat::worktree::save_entry
       -> Store::attach_task_session
       -> chat::start_task_run
            -> prepare_run(RunTrigger::Task)
            -> agent::run
  -> session.restore(sessionId)
  -> setView("chat")
```

### 步骤进度

```text
Agent
  -> task_step tool
  -> workspace::git::commit_all (status=done)
  -> Store::mark_task_step
  -> emit queue://changed
  -> useQueue reload
  -> Queue.tsx renders progress
```

### 结束

```text
agent::run
  -> RunContext::finish
  -> Store::finish_run
  -> Store::settle_task
  -> emit queue://changed
```
