# Queue Task 卡片会话实现计划

> 状态：Draft，待评审  
> 设计依据：[`queue-task-card-sessions.md`](./queue-task-card-sessions.md)  
> 范围：存储、编排、UI、清理、测试与提交拆分  
> 约束：本文件只描述计划。每个提交独立审查；`git commit` 需要明确授权；迁移文件一旦应用不得修改。

## 1. 一页结论

- 目标模型不变：任务拥有 worktree/分支/计划，每张卡懒创建一个会话，一卡一 run，卡间自动推进。
- 代码分 **4 个阶段、9 个提交**。每个提交都可编译、可测试；C3 是唯一的大提交，建议整体评审。
- 最先做存储层，但把 `tasks.session_id` 的删除推迟到编排层切换完成之后：**V5 只增列，V6 才删列**（见 D1）。
- 自动推进的竞态用 `task_steps` 的 `running` 行做原子占位，不新增 `tasks.current_step` 列（见 D2）。
- 卡会话的读取与流式更新复用现有 `useAgentSession` 缓存和 `useAgentEvents`，不另建一套事件订阅（见 D7）。
- 最大风险不是迁移，而是自动推进的重复启动和 worktree 所有权回归；两者都有专门的并发/回归测试。

## 2. 本计划新增的实现决策

设计文档没有展开到函数级。下面 8 条是为了让实现可落地而做的选择，**需要确认**；其中 D1/D5/D8 会影响 schema 或外部行为，其余是内部实现选择。

| 编号 | 决策                                                                     | 理由                                                                                             | 影响                                                    |
| ---- | ------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------ | ------------------------------------------------------- |
| D1   | 迁移拆成 V5（增列）和 V6（删 `tasks.session_id`）                        | V5 应用后旧代码仍能运行；编排层切换完成后再删列，避免“迁移成功但代码半截”的窗口                  | 最终 schema 与设计 §7 一致，只是多一个迁移版本          |
| D2   | 用 `task_steps.status='running'` 作为当前卡的原子占位                    | 这张行本来就是“当前卡”的权威状态；不需要新增列，也不会和计划顺序脱节                             | `claim_step` 用 `BEGIN IMMEDIATE`，同一任务只有一个赢家 |
| D3   | 所有启动路径收敛到 `tasks::advance_card`                                 | 首次执行、自动推进、继续、崩溃恢复后的重试走同一条代码路径                                       | 减少四套分支；失败处理只有一处                          |
| D4   | `session.kind` 用独立查询，不扩展 `SessionMeta`                          | 只有 `session_send`/`confirm_plan`/`archive` 三处需要判断；避免改动所有 `SessionMeta` 构造和测试 | 新增 `Store::session_kind`                              |
| D5   | 卡片会话的 `session_send` 只在“该卡 run 存活”时放行                      | 防止 done 卡被普通消息重新启动成 chat run；steer 仍走同一个命令                                  | 不新增发送命令，只在入口加校验                          |
| D6   | 卡片 diff 由后端新命令 `task_step_diff` 提供                             | 前端不应直接跑 git；需要校验 workspace、task、step 和 commit 归属                                | 新增一个只读命令                                        |
| D7   | Queue 复用 `useAgentSession` 的 sessions 缓存                            | 现有 store 已处理流式增量、pending、审批、计划；另起 hook 会重复订阅并产生两套消息状态           | `loadSession`/`sendToSession` 两个非标签页入口          |
| D8   | 删除任务时 worktree 采用“先普通删除，脏则返回专用错误，再 force”的两段式 | 保留二次确认，又不把 force 变成默认行为                                                          | `task_remove` 增加 `force` 参数                         |

如果以上决策有不同意见，先只改本文件，不动代码。

## 3. 改造后的调用链

```text
task_execute
  └─ claim_task(ready|paused -> running)
       └─ advance_card
            ├─ first_unfinished = 第一张非 done 卡（含 failed）
            ├─ claim_step(BEGIN IMMEDIATE, running 行)
            ├─ ensure_task_worktree（仅第一次创建）
            ├─ ensure_card_session（懒创建，kind = task_card）
            ├─ card_brief（只描述当前卡）
            └─ start_task_run(step)

run 结束
  └─ settle_card_run(task_id, step, run_status)
       ├─ 卡 done + 无脏改动 + 还有卡 -> 保持 running，返回 next
       ├─ 卡 done + 无脏改动 + 最后一张 -> task done
       ├─ 卡 done + 有脏改动 -> task paused + warning
       └─ 卡未 done / 失败 / 停止 -> 卡 failed + task paused
            └─ next 存在时 -> advance_card(next)
```

关键点：

- `task.status` 在卡与卡之间保持 `running`；当前卡的唯一性由 `task_steps` 的 `running` 行保证。
- run 的结算必须知道它服务的是哪张卡，因此 `RunContext` 增加 `task_step: Option<u64>`。
- 卡会话只是 worktree 的借用者；`tasks.worktree_path` 是权威记录。

### 3.1 开工前检查

- [ ] `packages/core` 的 `cargo test`、`cargo clippy --all-targets` 在改动前是绿的。
- [ ] `pnpm --dir packages/desktop test`、`pnpm --dir packages/desktop build` 在改动前是绿的。
- [ ] 备份 `~/Library/Application Support/com.oaklet.desktop/oaklet.db`（V6 不可逆）。
- [ ] 确认 bundled SQLite ≥ 3.35（`DROP COLUMN`）；当前开发机 `sqlite3` 为 3.54，仍需在 `rusqlite` 测试里覆盖。
- [ ] 没有其他正在运行的 Oaklet 实例占用同一个数据库。

### 3.2 粗略工作量

含测试的净变更估算，用于评审排期，不是承诺：

| 提交 | 估算    |
| ---- | ------- |
| C1   | ~250 行 |
| C2   | ~350 行 |
| C3   | ~800 行 |
| C4   | ~250 行 |
| C5   | ~700 行 |
| C6   | ~250 行 |
| C7   | ~150 行 |
| C8   | ~450 行 |

## 4. 提交序列

| #   | 提交标题                                                      | 阶段 | 主要范围                                      | 结束时可用状态            |
| --- | ------------------------------------------------------------- | ---- | --------------------------------------------- | ------------------------- |
| C0  | `docs: add the card-session implementation plan`              | 0    | 本文件                                        | 仅文档                    |
| C1  | `feat(store): add V5 card-session columns`                    | 1    | V5、视图字段、History 过滤                    | 旧行为不变                |
| C2  | `feat(store): claim one card run at a time`                   | 1    | 存储层 CAS、attempt、summary、worktree 归属   | 旧行为不变                |
| C3  | `feat(tasks): execute one card per session`                   | 2    | V6、`advance_card`、brief、每卡结算、自动推进 | 新模型端到端可用          |
| C4  | `feat(tasks): require card summaries and guard card sessions` | 2    | summary 必填、会话入口守卫                    | 设计约束全部生效          |
| C5  | `feat(queue): show the selected card transcript`              | 3    | 卡片视图、只读 transcript、composer、diff     | Queue 内可查看/steer      |
| C6  | `feat(queue): follow the running card and simplify actions`   | 3    | 自动跟随、动作矩阵、删除确认                  | UI 与设计 §10 一致        |
| C7  | `fix(worktrees): protect task-owned worktrees`                | 4    | 清理守卫                                      | 归档不会误删任务 worktree |
| C8  | `feat(tasks): delete card sessions, worktree and branch`      | 4    | 删除级联、分支校验、force                     | 设计 §8 完成              |

C3 与 C4 建议连续评审：C3 结束时如果 summary 还是可选，模型可能不写交接信息；C4 补上强制校验后才是完整模型。

## 5. 每个提交的细则

### C0 文档

- 新增本文件。
- 不改 `docs/queue-task-card-sessions.md`；D1 批准后再回写设计文档 §7 的迁移编号。

### C1 `feat(store): add V5 card-session columns`

**目标**：schema 和读模型先到位，执行路径完全不变。

**文件**

- `packages/core/migrations/V5__task_card_sessions.sql`（新增）
- `packages/core/src/store/tasks.rs`
- `packages/core/src/store/sessions.rs`
- `packages/core/src/store/worktrees.rs`
- `packages/core/src/store/migrations.rs`（仅测试）

**改动**

1. V5 只做增量：

   ```sql
   ALTER TABLE task_steps ADD COLUMN session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL;
   ALTER TABLE task_steps ADD COLUMN attempt INTEGER NOT NULL DEFAULT 0;
   ALTER TABLE task_steps ADD COLUMN summary TEXT;

   ALTER TABLE sessions ADD COLUMN kind TEXT NOT NULL DEFAULT 'chat'
       CHECK (kind IN ('chat', 'task_card'));

   CREATE INDEX task_steps_by_session ON task_steps(session_id);
   CREATE INDEX sessions_by_kind ON sessions(workspace, kind, updated_at DESC);
   ```

2. `TaskStepView` 增加：

   ```rust
   pub session_id: Option<String>,
   pub attempt: u32,
   pub summary: Option<String>,
   ```

   `StoredStep` 与 `hydrate` 的 `SELECT` 同步增加三列；`attempt` 从 `i64` 转 `u32` 时取 `max(0)`。

3. `TaskView` 增加 `current_step: Option<u64>`，规则与现有前端 `currentStepNumber` 完全一致。它只是 UI 的“当前焦点”，**不是编排用的下一张卡**：

   - 有 `running` 行 → 该行编号；
   - 任务不是 `running` → `None`；
   - 有 `failed` 行 → `None`；
   - 否则第一张 `pending`。

   这段规则只保留一份，放在 `TaskView::current_step()`；前端 C5 改为读字段。编排层用另一个函数 `first_unfinished(task)`（第一张非 done，包含 failed），两者不能混用。

4. History 过滤：

   - `Store::list_sessions` 增加 `AND s.kind = 'chat'`；
   - `Store::archived_sessions` 增加 `AND s.kind = 'chat'`。

5. `create_session` 不变（默认 `chat`）；新增 `create_task_card_session` 留给 C2。

**测试**

- 新库迁移到 V5 后：`sessions.kind` 默认 `chat`；`task_steps` 三列存在；`tasks.session_id` 仍在。
- 插入一个 `kind='task_card'` 的会话，`list_sessions` 和 `archived_sessions` 都不返回它。
- 手工插入 `task_steps` 的 `session_id/attempt/summary`，`task()` 能读回。
- `current_step` 的四种分支各一例。

**验证**

```bash
cd packages/core
cargo test store::tasks::tests store::sessions store::migrations
cargo clippy --all-targets
```

**完成定义**：旧执行流程的测试全部不改也能通过；History 里看不到 `task_card`。

### C2 `feat(store): claim one card run at a time`

**目标**：把“当前卡”的原子占位、attempt、summary、worktree 归属做成存储层 API，暂不接调用方。

**文件**

- `packages/core/src/store/tasks.rs`
- 需要时 `packages/core/src/store/worktrees.rs`

**改动**

1. 新增：

   ```rust
   pub enum StepClaim {
       Started(u32),          // attempt
       AlreadyRunning(u64),   // 已被另一路启动的卡
       NotRunning,
   }

   pub fn claim_step(&self, task_id: &str, step: u64, now: i64)
       -> Result<StepClaim, String>;

   pub fn set_step_session(&self, task_id: &str, step: u64, session_id: &str)
       -> Result<(), String>;

   pub fn create_task_card_session(&self, id: &str, workspace: &str, now: i64)
       -> Result<Session, String>;

   pub fn attach_task_worktree(
       &self, id: &str, worktree_path: &str, branch: Option<&str>, now: i64,
   ) -> Result<(), String>;
   ```

2. `claim_step` 在一个 `BEGIN IMMEDIATE` 事务中：

   - 确认任务仍是 `running`，否则 `NotRunning`；
   - 若已有 `running` 行：同一步返回 `AlreadyRunning(step)`，不同步返回错误；
   - 读计划，确认 `step` 恰好是第一张非 `done` 卡；否则报错；
   - 已有行（`failed`）→ `status='running', attempt=attempt+1, note=NULL, finished_at=NULL`；
   - 无行 → `INSERT ... status='running', attempt=1`；
   - 提交并返回 `Started(attempt)`。

   并发测试开两个 `Store`、8 个线程，要求恰好一个 `Started`，`attempt == 1`。

3. `finish_task_step` 增加 `summary: &str` 参数并写入 `summary` 列；同步把现有工具调用和测试调用改为传 `""`，但**不校验**（校验在 C4）。

4. `attach_task_worktree` 取代 `attach_task_session` 的 worktree 部分；`attach_task_session` 暂时保留，C3 删除。

**测试**

- 首次 claim → `attempt=1`；再次 claim 同一步 → `AlreadyRunning`；`failed` 后重试 → `attempt=2`。
- 跳卡 claim → 错误；`done` 卡 → 错误。
- 8 线程并发 → 一个赢家。
- `set_step_session` 写读一致；`create_task_card_session` 的 `kind` 为 `task_card`。
- `finish_task_step` 的 summary 原样返回。

**验证**：`cargo test store::tasks::tests && cargo clippy --all-targets`。

**完成定义**：存储层具备新模型所需的全部写操作，旧代码仍走旧路径。

### C3 `feat(tasks): execute one card per session`

**目标**：切换执行模型；这是本计划的核心提交。

**文件**

- `packages/core/migrations/V6__drop_task_session.sql`（新增）
- `packages/core/src/store/tasks.rs`
- `packages/core/src/tasks.rs`
- `packages/core/src/chat/run.rs`
- `packages/core/src/chat/run/finish.rs`
- `packages/core/src/chat/commands.rs`
- `packages/core/src/tools/task.rs`（只改调用签名，summary 在 C4）
- `packages/core/src/lib.rs`（仅在新增命令时）

**改动**

1. V6：

   ```sql
   ALTER TABLE tasks DROP COLUMN session_id;
   ```

   删除 `TASK_COLUMNS`、`StoredTask`、`TaskView`、`hydrate` 中的 `session_id` 字段，删除 `attach_task_session` 和 `task_for_session`。

2. `RunContext` 增加 `task_step: Option<u64>`；`prepare_run` 与 `start_task_run` 增加 `step` 参数，一路传到结算。

   `TaskStepTool` 也带上这个 `step`，并在 `execute` 开头拒绝 `args.step != self.step`：一次 run 只能推进一张卡。否则模型可以在第一卡的会话里调用第二卡的 `task_step`，自动推进再为第二卡建一个会话，造成同一张卡两个会话。

   `agent::workspace_tools` 对 task run 不再注册 `WorktreeTool`（进入/退出 worktree），保证卡内不能切走。

3. `tasks.rs` 新增/改写：

   ```rust
   struct TaskExecution { task: TaskView, session_id: String }

   async fn advance_card(
       app: &AppHandle, state: &SharedState, window: &str,
       task_id: &str,
   ) -> Result<TaskExecution, String>;

   async fn ensure_task_worktree(...) -> Result<(Checkout, bool), String>;
   async fn ensure_card_session(...) -> Result<(String, String, bool), String>;
   fn card_brief(task: &TaskView, step: &TaskStepView, resume: bool) -> String;
   ```

   `advance_card` 流程：

   1. 重新读任务，必须 `running`；取 `first_unfinished`（第一张非 done，包含 failed），没有则结算 `done` 并报“已完成”。
   2. `claim_step`：`Started` 继续；`AlreadyRunning` 读取赢家的会话并返回，尚未写入 session 时报“另一张卡正在启动”，不要暂停任务；`NotRunning` 报错。
   3. `ensure_task_worktree`：已有 `worktree_path` 就 `worktrees::validate`，没有就创建并 `attach_task_worktree`。
   4. `ensure_card_session`：`task_steps.session_id` 有效则复用；否则创建 `kind='task_card'`，`save_entry`（首卡 `created=true`，后续 `created=false`），`set_step_session`。
   5. 组装 `NewUserTurn`，标题用卡标题（仅新会话），`start_task_run(..., step)`。
   6. 任一步失败：`fail_task_step` + `settle_task(paused)`；若还没创建 worktree，`restore_task(previous)`。

   `ensure_card_session` 复用会话时必须确认 `session_worktrees.active.last().path == task.worktree_path`；不匹配则报错，不静默再挂一个。

   旧的 `execution_target` 还会检查 `plan_state(session_id).pending`；卡 run 不再产生计划，这个检查随函数一起删除。

4. `execution_prompt` 改为 `card_brief`，只描述当前卡：

   - 任务级：标题、目标、改动、分支、base（取该任务首个卡会话 worktree entry 的 `base_commit`；缺失时省略 base 并改用最近 20 条 `git log`）；
   - 完整计划一行一张卡：`01 [done] 标题 — summary（commit abc1234）`，done 卡 summary 为空时用标题 + SHA；
   - 当前卡：outcome、files、dependsOn、verification、attempt、上次 note；
   - `git log --oneline base..HEAD`（最多 20 行）与 `git status --porcelain`；
   - 规则：只做当前卡；开始/完成都调用 `task_step`；完成后结束本轮，不要开始下一卡；不要手动 commit；不要切换 worktree；需要架构变更时 `failed + note`。

   prior summary 每条截断到 400 字符，当前卡完整；总 brief 超过约 8k 字符时优先截断 done 卡的 summary。

   `TaskStepTool::next_hint` 同步改为“本卡完成，结束本轮；下一卡会自动开始”，不再提示下一张卡的编号。

5. `task_execute`：保留 `claim_task`，然后调 `advance_card`；失败处理改为“先重读任务状态，已被 stop/结算改掉就不再写；否则有 worktree → paused，无 worktree → 恢复原状态”。

6. `task_stop`：不能只看 `current_step`，因为卡 done 后 run 可能还在收尾。遍历该任务的 `task_steps.session_id`，找有 live run 的会话并 `stop_session_now`；没有 live run 就直接 `settle_task(paused)` 并 fail 当前 running 行。

7. `finish.rs`：

   ```rust
   struct CardSettlement { changed: bool, next: Option<u64> }

   fn settle_card_run(
       store, task_id, step: u64, run_status, run_error, save_error,
   ) -> Result<CardSettlement, String>;
   ```

   规则：

   | run 结束状态                     | 当前卡                                     | 结果                                                                     |
   | -------------------------------- | ------------------------------------------ | ------------------------------------------------------------------------ |
   | `done` + 无 save_error           | done                                       | 还有卡：任务保持 running，`next = first_unfinished`；最后一张：task done |
   | `done` + 无 save_error           | done + worktree 有未提交改动               | task paused + `Uncommitted changes remain...`                            |
   | `done` + 无 save_error           | 未 done                                    | 卡 failed + task paused                                                  |
   | `done` + 无 save_error           | `first_unfinished` 为 None 但并非全部 done | task paused + 计划状态错误                                               |
   | `stopped` / `error` / save_error | 仍 running                                 | 卡 failed + task paused                                                  |
   | `stopped` / `error` / save_error | 已 done                                    | 卡保持 done（保留 summary 和 SHA）+ task paused                          |

   注意 `save_error` 只影响任务结算，不能把一张已经 done 的卡改回 failed。调用方传入 `task_step`；如果它是 `None`（例如升级前遗留的 run），不要猜是哪张卡，直接把任务暂停并记录错误，等待用户 Continue。结算后如果 `next` 存在，异步调用 `advance_card`；`advance_card` 失败时按它自己的第 6 条处理，不能留下 `running` 任务。

8. `commands.rs`：删除 `session_confirm_plan` 的整个 task 分支（`task_for_session` 已不存在）；C4 再加卡片会话的显式拒绝作为防御。

9. `plans_turn`：`RunTrigger::Task` 从 `true` 列表移除；同时 `access_for(Task)` 不能再用 `Access::approved()`（它的 `plan_tools` 仍为 true），改为新增的 `Access::task_execution()`（`Execute + locked + plan_tools = false`）。只改 `plans_turn` 不会真正移除 `present_plan`。这样第 8 步删除 confirm 分支后，卡片 run 不可能再产生待确认计划。

10. `queue-model.ts`：删除 `sessionId`，增加 `currentStep` 和三组 step 字段。`Queue.tsx` 暂时删掉 “Open chat” 按钮和 `onOpenSession(task.sessionId)` 分支，避免类型错误。

**测试**

- `card_brief`：只有当前卡完整；done 卡带 summary/SHA；无 summary 的旧卡回退标题；resume 带 attempt/note。
- `settle_card_run` 表中每个分支各一例（直接调函数，不启动模型）。
- `execution_reuses...` 改为断言：同一 worktree、同一卡会话、`attempt` 递增。
- 两卡任务：第一卡 done 后 `current_step` 指向第二卡，`task_steps[0].session_id != task_steps[1].session_id`。
- `task_stop` 在没有 live run 时也能把任务落到 paused。
- 崩溃修复后，当前 failed 卡保留 `session_id`。
- `plans_turn(Task) == false`；`access_for(Task).plan_tools() == false`；Task run 的工具列表不含 `present_plan`。
- `TaskStepTool` 拒绝非当前卡的 step；task run 的工具列表不含 worktree 工具。

**验证**

```bash
cd packages/core
cargo test
cargo clippy --all-targets
```

**完成定义**：手动执行一个两卡任务，第一卡 done 后第二卡自动开始；Queue 中能看到两个不同的 session id。此时 summary 还未强制，属于已知中间态。

### C4 `feat(tasks): require card summaries and guard card sessions`

**目标**：把设计文档的交接与会话边界补齐。

**文件**

- `packages/core/src/tools/task.rs`
- `packages/core/src/chat/run.rs`
- `packages/core/src/chat/commands.rs`
- `packages/core/src/store/sessions.rs`
- `packages/core/src/store/tasks.rs`
- `packages/core/src/tasks.rs`

**改动**

1. `task_step` 参数增加 `summary`：

   ```json
   "summary": {
     "type": "string",
     "description": "Required when status is done: 1-5 sentences on what changed, how it was verified, and what the next card must know."
   }
   ```

   `done` 时校验：`trim()` 非空、字符数 ≤ 800；不满足直接 `ToolError::Failed`，不改状态、不 commit。`finish_task_step` 再做一次空值防御。

   `failed` 时同样要求非空 `note`（≤ 800 字符），保证暂停原因可读。

2. 更新 description/guidance/next_hint：

   - done 必须有 summary；
   - done 后立即结束本轮，下一卡会自动开始；
   - 最后一张卡 done 后写一段收尾说明；
   - 卡内不要 `present_plan`，需要架构变更就 `failed + note`。

3. `Store::session_kind(id) -> Result<Option<SessionKind>, String>`；`SessionKind` 为 `Chat | TaskCard`。

4. `session_send` 入口：

   - `task_card` 且该会话有 live run → 允许（正常 steer）；
   - `task_card` 且无 live run → 拒绝：“This card has finished. Use Continue in Queue to retry the failed card.”；
   - 同时校验任务仍是 `running`、该卡的 `task_steps.status = 'running'`、且 `task_steps.session_id` 仍指向该会话，防止手动构造请求。卡一旦 done，即使 run 还在收尾也不接受 steer，避免提交后又改脏 worktree。
   - 拒绝卡会话里的 `/task`，避免把执行中的 worktree 再推成一个任务。

5. `session_confirm_plan`：`task_card` 直接拒绝，提示用 `task_step(failed, note)`。

6. `session_archive`：`task_card` 拒绝，卡会话只能随任务删除。

7. 旧任务的 done 卡没有 summary：brief 回退标题 + SHA，不回溯、不标注。

**测试**

- `task_step(done)` 无 summary / 全空白 / 超 800 字符 → 失败且不 commit；合法 summary → 落库。
- `session_send` 对完成的卡会话返回错误；运行中的卡会话可以 steer。
- `session_confirm_plan`/`session_archive` 对卡会话返回错误。

**验证**：`cargo test && cargo clippy --all-targets`。

**完成定义**：设计 §5 的交接约束、§3 的无计划约束、§9 的会话边界全部由代码保证。

### C5 `feat(queue): show the selected card transcript`

**目标**：在 Queue 内查看卡片记录，并在运行中追加要求。

**文件**

- `packages/core/src/tasks.rs`（`task_step_diff` 命令）
- `packages/core/src/workspace/git.rs`（`diff_commit`）
- `packages/core/src/lib.rs`（注册命令）
- `packages/desktop/src/features/chat/useAgentSession.ts`
- `packages/desktop/src/features/chat/ChatThread.tsx`
- `packages/desktop/src/features/queue/TaskCard.tsx`（新增）
- `packages/desktop/src/features/queue/TaskCardComposer.tsx`（新增）
- `packages/desktop/src/features/queue/Queue.tsx`
- `packages/desktop/src/features/queue/StepBoard.tsx`
- `packages/desktop/src/styles/*`（按现有 queue 样式追加）

**改动**

1. 后端 `task_step_diff(task_id, step)`：

   - 校验 workspace、task、step、`commit_sha`；
   - `git diff <sha>^ <sha>`，root commit 用 `git show --format= <sha>`；
   - 返回 `{ patch: String, truncated: bool }`，超过 200 KB 截断并置 `truncated = true`；
   - 无 commit（无改动卡）返回空 patch。

2. `useAgentSession` 增加两个非标签页入口：

   ```ts
   loadSession(id: string): Promise<boolean>;
   sendToSession(id: string, text: string, mode?: SendMode): Promise<boolean>;
   ```

   `loadSession` 调 `session_get` 后 `putSession`，不加入 `openTabs`、不切换 `activeTabId`。`sendToSession` 从现有 `send` 中抽出，保留 `/task` 只对普通标签页开放。

3. `ChatThread` 增加 `readOnly?: boolean`：隐藏编辑、重试、计划确认等写操作；审批仍然渲染（卡片 run 不应产生审批，但保留防御）。

4. `TaskCard.tsx`：

   - 头部：编号、标题、状态、attempt（>0 时）、summary、commit、verification；
   - `CardDiff`：懒加载 `task_step_diff`，用 `<pre>`/diff 样式展示；
   - transcript：`ChatThread` + `readOnly`；
   - `pending` 且没有 `sessionId` 的卡只显示计划信息，不调用 `session_get`；
   - running 且当前卡 → `TaskCardComposer`（纯文本，Enter 发送，Shift+Enter 换行），调用 `sendToSession(sessionId, text, "steer")`；
   - done → 无 composer、无重试；
   - paused/failed → 无 composer，只显示 note 和任务级 Continue。

5. `Queue.tsx` 增加 `selectedStep` 状态，默认选 `task.currentStep`，否则第一张非 done；`StepBoard` 的卡片点击改为选中卡片视图（不再弹 `StepDialog`，详情已在卡片视图内）。保留键盘可达性。

**测试**

- Rust：`task_step_diff` 对有/无 commit、越权 task/step 的返回。
- 前端：`pnpm test`（如无 queue 测试则至少 build）；手动验证流式增量、滚动、只读。
- 手动：运行中的卡追加要求后，消息出现在该卡 transcript 且进入该卡 commit。

**验证**

```bash
cd packages/core && cargo test && cargo clippy --all-targets
pnpm --dir packages/desktop test
pnpm --dir packages/desktop build
```

**完成定义**：设计 §10.1 的卡片视图可用；History 仍看不到卡会话。

### C6 `feat(queue): follow the running card and simplify actions`

**目标**：让 Queue 成为唯一入口，动作矩阵与自动推进一致。

**文件**

- `packages/desktop/src/features/queue/Queue.tsx`
- `packages/desktop/src/features/queue/queue-model.ts`
- `packages/desktop/src/features/queue/useQueue.ts`
- `packages/desktop/src/app/App.tsx`

**改动**

1. `taskActions`：

   - `ready`: `execute`, `remove`
   - `running`: `stop`
   - `paused`: `continue`
   - `done`: `[]`

   删除 `open` 与所有 `onOpenSession(task.sessionId)`。`paused`/`done` 的删除按钮在 C8 后端级联完成后打开，避免中间提交出现“按钮可见但后端拒绝”。

2. 自动跟随：任务 `running` 时，`queue://changed` 后如果用户没有手动选过别的卡，选中 `task.currentStep`；手动选择后保持，直到任务切换或用户回到当前卡。

3. `executeTask` 不再返回需要打开的 session，而是返回当前卡 session id 供详情内加载；Queue 不离开。

4. 源聊天链接保留（`sourceSessionId` 仍可打开普通 chat）。

**测试**：`pnpm test`/`build`；手动验证自动跟随不会在用户阅读旧卡时抢焦点。

**完成定义**：设计 §10.1 的“移除打开聊天”和自动跟随完成；`paused`/`done` 的删除按钮留到 C8。

### C7 `fix(worktrees): protect task-owned worktrees`

**目标**：把 worktree 所有权从 session 上移到 task，堵住归档误删。

**文件**

- `packages/core/src/store/worktrees.rs`
- `packages/core/src/workspace/worktrees.rs`
- `packages/core/src/chat/worktree.rs`

**改动**

1. `Store::worktree_referenced_except(path, except_task: Option<&str>, except_sessions: &[String])`：

   ```sql
   SELECT EXISTS(
     SELECT 1 FROM tasks
     WHERE worktree_path IS NOT NULL
       AND (?2 IS NULL OR id <> ?2)
       AND instr(worktree_path, ?1) = 1
   )
   ```

   用 `instr(...) = 1` 而不是 `LIKE`，避免路径里的 `_`/`%` 被当成通配符。

   在原有 session 引用检查之前返回 true。遍历 `session_worktrees` 时跳过 `except_sessions` 里的会话，否则任务自己的卡会话会把要删除的 worktree 挡住。

2. `worktrees::cleanup` 改调 `worktree_referenced_except(path, None, &[])`；C8 的任务删除走新的 `worktrees::remove_task_worktree(...)`，传 `Some(task_id)` 和该任务的卡会话 id 列表。

3. 卡片会话归档被 C4 拒绝，但清理守卫仍要独立成立：即使有别的路径调用 cleanup，任务引用的 worktree 也不能删。

**测试**

- 任务引用 worktree → `cleanup` 返回 false；删除任务引用后 → 可清理。
- 归档一个挂着任务 worktree 的会话 → worktree 保留。
- `task_remove` 的 except 参数只忽略自己的任务，不忽略别的任务。

**验证**：`cargo test workspace::worktrees chat::worktree store::worktrees`。

**完成定义**：设计 §9 的清理守卫由测试覆盖。

### C8 `feat(tasks): delete card sessions, worktree and branch`

**目标**：完成设计 §8 的删除语义。

**文件**

- `packages/core/src/tasks.rs`
- `packages/core/src/workspace/worktrees.rs`（或 `workspace/git.rs`）
- `packages/core/src/store/tasks.rs`
- `packages/desktop/src/features/queue/Queue.tsx`
- `packages/desktop/src/features/queue/useQueue.ts`
- `packages/desktop/src/features/queue/queue-model.ts`

**改动**

1. `task_remove` 改为 async，参数增加 `force: bool`；只允许 `ready/paused/done`，`running` 返回“先停止”。删除前再检查该任务任一卡会话是否仍有 live run；有就拒绝，避免边删边跑。

2. 删除顺序固定：

   1. worktree：先查出该任务所有卡会话 id（`task_steps.session_id`）。调用 `worktrees::remove_task_worktree(store, project, path, branch, task_id, &session_ids, force)`。它用 `worktree_referenced_except(path, Some(task_id), &session_ids)` 确认没有别的任务/会话引用；路径不在 `git worktree list --porcelain` 中则视为已删除并跳过；再 `git status --porcelain`，有改动且 `force=false` 返回专用错误 `TASK_WORKTREE_DIRTY`，前端二次确认后带 `force=true` 重试。删除用 `git worktree remove <path>`，`force=true` 时加 `--force`；其他 git 错误原样返回；
   2. 分支：`git branch -D <tasks.branch>`；删除前校验不是项目当前分支、不被其他 worktree 占用；不满足则中止，不做部分删除；
   3. 卡会话：`DELETE FROM sessions WHERE kind = 'task_card' AND id IN (SELECT session_id FROM task_steps WHERE task_id=? AND session_id IS NOT NULL)`；
   4. 任务行：`DELETE FROM tasks`（`task_steps` 级联）。

3. 幂等：worktree/分支不存在时跳过；DB 失败时任务保留，重试会跳过已删对象。

4. 不碰远端分支；确认框说明“已推送的远端分支保留”。

5. `useQueue` 的 `removeTask` 增加 `force` 重试路径；删除确认框显示分支名，说明“卡会话、worktree、本地分支都会删除，远端分支不动”；`paused`/`done` 在这一步才显示删除按钮。

6. `taskActions` 恢复为 `paused: ["continue", "remove"]`、`done: ["remove"]`，与设计 §10.1 的最终矩阵一致。

**测试**（真实临时 git 仓库）

- done 任务：worktree、分支、卡会话、任务行全部删除；源聊天保留。
- 脏 worktree：`force=false` 失败且不删分支；`force=true` 成功。
- 分支是当前分支 / 被其他 worktree 占用 → 中止，任务保留。
- 重复删除/对象已缺失 → 收敛成功。
- `running` → 拒绝。

**验证**：`cargo test tasks::tests workspace::worktrees && cargo clippy --all-targets`。

**完成定义**：设计 §12 的 11/12 条通过。

## 6. 迁移与数据

### 6.1 最终 SQL

V5 见 C1；V6 见 C3。最终 `task_steps` 为：

```text
task_id, step, status, note, commit_sha, started_at, finished_at,
session_id -> sessions(id) ON DELETE SET NULL, attempt, summary
```

`sessions` 增加 `kind`，`tasks` 不再有 `session_id`。

### 6.2 应用顺序

1. 启动时 `migrate` 先跑 V5/V6，再跑 `recover_interrupted_tasks`。
2. V5 与 V6 各自一个事务；V5 失败时旧代码仍可用。
3. V6 之后旧版本二进制会因缺列无法读取任务；这是不可逆点，升级前备份数据库。

### 6.3 旧数据

- 旧任务的执行聊天变成普通 chat，留在 History；卡视图没有它的 transcript。
- 旧 done 卡没有 summary，brief 回退标题 + SHA；不回溯。
- 旧任务继续执行：done 卡跳过，当前卡懒创建新会话。
- 删除旧任务：没有卡会话可删；旧执行聊天保留。

### 6.4 迁移预检

在真实库副本上先跑：

```bash
cp "$HOME/Library/Application Support/com.oaklet.desktop/oaklet.db" /tmp/oaklet-v5-test.db
# 用测试构建打开 /tmp 副本，确认启动无错、tasks/History 可读
```

重点验证 `DROP COLUMN` 在 bundled SQLite 上可用。`cargo test store::migrations` 覆盖全新库迁移；已有 V4 数据库的升级用上面的副本手动跑一遍，不把真实用户库放进自动化测试。

## 7. 测试矩阵

| 层        | 命令                                                                    | 覆盖                                     |
| --------- | ----------------------------------------------------------------------- | ---------------------------------------- |
| 存储      | `cargo test store::tasks::tests store::sessions store::migrations`      | 列、视图、History、CAS、attempt、summary |
| 编排      | `cargo test tasks::tests chat::run::tests chat::run::finish`            | brief、结算分支、run 触发、stop/recovery |
| 工具      | `cargo test tools::task`                                                | summary 校验、commit、顺序、重试         |
| worktree  | `cargo test workspace::worktrees chat::worktree`                        | 守卫、归档、删除、分支占用               |
| Core 全量 | `cd packages/core && cargo test && cargo clippy --all-targets`          | 每提交                                   |
| 前端      | `pnpm --dir packages/desktop test && pnpm --dir packages/desktop build` | 类型、纯模型、构建                       |
| 格式      | `cargo fmt --check`                                                     | 每提交                                   |

## 8. 手动验收脚本

对应设计 §12，按顺序执行：

1. `/task` 一个 3 卡任务，执行：只创建一个 worktree；只创建第一卡会话；第一卡 running。
2. 第一卡 `task_step(done, summary)` 后不点任何按钮：第二卡会话创建并自动开始。
3. 打开 Queue：能看到每卡 transcript、summary、commit、diff；History 看不到卡会话。
4. 第二卡运行中在卡片 composer 追加要求：消息出现在第二卡 transcript，并进入第二卡 commit。
5. 第二卡运行中 Stop：任务 paused、第二卡 failed、第三卡不启动；Continue 后在第二卡同一会话 attempt 2。
6. 第三卡失败：前两卡 done 且不可交互；Continue 只重试第三卡。
7. done 卡没有 composer、没有重试按钮。
8. 执行中强杀应用再启动：任务 paused、running 卡 failed；Continue 可用。
9. 卡内要求架构变更：不出现计划卡；卡 failed + note，任务 paused。
10. 归档一个普通 chat：不删除任何任务 worktree。
11. 删除 done 任务：卡会话、任务行、worktree、本地分支全部删除；远端分支保留；`running` 拒绝删除。
12. 分支被项目 checkout 占用时删除：中止，任务和卡会话保留。
13. 全量命令通过。

## 9. 风险与回退

| 风险                  | 触发点                        | 缓解                                                                      |
| --------------------- | ----------------------------- | ------------------------------------------------------------------------- |
| 自动推进重复启动      | 结算、Continue、stop 同时发生 | `claim_step` 的 `BEGIN IMMEDIATE` + 8 线程测试；结算后再次读任务状态      |
| 迁移不可逆            | V6 删列                       | V5/V6 分离；升级前备份；V6 前在副本上跑一遍                               |
| 卡会话被普通发送重启  | `session_send`                | C4 的 kind + live run + step 校验                                         |
| worktree 误删         | 归档/清理                     | C7 守卫 + 任务删除专用 `except_task`                                      |
| 交接质量差            | summary 为空/敷衍             | 长度下限（非空）+ 1–5 句提示 + brief 中显式列出前一卡 summary；观察重试率 |
| UI 双订阅/消息重复    | 复用 store                    | 只通过 `useAgentSession` 的缓存；`loadSession` 不建标签页                 |
| 大 brief 增加前缀成本 | 20 卡任务                     | prior summary 截断 400 字、总长上限 8k；必要时只保留最近 10 卡摘要        |
| 删除部分成功          | 文件系统与 DB 不能同事务      | 固定顺序、缺失即跳过、失败保留任务可重试                                  |

回退策略：

- C1/C2 可单独回退（只增列/新增 API，无调用方）。
- C3/C4 回退需要同时回退 V6 并恢复 `tasks.session_id`；开发库直接删库重建，用户库从备份恢复。
- C5/C6 是纯前端，可单独回退。

## 10. 本计划不做

- 不改 `/task` 的拆解质量和提示词，只保证拆解结果按卡执行。
- 不做每卡暂停按钮，不做卡内重做/追问。
- 不做旧任务回填、标注、summary 回溯。
- 不删除远端分支，不自动 push/merge/PR。
- 不并行执行同一 workspace 的多个任务。
- 不为卡片会话创建标签页或 History 入口。
- 不新增 `blocked` 任务状态。

## 11. 整体完成定义

- 设计文档 §12 的 13 条验收全部通过。
- `rg "task_for_session|tasks\.session_id" packages/core/src` 不再有代码引用（迁移 SQL 除外）。
- `TaskView` 不再有 `sessionId`；Queue 里的 `sessionId` 只来自 `TaskExecution` 或 `TaskStepView`。
- History 和 archived history 都不返回 `kind = 'task_card'`。
- 任意一张卡最多一个会话、一个 run；同一任务最多一张 running 卡。
- `cargo test`、`cargo clippy --all-targets`、`pnpm --dir packages/desktop test`、`pnpm --dir packages/desktop build`、`cargo fmt --check` 全部通过。
