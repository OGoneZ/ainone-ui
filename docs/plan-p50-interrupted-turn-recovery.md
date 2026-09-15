# P50 规格书：中断轮可回看（进行中 turn 的草稿落盘 + 恢复补写）

> 日期：2026-09-15
> 位置：①`sessions/<sid>.draft.json`（新旁路文件）；②ChatPanel 恢复链；③消息行尾部中断提示
> 前置实测：2026-09-15 本机 appDataDir 全量日志扫描（96 份，14 份以孤立 user 行结尾）

## 0. 需求与缺陷

用户报告：agent 在一轮里工作到一半时关掉程序，重开恢复会话——**页面停在用户最后一条消息**，
那一轮已经做过的工具调用、思考、正文全都不显示；但继续问 agent 会发现它的记忆是完整的。

**根因（两侧真源分工）**：

| | 存储 | 恢复方式 |
|---|---|---|
| 前端渲染 | `sessions/<sid>.jsonl`，一行一条 `ChatMsg` | 挂载时 `logRead` → `parseLog` → `setMessages` |
| agent 上下文 | harness 自己的 transcript | `session/load` 回放 |

JSONL 是「前端渲染」的单一真源，而它**只在 turn 收口时追加**：

- `persistUserMessage()`（ChatPanel.tsx:1139）：turn 开始即写 user 气泡（P24f 补的洞 A）
- `persistNew()`（ChatPanel.tsx:1330，位于 `finally`）：turn 结束后一次性追加整个 assistant turn

流式期间 `applyEvent` 只把 blocks 累积在 `turnRef`（内存），经 P31 节流提交进 store——
**一次盘都不落**。于是整个 app 被关闭时（webview 连同 JS 一起销毁，`finally` 无从执行，
全仓无 `beforeunload`/`onCloseRequested` 兜底），这一轮在磁盘上**一行都没有**。

harness 侧另存 transcript，`session/load` 会回放它——但 `session-core.ts:368` 明确
「回放历史 update（**纯消费不展示**）」，且这些 update 会在下一次 prompt 入口被丢弃
（`session-core.ts:471`）。故 agent 记得、前端永远不显示。

**实测证据**：本机 96 份会话日志中 14 份以孤立 user 行结尾（行数 1、53–65 字节），
内容形如「帮我看看这个项目是做什么的」「总结当前目录的结构」——正是发完消息没等回复就关掉的轮次。

## 1. 裁决

**裁决 1 — 草稿写独立旁路文件，不写进 JSONL。** JSONL 是「一行一条消息」的追加日志，
语义是一经写入即终态；同一条消息反复改写会撑爆文件并破坏行语义。草稿是「当前这条还不够格
落盘」的临时态，天然适合整文件覆盖写。两者生命周期不同，故分文件（`<sid>.draft.json`）。

**裁决 2 — 草稿存「累积全量 blocks」，不是揭示快照。** P35 pacer 的 30fps 匀速揭示是为了
观感制造的假象；进程此刻被杀，用户回来该看到 agent 实际做完的事，而非被动画节奏截断的前缀。

**裁决 3 — 恢复判定靠 `baseLines` 而非「文件存在」。** 草稿里记下写它时日志已有的消息条数；
恢复时条数相等才补回。这样「turn 已正常收口但草稿清失败」「日志被回溯截断」等残留态自动
失效，不会凭空多出一条重复回复。补回后**立即写进 JSONL 并清草稿**——否则内存比日志多一条，
`persistedRef` 游标会跳号，新消息落盘时错位。

**裁决 4 — 中断轮打标记，不当正常回复展示。** `ChatMsg.assistant` 增可选 `interrupted: boolean`，
渲染层显示「本轮未跑完（会话中断），以上为中断前已产生的部分」。工具调用照常渲染（它们真实
发生过，agent 上下文里也在），但不能看起来像一条正常收口的回复。

**裁决 5 — 轮次代际守卫（防「滞后帧写脏草稿」）。** 收口链里 `scheduler.flush()` 只是「排帧」
（throttle 末端是一次 rAF），帧回调可能晚于 `persistNew` 才跑；届时 `persistedRef` 已推进到
「assistant 已落盘」，写出的草稿 `baseLines` 恰好等于日志条数 → 下次恢复被误判为中断轮，
凭空多一条重复回复。`draftGenRef` 在收口时自增，作废本轮所有尚未执行的草稿写。

**裁决 6 — 草稿是增强能力，失败不阻断主链路。** 写失败 `logger.warn` 留痕即可（区别于日志
写失败的 `logger.error`——草稿丢了只影响「中断后回看」，日志丢了才是事实源损坏）。

## 2. 改造项

### R1 `src-tauri/src/sessions.rs` — 草稿文件三命令

- `draft_read(session_id) -> String`：不存在返回空串
- `draft_write(session_id, content)`：**先写 `.tmp` 再 rename**——进程在写一半时被杀不会留下
  半截 JSON，恢复侧要么读到上一版完整草稿、要么读到新的一版
- `draft_clear(session_id)`：幂等（不存在视为成功）

路径 `appDataDir/sessions/<sessionId>.draft.json`，与 JSONL 同目录。

### R2 `src/acp/message-log.ts` — 纯逻辑（零 Tauri 依赖，可单测）

- `ChatMsg` assistant 分支拆出 `AssistantMsg` 类型（`recoverInterrupted` 返回它才能收窄到 blocks）
- `TurnDraft = { baseLines: number; msg: AssistantMsg }`
- `serializeDraft(baseLines, blocks)` / `parseDraft(raw)`：损坏或形状不合法 → null（降级为「无草稿」）
- `recoverInterrupted(logMsgs, draft) -> AssistantMsg | null`：条数对齐且有内容才返回，置 `interrupted: true`
- `isChatMsg` 放行 `interrupted?: boolean`（坏类型拒收整条，与 `turnMs`/`rateTokPerS` 同策略）

### R3 `src/chat/ChatPanel.tsx` — 写侧

- `writeDraft(blocks, gen)`：挂 `scheduler` 提交链（P31 节流下已与渲染提交同频），另加 **1s 节流窗**
  （整文件覆盖写跟帧率同步会成 IO 风暴）；写入挂 `draftChainRef` 串行链，防「后发先至」把旧快照留在盘上
- `clearDraft(sid)`：自增代际作废 pending 写，复位节流窗，清理排在串行链尾
- `persistNew()`：改为**落盘成功才清草稿**（`logAppend` 失败时草稿是这一轮唯一副本，必须留在盘上）；
  零消息分支也要清（本轮可能写过草稿）
- `runPrompt` 开头复位节流窗 + 自增代际；`truncateAndDetach`（回溯/编辑重发）清草稿（`baseLines` 已失效）

### R4 `src/chat/ChatPanel.tsx` — 恢复侧

挂载 effect 里 `logRead` + `draftRead` 并行取回，`recoverInterrupted` 判定后合并进消息列表并
推进 `persistedRef`；补回的消息随即 `logAppend` 写进 JSONL，成功后才 `draftClear`。

### R5 `src/chat/message/MessageLine.tsx` — 渲染

`msg.interrupted === true` 时在 turn 元数据行位置显示中断提示（`data-testid="turn-interrupted"`），
沿用既有的 `⚠️` 文本前缀惯例（与 ChatPanel 的 degraded 横幅一致），不新增图标依赖。

## 3. 验收

| # | 验收标准 | 证据 |
|---|---|---|
| AC-1 | turn 跑一半时进程被杀 → 重开可看到该轮已产生的工具调用/思考/正文 | `ChatPanel.p50.test.tsx` 恢复用例；真机待验 |
| AC-2 | 补回的轮次带「本轮未跑完」标记，不伪装成正常回复 | `turn-interrupted` testid 断言 |
| AC-3 | 该轮已正常收口（草稿清失败残留）→ 不补、不重复 | 「条数不对齐」用例 |
| AC-4 | 无草稿的常规恢复行为不变 | 「无草稿」用例 + P38/P12 恢复用例不回归 |
| AC-5 | 流式期间草稿按 1s 窗口落盘，`baseLines` = user 之后的下标 | 流式用例断言 `baseLines === 1` |
| AC-6 | 收口后迟到的揭示帧不再写草稿 | 「迟到帧」用例（摘掉代际守卫即失败，已验证） |
| AC-7 | 旧日志（无 `interrupted` 字段）解析与渲染不回归 | `message-log.test.ts` 往返用例 |

## 4. 已知边界（未覆盖，如实记录）

- **丢最后 ≤1s 内容**：草稿 1s 节流窗内的增量随进程消失。窗口再小则写放大失控，取 1s 平衡。
- **日志写失败 + 继续对话** → 第二轮草稿会覆盖第一轮草稿（`baseLines` 变了），第一轮内容既不在
  日志也不在草稿。前提是「日志写盘失败」——那时本就没有可靠持久化，属既有风险面，不额外加机制。
- **纯 tool turn 的中间态**：若被杀时只产生了 thought 而尚无 text/tool，草稿照常写（blocks 非空即写），
  恢复后展示为一条只有思考的中断轮。
