# Oaklet TokenEconomizer 机制移植实施计划

TokenEconomizer 是 MIT 许可的 coding-agent 成本控制插件，为 Claude Code、Codex、Copilot CLI 和 Pi 实现。它把重复支付的成本拆成三类：重新发现仓库事实、加载从不使用的工具、卡在失败循环里，并分别用 micro-skills、tool pruning、failure-loop intervention 处理。[项目](https://github.com/microsoft/TokenEconomizer) · [论文](https://arxiv.org/abs/2610.22732)

Oaklet 不移植它的插件层。Oaklet 自己拥有 Rust agent loop 和结构化 SQLite 事件库，能直接拿到工具的真实 `ok`、`ProcessOutcome`、`model_steps` 和 cache 命中数，因此把策略实现进 core 比接 Python sidecar 更短、更可靠，也不破坏 macOS、Windows、Linux 的打包。

首版只做三个策略的窄版：先做 loop guard，再按测量结果做 MCP-only tool pruning，最后做 LLM-free 的 micro-skills。插件适配、日志解析、定价账本和 LLM judge 不在首版范围。

## 与现有架构的对应关系

| TokenEconomizer                | Oaklet 落点                                                        | 现有数据                                                       |
| ------------------------------ | ------------------------------------------------------------------ | -------------------------------------------------------------- |
| `plugin/` 的 hooks 与 launcher | 不需要。loop 在 [`agent.rs`](../../packages/core/src/agent.rs)     | —                                                              |
| `trace/` 的日志解析            | 不需要。事件已结构化                                               | `session_events.display.name`、`display.ok`、`display.outcome` |
| Micro-skills                   | system prompt 末尾注入                                             | `session_events` 的命令与结果                                  |
| Tool pruning                   | [`ToolRegistry`](../../packages/core/src/tools/registry.rs) 投影层 | 工具调用记录、`sessions.turns`                                 |
| Loop guard                     | [`RepeatGuard`](../../packages/core/src/economizer/guard.rs) 扩展  | 实时 `ToolOutcome`、`runs.model_steps`                         |
| 成本报告                       | 可选 Settings 面板                                                 | `runs` 的 prompt / completion / cache token                    |

## 0. 先量再裁

在改任何策略前，先补一个只读的 workspace 汇总，避免照搬论文结论。论文的 23 个工具里有 16 个从不调用；Oaklet 的内置工具更少，而且 plan 工具已经被 access gate 隐藏，收益结构不同。

新增 `Store::economizer_stats(workspace)`，只读查询，不改 schema。它返回按工具名的调用计数；未使用工具由调用方与当前 registry 求差集。

| 指标                 | 来源                                                       |
| -------------------- | ---------------------------------------------------------- |
| sessions / prompts   | `count(sessions)`、`sum(sessions.turns)`                   |
| Tool schemas 占比    | `sessions.context_segments` 中 `kind = 'tools'` 的平均占比 |
| 未使用工具           | 最近 20 个 session 的调用计数与当前 registry 的差集        |
| 重复失败 session 数  | 同一 `run_command` 失败且期间无成功编辑的 session          |
| 成功 run 的 p90 步数 | `runs.status = 'done'` 的 `model_steps`                    |

用 Tauri command 暴露给 Settings → Agent，显示原始数字即可，不做图表。验收标准是：打开一个有历史记录的 workspace 后，数字与 SQLite 手工查询一致；没有历史时全部为 0。

进入第 2 步的条件：Tool schemas 占比超过 10%，或工作区实际加载的 MCP 工具超过 5 个。达不到就停在第 0 步的数字展示，不出候选、不动 registry——省下的 token 不足以抵消一次前缀 miss 和用户的注意力。

## 1. Loop guard

现有的 [`RepeatGuard`](../../packages/core/src/economizer/guard.rs) 只处理“连续 3/5/8 次参数完全相同的调用”。真实失败循环更常见的是参数不同、错误相同，例如反复改同一个测试、每次换命令但报同一个链接错误。这一层保留，并新增结果感知的失败层。

把 `repeat.rs` 扩展为 `economizer/guard.rs`，每 run 一个 `TurnGuard`。信号与动作：

| 信号          | 条件                                                                | 动作                |
| ------------- | ------------------------------------------------------------------- | ------------------- |
| 相同失败      | 同一失败签名出现 2 次，且期间没有成功编辑                           | 一次 redirect       |
| 密集错误      | 最近 6 次调用里至少 3 次失败，且期间没有成功编辑                    | 一次 redirect       |
| 超出 envelope | 步数超过该仓库成功 run 的 p90 × 1.25，且同时有编辑 churn 或重复失败 | 一次 redirect       |
| Backstop      | 步数超过 p90 × 2.5，且 churn、密集错误、重复失败同时出现            | 一条用户可见 notice |
| 相同调用      | 现有 3/5/8 次相同参数                                               | 现有 reminder       |

实现细节：

- **失败签名**：`run_command` 用“命令 intent + 归一化后的错误首行”，其他工具用“工具名 + 错误类别”。归一化去掉 ANSI、绝对路径、行号列号、十六进制地址和耗时，避免同一错误因日志差异被当成不同失败。
- **哪些失败计数**：`Denied` 和 `Cancelled` 是用户行为，不计数；`TimedOut` 和非零退出计数。后台任务返回 `Running` 不算成功编辑，也不算失败。
- **成功编辑重置**：`write_file`、`edit_file`、`apply_patch` 返回 `ok` 时清空失败链。只在“失败后没有成功编辑”时 nudge，保护仍在推进的长任务。
- **redirect 只发一次**：每 turn 最多一次，走现有 hidden user message 通道，文本带上最近 3 次尝试和错误类别。后续仍卡住时只发 notice，不自动停；Stop 留给用户。
- **envelope**：查询最近 50 个 `status = 'done'` 的 run，按 `model_steps` 取 p90。样本少于 5 个时关闭 envelope 规则，只用前两条。
- **顺序**：结果观察必须按模型顺序，不能按并发完成顺序；`read_group` 已经保证这一点，`record()` 在结果流里调用即可。

改动点：

| 文件                                    | 改动                                                            |
| --------------------------------------- | --------------------------------------------------------------- |
| `packages/core/src/agent/repeat.rs`     | 移入 `economizer/guard.rs`，保留 `RepeatGuard` 作为第一层       |
| `packages/core/src/agent/tool_calls.rs` | `record()` 接收解析后的 args 和 `ToolOutcome`，更新 `TurnGuard` |
| `packages/core/src/agent.rs`            | 创建 guard，装入 envelope，传给 `tool_calls::run`               |
| `packages/core/src/store/runs.rs`       | 新增 `successful_step_p90(workspace)`                           |
| `packages/core/src/chat/run.rs`         | 把 `record_notice` 提升为 `pub(crate)`，供 backstop 使用        |
| `packages/core/src/app/config.rs`       | 增加 `loop_guard` 开关，默认开                                  |

验收：

| 场景                         | 通过条件                                      |
| ---------------------------- | --------------------------------------------- |
| 同一命令、不同参数、同一错误 | 第二次失败后出现一次 redirect，第三次不再重复 |
| 失败之间有一次成功编辑       | 不触发 redirect，失败链重置                   |
| 用户连续拒绝命令             | 不触发 redirect                               |
| 正常的长任务                 | 步数超过 p90 但没有失败或 churn 时不触发      |
| 样本不足                     | 少于 5 个成功 run 时 envelope 不生效          |
| 仍然卡住                     | 只出现 notice，run 不被自动终止               |

## 2. Tool pruning

只在 workspace 打开或用户手动刷新时计算一次，自动变化不发生在会话中途。tools 是 prompt 前缀的一部分，中途改会让整段 prompt cache 失效；TokenEconomizer 的 `toolprune_quiet_minutes = 60` 就是为这个。Oaklet 更简单：一次算好、持久化、每个 run 只读。

证据规则沿用插件的默认值：一个工具在 10 个 prompt 以上、跨至少 2 个 session 从未被调用，或连续 5 个 session 从未被调用，才进入候选。首版加一条更保守的简化：**历史上只要用过一次，就永不进入候选**。这样不需要 re-audit，也不会误伤偶发需求。

保护集：

| 类型         | 工具                                                                                                                                                                                                                                |
| ------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 始终保留     | `assess_change`、`present_plan`、`validate_architecture_diff`、`read_file`、`write_file`、`edit_file`、`apply_patch`、`list_dir`、`glob`、`grep`、`structural_search`、`run_command`、`job_list`、`job_output`、`job_kill`、`skill` |
| 按运行态保留 | 规划回合的 plan 工具、使用 worktree 时的 `enter_worktree` / `exit_worktree`、有归档时的 `history_read`、存在 LikeC4 模型时的 `likec4_mcp`                                                                                           |
| 可裁候选     | MCP server 工具、`web_search`、`web_fetch`、`file_outline`、`read_image`                                                                                                                                                            |

首版只对 MCP server 和上表“可裁候选”生效。内置核心工具即使长期未用也不裁，避免模型在需要时完全失去能力。

应用方式：

- 在 `ToolRegistry` 增加 `pruned: HashSet<String>` 和 `set_pruned`。
- `visible()` 里加 hidden 判断，`schemas()`、`guidance_named()`、`preview_diffs()` 自动跟随；`execute()` 显式检查 hidden，防止历史消息里的旧调用绕过。
- **不要过滤 `get()`**。`ensure_history_tool` 依赖 `get("history_read")` 判断是否已注册，过滤 `get()` 会导致工具被重新加回。
- deny list 持久化到 `pruned_tools` 表（结构见第 3 节的 V3 迁移），按 workspace 键；`restore` 写 `state = 'restored'`，此后不再进入候选。每个 run 读 `session_prefix` 的快照，不直接读 workspace 策略，避免策略更新打断已有会话的缓存；新 session 才用新策略。当前会话要立即生效需手动 Refresh，接受一次 miss。
- 计算时当前 registry 里的新工具没有历史，默认保留。

Settings → Agent 显示“此仓库未加载的工具”和 Restore 按钮。`propose` 是首版唯一的裁剪路径：只显示候选，用户点 Apply 才写入 deny list。不做 `auto`，因为它换不到什么：裁剪决策写入后基本长期不变，点一次 Apply 就完事，`auto` 省不下可感知的操作；而误裁是静默的——工具从 `schemas()` 消失后，模型不知道自己缺什么，用户也看不出少了什么，MCP server 临时不可用又和“从未被调用”在数据上无法区分。以后要加，只需在 Apply 路径上把用户点击换成直接写入，不涉及架构改动。

验收：

| 场景                  | 通过条件                                                                       |
| --------------------- | ------------------------------------------------------------------------------ |
| 长期未用的 MCP server | 达到证据阈值后进入候选，用户 Apply 后从 `schemas()` 和 `guidance_named()` 消失 |
| 保护工具              | 任何情况下都保留                                                               |
| 恢复                  | Restore 后下一次 session（或手动 Refresh）重新出现，且不再进入候选             |
| 会话中途              | 没有用户操作时，同一 session 内工具集合不变，prompt cache 不被中途打断         |
| 旧调用                | 已裁工具被历史消息调用时返回明确错误，不执行                                   |

## 3. Micro-skills

首版只做 LLM-free 的“命令形式修复”，不搬 `observe.py` 和 `distiller.py` 的完整实现。目标是最常见的一类事实：同一个意图，某种写法在这个仓库里失败，另一种写法成功。

新增迁移 `packages/core/migrations/V3__economizer.sql`：

```sql
CREATE TABLE repo_facts (
  id              TEXT PRIMARY KEY,
  workspace       TEXT NOT NULL,
  kind            TEXT NOT NULL,
  intent          TEXT NOT NULL,
  working_form    TEXT NOT NULL,
  failing_form    TEXT NOT NULL,
  error_class     TEXT NOT NULL,
  status          TEXT NOT NULL,
  evidence        INTEGER NOT NULL DEFAULT 0,
  contradictions  INTEGER NOT NULL DEFAULT 0,
  forgotten       INTEGER NOT NULL DEFAULT 0,
  created_at      INTEGER NOT NULL,
  updated_at      INTEGER NOT NULL
);
CREATE INDEX repo_facts_by_workspace ON repo_facts(workspace, status);

CREATE TABLE fact_evidence (
  fact_id    TEXT NOT NULL REFERENCES repo_facts(id) ON DELETE CASCADE,
  session_id TEXT NOT NULL,
  verdict    TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (fact_id, session_id)
);

CREATE TABLE pruned_tools (
  workspace  TEXT NOT NULL,
  tool       TEXT NOT NULL,
  state      TEXT NOT NULL,
  changed_at INTEGER NOT NULL,
  PRIMARY KEY (workspace, tool)
);

CREATE TABLE session_prefix (
  session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
  model      TEXT NOT NULL,
  tool_set   TEXT NOT NULL,
  pruned     TEXT NOT NULL,
  facts      TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
```

学习流程：

1. workspace 打开时，读取最近 30 个 session 的 `session_events`，按 `tool_call_id` 配对 `run_command` 的调用和结果。`fact_evidence` 的主键保证重复扫描不会重复计数。
2. 同一 session 内，命令 A 因环境类错误失败，随后同 intent 的命令 B 成功，形成 candidate。环境类错误只认 `command not found`、`ModuleNotFoundError`、`ENOENT`、`EACCES`、`missing env` 这几类，普通测试失败不算。
3. intent 用一个小的静态表覆盖 test、build、install、lint、typecheck，先支持 Rust、Node、Python、Go。例如 `cargo test`、`python -m pytest`、`npm test`、`go test` 都归到 test。
4. 3 个不同 session 确认后置为 `active`。同一个 working form 在后续 session 以同类错误失败，或连续 2 个 session 改用其他形式，置为 `retired`。
5. 用户 forget 后写 `forgotten = 1`，不再生成同 id 的事实。

注入：

- 第一个 run 读 `active` 且未 forgotten 的事实，渲染成文本写入 `session_prefix.facts`；后续 run 直接用快照。`SystemPrompt::append` 已有，注意每次 prompt 重建后重新 append 同一段文本，不要重新查表。forget 只改 `repo_facts`；当前 session 的 `session_prefix.facts` 不变，下一次 session 或手动 Refresh 才生效。
- 最多 8 条、600 tokens，按最近确认时间排序。
- 文案明确“来自该 workspace 的早期会话，可能过期，使用前先验证”，避免模型把它当硬规则。
- 事实只存命令、intent 和错误类别，不存工具输出，避免把密钥或大段日志写进库。

验收：

| 场景                                                       | 通过条件                                               |
| ---------------------------------------------------------- | ------------------------------------------------------ |
| 三次 session 都出现 `pytest` 失败、`python -m pytest` 成功 | 第四次 session 的 prompt 包含该事实                    |
| 只出现一次                                                 | 不注入                                                 |
| 后续用另一种形式成功                                       | 事实 retired，不再注入                                 |
| 事实注入后                                                 | prompt 仍能正常重建，不重复追加                        |
| forget                                                     | 下一次 session（或手动 Refresh）起不再出现，且不再生成 |

## 4. 设置与状态

在 `AppConfig` 增加一个嵌套配置，避免把三个开关散落在顶层：

```rust
pub struct EconomizerConfig {
    pub loop_guard: bool,       // 默认 true
    pub tool_prune: ToolPruneMode, // off | propose，默认 propose
    pub micro_skills: bool,     // 默认 false
}
```

`ToolPruneMode` 首版只有 `off` 和 `propose` 两档，`auto` 不做，理由见第 2 节；以后要加，只需在 propose 的 Apply 路径上把用户点击换成直接写入。

前端同步 [`config.ts`](../../packages/desktop/src/features/settings/config.ts) 的类型和默认值，在 [`SettingsPanel`](../../packages/desktop/src/features/settings/SettingsPanel.tsx) 增加一个 Agent 分区，展示第 0 步的数字、facts 和 pruned tools。按仓库 UI 约定，用标题、间距和现有 theme token 分隔，不要给普通设置行套卡片或边框。

新增 Tauri command：`economizer_status`、`economizer_forget_fact`、`economizer_restore_tools`、`economizer_refresh_prefix`，在 [`lib.rs`](../../packages/core/src/lib.rs) 注册。

## 5. 缓存策略

Oaklet 的缓存是 provider 侧的自动前缀缓存。每次请求的前缀是 `tools + system + messages` 的字节序列；任何位置的字节变化，都会让该位置之后的内容按 cache miss 计价。provider 返回时，命中数据已经写入 `RunUsage` 的 `cache_hit_tokens` 和 `cache_miss_tokens`。

DeepSeek 的规则更严格：请求必须**完整匹配**一个已持久化的 cache prefix unit 才能命中。追加消息有机会命中上一轮的 unit（`A + B` 之后发 `A + B + C`），改写 system 或 tools 则不行。缓存会在长期不活跃后清理，通常是几小时到几天。[DeepSeek Context Caching](https://api-docs.deepseek.com/guides/kv_cache/)

### 原则：追加安全，改写昂贵

| 变更                                                      | 前缀位置 | 影响                  | 允许的时机                                     |
| --------------------------------------------------------- | -------- | --------------------- | ---------------------------------------------- |
| 追加 tool result、用户消息、loop guard reminder           | 末尾     | 旧前缀不被改写        | 任何时候                                       |
| tools 数组变化                                            | 最前     | 从 tools 起全部 miss  | 新 session、换模型、手动 Refresh               |
| system prompt 变化（facts、warnings、instructions、mode） | 前部     | 从 system 起全部 miss | 新 session；instructions/mode 是用户行为，接受 |
| 历史中间改写（compaction、edit）                          | 中部     | 从该点起 miss         | compaction 后；edit 是用户行为                 |
| 换模型                                                    | —        | 缓存按模型隔离        | 天然冷边界                                     |

Loop guard 只追加 hidden user message，不改写前缀，因此本身是 cache-safe 的。pruning 和 facts 会改前缀，必须按下面的快照规则来。

### Session 快照

`session_prefix`（结构见第 3 节）在 session 的第一个 run 写入：

- `tool_set`：本 session 可见工具名排序后的 JSON。
- `pruned`：本 session 的 deny list。
- `facts`：本 session 使用的 facts 渲染文本。
- `model`：写入时的模型。

后续 run 只读快照，不重新计算。重算只发生在三个冷边界：新建 session、`config.model` 变化、用户点 Refresh。这样 tools 和 facts 在一个 session 内字节稳定，缓存不会被自己打断。快照只冻结 economizer 控制的这两项；`instructions`、`model_sources`、`approved_plan` 和 access mode 仍按现有逻辑走，变化时接受一次 miss。

workspace 级的 `pruned_tools` 和 `repo_facts` 仍然更新，但只影响之后新建的 session；已有 session 继续用旧快照。这比 TokenEconomizer 的 `quiet_minutes` 定时器简单：不需要猜 provider 的 TTL，也不会在会话中途换工具。升级到 V3 后，老 session 第一次运行会补建快照，接受一次 miss。

### 不要追 TTL

不同 provider 的缓存生命期不同：DeepSeek 是几小时到几天的不活跃清理，OpenAI 的自动缓存通常在分钟级，Anthropic 的显式缓存以分钟级 TTL 为主。Oaklet 面向任意 OpenAI-compatible `base_url`，猜 TTL 只会猜错。

默认策略是**不按空闲时间刷新已有 session**。用户想换策略时，用 Refresh；这一次冷请求的代价是明确的、由用户触发的。新 session 可能命中跨会话的 system + tools 公共前缀；换策略会失去这一次共享命中，但只发生一次。

如果以后确实需要自动刷新，再加一个默认关闭的 `cache_ttl_minutes`，而不是首版就做。

### 成本判断

在已有 session 中途改前缀：

```text
miss_cost ≈ prefix_tokens × (miss_price - hit_price)
save      ≈ removed_schema_tokens × remaining_steps × hit_price
```

只有剩余步数足够多、节省超过这次 miss 时才值得。这个判断依赖价格和剩余步数，首版直接禁止中途改。新 session 的冷启动成本本来就存在，pruning 和 facts 可以直接应用；代价是可能失去一次跨会话的公共前缀命中，但只发生一次，换来之后每轮更少的 tokens。

不要为了省一次 miss 加 keepalive 请求；那是持续花钱换一个不确定的命中。

### 现有代码的缓存风险

| 位置                             | 风险                                      | 处理                                                |
| -------------------------------- | ----------------------------------------- | --------------------------------------------------- |
| `mcp::discover`                  | server 返回的工具顺序可能变               | 按最终工具名排序后再注册                            |
| `system_prompt` 的 `MCP warning` | 临时失败会改前缀                          | 移到尾部 hidden message 或 UI notice，不放进 system |
| facts 注入                       | 每次 run 重新查表会改前缀                 | 用 `session_prefix.facts` 快照                      |
| `messages[0]` 重建               | `assess_change` 改变 access mode 时会重建 | 已有行为，接受；不要新增中途触发条件                |
| `model_sources`、`approved_plan` | 文件或计划变化会改前缀                    | 新 run 的合法变化，接受                             |
| `ToolRegistry` 顺序              | `Vec` 顺序稳定，但 MCP 不确定             | 加“同一输入两次构建字节相同”的测试                  |

### 观测

- 计算 `prefix_hash = hash(model + tools + system)`。每次构建 prompt 时与上一 run 比较，变化时写 `[oaklet] prefix changed: <reason>`。
- 下一次响应记录 `cache_hit_tokens` / `cache_miss_tokens`；对照变化原因，确认没有自伤。
- Settings → Agent 显示最近一次 run 的 cache hit rate 和本 session 的 prefix 变化次数。
- 单测覆盖：同一输入两次构建字节相同；facts 变化时 hash 变化；MCP 工具按名排序。

### 不要做

- 不要在 system prompt 放时间戳、run id、随机顺序的列表。
- 不要按 TTL 定时刷新已有 session。
- 不要为了保持缓存阻止用户改 `AGENTS.md`、切模型或 compaction；这些是用户行为，接受一次 miss。
- 不要把 facts 放在 system prompt 的中间或前面再频繁改；要么 session 内冻结，要么放到尾部追加。

## 风险与约束

1. **缓存失效**：见第 5 节。核心是 session 内冻结 tools 和 facts，只在新建 session、换模型或手动刷新时重算。
2. **可逆**：facts 和 deny list 必须可见，支持 forget / restore；不写用户仓库，不进 git。
3. **仓库标识**：用 git common dir，而不是 workspace 子目录。worktree 会换路径，用子目录会让同一仓库的事实碎片化。
4. **误报**：失败后没有成功编辑才 nudge；每 turn 一次；永不自动停。
5. **隐私**：facts 只存命令和错误类别，不存输出；LLM proposer 首版不做。
6. **许可证**：TokenEconomizer 是 MIT，Oaklet 是 Apache-2.0。逐行翻译 Python 代码属于衍生作品，保留 MIT 版权声明并加 `NOTICE`；只按论文重写算法也应在文档中引用。实现时记录所参考的 upstream commit SHA，方便以后 diff。
7. **迁移规则**：新增 `V3__economizer.sql`，不修改 V0–V2；改完跑 `cargo test` 和 `cargo clippy --all-targets`。

## 交付顺序

| 阶段 | 内容                                   | 工作量   | 进入条件                                    |
| ---- | -------------------------------------- | -------- | ------------------------------------------- |
| 0    | workspace 统计                         | 0.5 天   | 无                                          |
| 1    | Loop guard                             | 1–1.5 天 | 无，先交付                                  |
| 2    | Tool pruning（MCP-first，off/propose） | 1.5–2 天 | 第 0 步显示 schema 占比 >10% 或 MCP 工具 >5 |
| 3    | Micro-skills 窄版                      | 2–3 天   | 同一环境错误跨 session 确实反复出现         |

每一步单独评审和提交；提交前先征得确认，不把无关改动混进同一个 commit。

## 验证

```sh
(cd packages/core && cargo test && cargo clippy --all-targets)
pnpm --dir packages/desktop test
pnpm --dir packages/desktop build
```

迁移和 guard 至少覆盖：旧数据库升到 V3、样本不足时 envelope 关闭、失败后成功编辑重置、pruned 工具被旧调用拒绝、facts 的确认与退休。最后在 macOS 原生应用里走一遍 Settings 开关、restore 和 forget。
