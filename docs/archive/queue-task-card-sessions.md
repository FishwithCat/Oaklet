# Queue Task：卡片级执行会话（目标模型）

> 状态：Draft，待评审
> 范围：目标模型、迁移路径与验收标准；本文件不修改任何代码
> 关系：取代 `docs/queue-task-view-implementation-plan.md` 中“任务级执行会话”的部分（§6.2、§7.4–§7.7，以及 §8 中“打开聊天”的交互）
> 约束：实施阶段的每个提交仍需单独审查，`git commit` 前必须获得明确授权

## 1. 摘要

把执行会话的粒度从“任务”改成“工作卡”：

- 一个任务仍然只创建一个 worktree、一条分支、一份不可变计划。
- 每张卡第一次执行时懒创建一个 session，作为这张卡的执行记录和上下文容器。
- 卡与卡之间自动推进：一张卡提交完成且 run 结束，立即启动下一张卡的 run。
- 卡运行期间会话是普通 chat，可以 steer；run 结束（done / failed / paused）后会话冻结，只能查阅。
- 卡会话不进入 History，只在 Queue 任务详情里出现。
- 完成卡不可交互、不可重做；失败或暂停的卡通过 Queue 的“继续”重试，复用同一会话。

**收益**：模型峰值上下文从“整个任务”降到“单张卡”；每张卡有独立 transcript、独立提交，可回看、可重试；steer 的作用域被限制在当前卡。

**代价**：跨卡只能靠提交和交接摘要传递；完成卡不能追问；worktree 所有权和清理规则必须从 session 上移到 task；自动推进引入了新的并发/崩溃边界。

## 2. 与现实现的差异

| 方面            | 现在                                   | 目标                                         |
| --------------- | -------------------------------------- | -------------------------------------------- |
| 执行会话        | 一个任务一个 `tasks.session_id`        | 每卡一个 `task_steps.session_id`，懒创建     |
| 上下文          | 全任务累积到一个 session               | 每卡独立 session，只带计划、前卡摘要和当前卡 |
| worktree 所有权 | 执行会话拥有，任务只记录路径           | 任务拥有，卡片会话借用                       |
| 推进方式        | 一个 run 内模型连续做完所有卡          | 一卡一个 run，结束后编排器自动起下一卡       |
| 结束结算        | run 结束统一结算任务                   | 每卡结算，任务状态由卡片状态聚合             |
| 重试            | 整个任务 resume 回同一会话             | 只重试当前失败/暂停的卡，复用它的会话        |
| 完成卡          | 可以在执行会话里继续聊                 | 冻结，只能查阅                               |
| UI 入口         | “打开聊天”切到 Chat 标签页             | 在 Queue 任务详情内查看卡片记录              |
| History         | 执行会话作为普通聊天出现               | 卡会话不出现，只有源讨论聊天                 |
| 数据            | `tasks.session_id` + `task_steps` 进度 | `task_steps` 增加 session、attempt、summary  |

现状的关键代码位置：

- 执行入口与会话/worktree 选择：`packages/core/src/tasks.rs` 的 `execute_task`、`execution_target`。
- 执行 prompt（一次列全部步骤）：`packages/core/src/tasks.rs` 的 `execution_prompt`。
- 进度工具与自动提交：`packages/core/src/tools/task.rs`。
- run 结束结算：`packages/core/src/chat/run/finish.rs` 的 `settle_task_run`。
- 会话到任务的查找：`Store::task_for_session`（`packages/core/src/store/tasks.rs`），目前按 `tasks.session_id`。
- History 查询：`Store::list_sessions`（`packages/core/src/store/sessions.rs`）。
- 计划确认路由：`session_confirm_plan`（`packages/core/src/chat/commands.rs`）。
- worktree 绑定与清理：`session_worktrees`（V2）、`Store::save_worktree`、`chat/worktree.rs`。

## 3. 概念模型

- **任务（Task）**：一个工作单元。拥有 worktree、分支、不可变计划和聚合状态。任务本身不再拥有执行会话。
- **卡片（Card / step）**：计划中的一项工作。拥有状态、attempt、交接摘要、提交 SHA 和（运行后）一个会话。
- **卡会话（Card session）**：普通 `sessions` 行，`kind = 'task_card'`。它是这张卡的执行记录与上下文容器，不是聊天标签页。
- **卡 run**：由队列编排器为某张卡启动的 run。任何时刻一个任务最多一个卡 run；它是这个 worktree 的唯一 writer。
- **源讨论（Source chat）**：`/task` 之前的普通聊天，仍可自由对话，仍出现在 History。

用户能输入的地方只有两处：源讨论聊天；正在运行的当前卡。其余都是只读视图。

## 4. 状态机与不变量

### 4.1 任务状态

```
ready --execute--> running --所有卡 done--> done
  ^                  |
  |                  +-- stop / 卡 failed / run error --> paused
  +----------------------- continue（第一张未完成卡） ---------------+
```

- `ready`：已拆解，未执行；没有 worktree、没有卡会话。
- `running`：已有 worktree，编排器正在推进；最多一个卡 run 活跃。
- `paused`：停止、失败、崩溃修复；可继续。
- `done`：所有卡 done；终态。

`tasks.status` 保留为显式列（列表查询和 `tasks_one_running_per_workspace` 需要），但它的语义是卡片状态的聚合，必须能由 `task_steps` 重新推导出来。

### 4.2 卡片状态

```
（无行）pending --run 启动--> running --task_step(done)+commit--> done
                                 |-- task_step(failed) / run error / stop / crash--> failed
failed --continue（新 attempt）--> running
```

- 没有行 = `pending`，保持现有约定，不在创建任务时插入 N 行。
- `failed` 是“当前未完成、需要人介入”的统一状态；`note` 区分失败原因。
- 完成卡不可变：没有 API 能把 `done` 改回 `running`。

### 4.3 不变量

1. 一个任务同时最多一张卡处于 `running`。
2. 严格顺序：第 N 张卡开始前，1..N-1 必须全部 `done`；`dependsOn` 也必须满足。
3. 一个任务最多一个活跃卡 run；同一 workspace 最多一个 `running` 任务（沿用 V4 唯一索引）。
4. `done` 卡必须有 `commit_sha`（确实无改动时允许 `NULL` + note 说明）和非空 `summary`。
5. `done` 卡不可交互、不可重做。
6. 卡 run 是任务 worktree 的唯一 writer；卡会话的只读查看不产生 run。
7. 只有当前卡的会话在 run 存活期间接受输入；其余会话冻结。
8. worktree 的生命周期由任务拥有；卡会话只借用，不拥有、不删除。

## 5. 数据模型

### 5.1 迁移 V5 / V6

V5 只增列，旧代码仍可运行：

```sql
-- 卡片会话与重试记录
ALTER TABLE task_steps ADD COLUMN session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL;
ALTER TABLE task_steps ADD COLUMN attempt INTEGER NOT NULL DEFAULT 0;
ALTER TABLE task_steps ADD COLUMN summary TEXT;

-- 会话类型：History 只显示 chat
ALTER TABLE sessions ADD COLUMN kind TEXT NOT NULL DEFAULT 'chat'
  CHECK (kind IN ('chat', 'task_card'));

CREATE INDEX task_steps_by_session ON task_steps(session_id);
CREATE INDEX sessions_by_kind ON sessions(workspace, kind, updated_at DESC);
```

编排层切换到卡会话后，V6 再删除任务对执行会话的引用：

```sql
ALTER TABLE tasks DROP COLUMN session_id;
```

说明：

- 迁移拆成 V5/V6：V5 应用后旧代码仍能读写数据库；V6 是编排层切换完成后的不可逆点，升级前需要备份。
- `summary` 与 `note` 分开：`note` 是失败/中断说明，`summary` 是完成时的交接摘要。两者都展示在卡片上，但只有 `summary` 进入下一卡 brief。
- `attempt` 在该卡每次启动 run 时 +1；用于展示“第 2 次尝试”，不做自动重试上限。
- V6 删除 `tasks.session_id`：旧任务的执行会话降级为普通聊天（留在 History），不再和任务关联。`DROP COLUMN` 要求 SQLite ≥ 3.35；仓库的 bundled rusqlite 0.42 满足，迁移失败会由启动自检暴露。
- `sessions.kind` 默认 `chat`，旧会话不受影响。
- `tasks` 不新增 `current_step`：当前卡由 `task_steps` 推导（第一张非 done 卡）。UI 的 `currentStep` 在读取时计算。
- 旧任务已有的 `done` 卡没有 `summary`，不回溯、不迁移；`summary` 的非空约束只作用于新的 `task_step(done)` 转换。

### 5.2 视图字段

`TaskStepView` 增加：

- `sessionId: Option<String>`
- `attempt: u32`
- `summary: Option<String>`

`TaskView`：

- 删除 `sessionId`；任务不再有单一执行会话。
- 增加 `currentStep: Option<u64>`。
- `steps` 里给出每张卡的会话，UI 据此打开对应记录。

前端 `queue-model.ts` 的类型同步调整；`sessionId` 从 `TaskView` 中移除，任务头的“打开聊天”一并删除。

## 6. 执行流程

### 6.1 执行 / 继续

`task_execute(task_id)`：

1. 校验任务属于当前 workspace，状态是 `ready` 或 `paused`。
2. 原子 claim：`ready/paused -> running`（沿用 `claim_task`）。
3. 首次执行时创建 worktree（沿用 `worktrees::create`），写入 `tasks.worktree_path/branch`；继续时校验 worktree 仍可用。
4. 找到第一张非 `done` 卡；没有则直接结算 `done`。
5. 通过 `start_card` 事务把该卡置为 `running`、`attempt + 1`。
6. 懒创建或复用该卡的 session。
7. 生成 brief（首次）或 retry prompt（后续 attempt）。
8. `start_task_run(..., task_id, step)` 启动 run。
9. 失败时：卡 `failed`，任务 `paused`，写 `error`；worktree 保留。

与现在不同：`task_execute` 不再返回“执行会话”给前端切 Chat，而是返回当前卡与它的 session id；前端留在 Queue 里展示。

### 6.2 卡片 brief

首次执行某张卡时，session 的第一条用户消息是 brief。它只包含跨卡必需的信息：

```text
任务：<title>
目标：<objective>
改动：<changes>

计划（共 N 张卡）：
  01. <title> [done, abc1234] — <summary>
  02. <title> [done, def5678] — <summary>
  03. <title> [current]
  04. <title>

当前卡 03：
  Outcome: ...
  Files: ...
  Depends on: ...
  Verification: ...

Worktree：分支 <branch>，基点 <base_sha>
最近提交：
  abc1234 oaklet: ... - step 1/4 ...
工作区状态：<git status --short 摘要>

规则：
- 只做当前卡，不要提前做后面的卡，也不要重做已完成的卡。
- 开始前 task_step(started)。
- 验证通过后 task_step(done, summary=...)。done 会自动 add/commit 当前 worktree。
- summary 必须写：改了什么、关键决策、下一张卡需要注意什么。
- done 后立即结束本轮，不要继续工作。
- 不要创建或切换 worktree，不要自行 git commit。
```

要点：

- **不带前序 transcript**，只带前卡 summary + commit SHA + 计划。
- 计划标题全部带上（一行一张），让模型知道全局，但只展开当前卡。
- 前卡 `summary` 是唯一的口头知识传递；`commit_sha` 是代码状态的锚点。
- `git log`/`git status` 让模型知道 worktree 的实际状态，减少“重新发现”。

### 6.3 卡片完成

`task_step(done)`：

1. 校验顺序：`step` 必须是当前卡（所有更早的卡都 done）。
2. 校验 `summary` 非空（建议 1–5 句，上限约 800 字符）。
3. 校验发起 `done` 的模型请求已包含该卡成功接收的所有 steer，且 `steer_results` 按编号逐条记录处理和验证结果。有遗漏时卡继续运行，模型补齐后再提交。任一要求无法完成时，调用 `task_step(failed, note)` 暂停任务。
4. 使用与接收 steer 相同的锁关闭输入，再在 worktree 执行 `git add -A`。无变化则 `commit_sha = NULL`，否则 commit。关闭输入后拒绝新消息并保留草稿。
5. 写 `task_steps.status = 'done'`、`commit_sha`、`summary`、`finished_at`。
6. 返回：“卡已完成。请用一句话总结并结束本轮，不要开始下一张卡。”
7. 发 `queue://changed`。

提交后如果模型继续修改，run 结束时 worktree 可能仍有未提交改动。处理规则：**不 amend、不自动并入下一卡**；任务 `paused`，`error = "Uncommitted changes remain after the card commit."`，由用户决定用终端处理还是继续。

### 6.4 自动推进

触发点在 run 结束结算之后，而不是模型自己继续：

1. `settle_task_run` 读取任务与当前卡。
2. 若仍出现待确认计划（卡 run 不应产生计划，见 §6.7）：任务 `paused`，错误写“Waiting for plan confirmation.”，不推进。
3. 若当前卡 `done` 但 worktree 仍有未提交改动：任务 `paused`，错误写“Uncommitted changes remain after the card commit.”，不推进（见 §14 第 1 项）。
4. 若当前卡 `done` 且所有卡都 `done`：任务 `done`，结束。
5. 若当前卡 `done` 但还有后续卡：任务保持 `running`，调用 `start_next_card`。
6. 若当前卡未 `done`（停止、报错、模型提前结束）：卡 `failed`，任务 `paused`，不推进。
7. `start_next_card` 在事务里做 CAS：任务仍 `running`、当前卡 `done`、下一卡非 `done`，才把下一卡置 `running` 且 `attempt + 1`。
8. 事务外启动 run；启动失败则卡 `failed`、任务 `paused`，避免停在 `running`。
9. 前端收到 `queue://changed` 后自动选中新的当前卡。

自动推进必须幂等：重复调用只会看到“下一卡已 running”或“任务已不是 running”。

### 6.5 停止

`task_stop`：

- 只允许停止 `running` 任务。当前卡有活跃 run 时，取消 run，结算把未完成卡置 `failed`，`note = "Stopped."`，任务置 `paused`。
- 上一张卡已经完成、下一张卡还没有注册 run 时，Stop 直接把任务置 `paused`。已 `done` 的卡保留提交和摘要。
- 自动推进领取下一张卡和注册 run 时都检查任务状态。Stop 先暂停任务时，下一张卡不会启动。

### 6.6 崩溃与启动修复

启动时（沿用现有修复）在同一事务里：

```sql
UPDATE tasks SET status = 'paused', error = 'Oaklet closed before this task finished.'
WHERE status = 'running';

UPDATE task_steps SET status = 'failed', note = COALESCE(note, 'Interrupted when Oaklet closed.')
WHERE status = 'running';
```

- 卡会话与 transcript 保留；继续时在同一会话里追加 retry turn，`attempt + 1`。
- 崩溃后不自动推进，必须由用户点“继续”。

### 6.7 卡片内不产生计划

卡片是已经拆解好的实施单元，正常情况下不应该在执行中再生成待确认计划。v1 直接关掉这条路径：

- `plans_turn(RunTrigger::Task) = false`：卡 run 不注册 `present_plan`，`assess_change` 判定需要计划时，模型只能按 brief 的指示调用 `task_step(failed, note)` 并停止。
- 结算把当前卡置 `failed`，`note` 写“Needs an architecture plan; re-plan before continuing.”；任务 `paused`，不推进。
- 用户要处理架构变更，回到普通聊天走 `/arch` / 计划确认，然后重新 `/task` 一个任务；卡内不提供“确认计划后继续”。
- `task_for_session` 与 `session_confirm_plan` 里的任务分支不再需要：卡 run 不会产生待确认计划，旧任务也不再关联执行会话。可以一并删除。
- 这样也移除了“计划待确认期间卡片该是什么状态”的问题（§14 第 2 项）：不需要 `blocked` 状态。

### 6.8 失败与重试

- 失败只有三种来源：`task_step(failed, note)`、run 报错/停止、进程崩溃。
- 失败后任务 `paused`；Queue 上的“继续”重试当前卡。
- 重试复用同一 session，追加一条短 prompt：

```text
第 2 次尝试。上一次失败：<error>。
当前 worktree 状态：<git status 摘要，最近一次 commit>。
只完成当前卡 03，不要重做已完成的卡；按规则 task_step(done, summary=...)。
```

- 重试会让该卡 session 的上下文包含上一次尝试，这是有意的：调试信息不丢。代价是多次失败后上下文变大；必要时在重试前对该 session 做一次手动压缩。

## 7. 上下文与成本

- 峰值上下文 = 单卡 brief + 该卡的模型步 + 工具输出，不再随任务卡数线性增长。
- 固定前缀（system + skills + tools，实测约 5.3k）每张卡首次 run 付一次冷启动；相比整任务 80k+ 的峰值，这是可接受的。
- 任务级缓存命中率会下降（当前实测约 99%），但总 prompt 量显著下降；最终以真实任务计量为准。
- 真正要守住的是**交接质量**，不是 token 数：没有 summary 的卡会话等于把一个大上下文拆成 N 个失忆上下文。

## 8. 会话生命周期与可见性

- **懒创建**：某张卡第一次运行前创建 session；未运行的卡没有会话。
- **标题**：`<任务标题> · 03/05 <卡标题>`；重试不新建，attempt 记在 `task_steps.attempt`。
- **kind**：`task_card`。History 查询增加 `s.kind = 'chat'` 过滤；归档历史同样过滤。
- **打开方式**：只在 Queue 任务详情里；不创建 Chat 标签页，不通过 `onOpenSession` 切走。
- **输入**：仅当该卡是当前卡且 run 存活时接收 steer。成功接收的消息立即写入卡会话，停止、失败或崩溃后仍由同一张卡在继续时处理。提交开始时关闭输入，run 结束后会话只读。只有队列编排器能为卡会话启动 run。
- **冻结后的例外**：查看 diff、打开终端。卡内不再有计划确认（§6.7）。
- **job notice**：卡 run 启动的后台 job 若在 run 结束后完成，不允许唤醒已冻结的卡会话；记录为 muted event，或直接投递到任务详情，不启动 run。
- **purge**：清理 workspace 历史会删除卡会话，`task_steps.session_id` 置空；任务与 worktree 保留，卡视图显示“记录已删除”。
- **任务删除**：`running` 不允许删除，先停止。`ready / paused / done` 可删除，卡会话、worktree 和任务分支一并删除。
  - 同一任务的删除和执行（含 Continue、自动推进）串行。删除先开始时，Continue 等删除结束后再读取任务。Continue 先领取任务时，删除检查到任务仍在执行便拒绝，跳过所有 Git 操作。
  - 顺序固定为：worktree → 分支 → 卡会话 → 任务行。每一步失败都中止并保留任务，便于重试。
  - 移除 worktree：有未提交改动时需要二次确认并 force；路径不存在时跳过（幂等）。
  - 删除分支：在项目 checkout 执行 `git branch -D <tasks.branch>`；`tasks.branch` 为空或分支不存在时跳过。只删 `tasks.branch` 记录的分支，删除前确认它既不是项目当前分支，也不被其他 worktree 占用；不满足则中止，不做部分删除。
  - 分支删除后提交只能靠 reflog 短期找回；确认框必须显示分支名，并说明 worktree、分支和卡会话都会被删除。
  - 不动远端分支：已推送的远端分支需要用户自行删除。
  - 最后删除该任务的卡会话（`sessions.kind = 'task_card'` 且 `task_steps.session_id` 指向它），再删除任务行（`task_steps` 级联）。
  - DB 删除失败时任务保留，但 worktree/分支可能已移除；再次删除会跳过已不存在的 worktree 和分支并成功。

## 9. worktree 所有权

- 任务拥有 worktree：`tasks.worktree_path` / `tasks.branch` 是权威记录。
- 第一张卡的会话创建时，用现有 `chat::worktree::save_entry` 把 worktree 挂到该会话，Files / Source Control / Terminal 才能在卡会话里工作。
- 后续卡的会话复用同一个路径：只写 `active`，不重复写 `created`；不要为每张卡创建新 worktree。
- 清理守卫：任何删除/归档逻辑在移除 worktree 前，除了检查 `session_worktrees` 引用，还必须检查 `tasks.worktree_path`；被任务引用的路径一律保留——`task_remove` 自身是唯一例外，它先解除任务引用再删除。
- 卡会话里禁用 `/worktree` 与“退出 worktree”操作；执行 prompt 也明确禁止切换 worktree。
- 任务删除时由任务负责移除 worktree 和分支（§8）；卡会话归档不触发 worktree 删除。

## 10. UI

### 10.1 Queue 任务详情

- 任务头：状态、进度、分支、来源聊天、执行/继续/停止/删除（沿用现有动作矩阵）。
- 卡片看板：pending / running / failed / done 四列（现有 `StepBoard`），卡片可选中。
- 卡片视图（选中卡后在详情内展开）：
  - 状态、attempt、summary、commit SHA、验证结果。
  - 该卡提交的 diff（`git diff <parent>..<commit>`），不是 live worktree 的 diff。
  - transcript：复用聊天消息渲染，只读；running 时显示 composer 用于 steer。
  - 失败时显示 note 和“继续”入口（与任务头的继续是同一动作）。
- 自动跟随：任务 running 时，`queue://changed` 后自动选中当前卡；用户手动选别的卡时不强制跳回。
- 移除“打开聊天”；任务不再有单一执行会话可打开。
- 动作矩阵调整：`ready` 执行/删除；`running` 停止（不可删除）；`paused` 继续/删除；`done` 删除。删除需要二次确认，显示分支名，并说明卡会话、worktree、分支都会被删除。
- 卡会话不创建标签页；如需全屏，可以在 Queue 内部放大，不影响 History。

### 10.2 History

- `session_list` 过滤 `kind = 'task_card'`；归档列表同样过滤。
- 源讨论聊天仍然出现。
- 卡会话的标题只用于 Queue 内部展示。

## 11. 迁移

1. V5 只做增量，不改 V0–V4；V6 在编排层切换完成后删除 `tasks.session_id`。
2. V5 应用后旧版本二进制仍可启动；V6 之后旧版本无法读取新库，升级前备份。
3. 旧任务不做兼容：`tasks.session_id` 删除后，旧任务的执行会话变成普通聊天，留在 History；卡视图没有它们的 transcript。
4. 旧任务如果继续执行，按新模型走：已 `done` 的卡跳过，当前卡懒创建新会话；没有 `summary` 的历史卡在 brief 里只带标题和 commit SHA。
5. 旧任务已有的 `done` 卡没有 `summary`，不回溯；非空校验只作用于新的 `done` 转换。
6. 旧任务删除时，卡会话（没有）和 worktree 按 §8 处理；它的旧执行聊天不会被删，仍留在 History。
7. 启动修复对新旧任务使用同一条 SQL：`running -> paused`，`running` 卡 -> `failed`。

## 12. 验收标准

1. 执行一个 `ready` 任务：只创建一个 worktree；只创建第一张卡的会话；只运行第一张卡。
2. 第一张卡 `done` 且 commit 后，第二张卡会话被创建并自动开始运行，不需要用户点击。
3. Queue 能看到每张卡的 transcript、summary、commit、diff；History 看不到这些会话。
4. 在第二张卡运行中追加一条要求，它出现在第二张卡的 transcript 里，并进入第二张卡的提交。
   - 如果 steer 先被接收，当前卡必须处理并验证后才能提交。如果提交先关闭输入，后续发送会被拒绝，草稿保留。
5. 第二张卡运行中停止：任务 `paused`，第二张卡 `failed`，第三张卡不启动；继续后在同一会话里 attempt 2。
6. 第三张卡失败：前两张卡保持 `done` 且不可交互；任务 `paused`；继续只重试第三张卡。
7. 完成卡没有 composer，只有查阅；没有“重试”按钮。
8. 崩溃后重启：任务 `paused`、运行中的卡 `failed`；继续可用。
9. 卡内需要架构变更：不生成计划卡片；卡 `failed` + note，任务 `paused`，不新增 `blocked` 状态。
10. 归档/清理不会删除仍被任务引用的 worktree。
11. 删除一个 `done` 任务：卡会话、任务行、worktree、任务分支一起删除；`running` 任务拒绝删除，必须先停止。
12. 分支被项目 checkout 或其他 worktree 占用时，删除中止，任务和卡会话保留。
13. `cargo test`、`cargo clippy --all-targets`、`pnpm --dir packages/desktop test`、`pnpm --dir packages/desktop build` 通过。

## 13. 风险

- **自动推进的竞态**：结算、停止、继续、崩溃修复可能同时发生；必须用 `start_next_card` 的事务 CAS 和任务状态双保险。
- **交接质量**：summary 变必填只是底线；拆解质量差时，卡片仍然会互相踩。需要观察真实任务的重试率。
- **worktree 清理回归**：所有权从 session 上移到 task，最容易出“归档一张卡把工作树删了”的问题；任务删除是唯一允许移除的路径。
- **删除的原子性**：文件系统和 Git 操作不能与 DB 删除同事务；固定 worktree → 分支 → 卡会话 → 任务行的顺序，失败即中止，已不存在的对象跳过，保证重试可收敛。
- **分支误删**：只删 `tasks.branch` 记录的分支，删除前校验它不是项目当前分支、不被其他 worktree 占用；确认框显示分支名。删除分支会让提交只能靠 reflog 找回，这是用户明确接受的行为。
- **UI 嵌入**：在 Queue 内复用 transcript/composer 是新组件边界，需避免创建隐藏标签页和重复订阅。
- **重试上下文膨胀**：同一会话追加多次失败尝试；必要时在重试前压缩。
- **能力损失**：完成卡不能追问，用户只能读记录；如果实际使用中“想问一句”的频率很高，再考虑只读 Q&A，但那时要重新回答“读哪个版本”。
- **旧任务**：不做兼容意味着旧任务的执行聊天与任务脱钩；这是明确接受的代价。

## 14. 本轮已定问题

1. `task_step(done)` 之后仍有未提交改动：任务 `paused` 并告警，不 amend、不并入下一卡。
2. 卡内计划：正常情况不应出现；v1 关闭卡内计划呈现，需要架构变更时 `failed + note`，不新增 `blocked` 状态。
3. 任务删除：卡会话、worktree、任务分支一并删除；`running` 先停止；远端分支不动。
4. 每卡暂停：不做，保持自动推进。
5. 旧任务：不处理、不回填、不标注；`tasks.session_id` 直接删除。

## 15. 分阶段实施

1. **存储层**：V5 迁移、`task_steps.session_id/attempt/summary`、`sessions.kind`、`tasks.session_id` 删除、History 过滤、视图字段、移除 `task_for_session` 的任务路径。此阶段不改变执行行为。
2. **编排层**：`start_card` / `start_next_card` / 每卡 brief / `task_step(done, summary)` / 每卡结算 / 自动推进 / 停止与崩溃修复 / `plans_turn(Task) = false`。
3. **UI**：Queue 内卡片视图与只读 transcript、running 时 composer、自动跟随、移除“打开聊天”、动作矩阵与删除确认。
4. **收尾**：worktree/分支清理守卫、任务删除级联、测试与手动验收。
