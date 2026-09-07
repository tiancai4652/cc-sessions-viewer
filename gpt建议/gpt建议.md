# GPT 审阅与产品建议

> 审阅日期：2026-08-28  
> 版本基准：`v0.3.25`（81 测试文件 / 1021 用例全绿，前端 coverage ~61%）

---

## 一、总体印象

Sessions Viewer 已经从一个「Claude Code 会话浏览器」长成一个**多 Agent 工作台**：7 个 agent、内嵌终端、GUI 聊天、分屏、统计定价、远程 SSH/Tailscale、导出、全局搜索、桌面宠物……完成度和迭代速度在同类开源桌面工具里属于上乘。

**架构上最值钱的三件事：**

1. **`SessionSource` trait** —— 加 agent 基本是「一个 `.rs` + `types.ts` 加字面量」，命令 plumbing 不用动。
2. **只读 + 软删除** —— 用户敢把真实 transcript 交给你管，这是信任基础。
3. **测试与 CI 务实** —— Vitest 护逻辑层，Clippy + cargo test 护 Rust；文档（`CLAUDE.md`、Tailscale 接入任务书）对贡献者友好。

**当前最大矛盾：** 功能面在指数增长，但 **`App.vue`（~4900 行）和 `lib.rs`（~3000 行 / ~100 个 command）** 仍是单点瓶颈。

> **Fork 约束（2026-08-28 补充）**  
> 本仓库是 fork（`origin` = jerrywu001，`fork` = tiancai4652），上游持续更新。  
> 相对 `origin/main` 已在 **`App.vue` +424 行、`lib.rs` +434 行、`api.ts` +88 行** 上产生分叉。  
> **因此：fork 侧不宜做 App.vue / lib.rs 结构性重构**；应走「增量扩展 + 少碰热区 + 勤 merge」策略。详见 **§九**。

---

## 二、工程审阅（稳定性底座）

### 2.1 上帝文件

| 文件 | 行数 | 风险 |
|------|------|------|
| `src/App.vue` | ~4909 | 全部 UI 状态编排、远程/host 切换、分屏、会话加载竞态 |
| `src-tauri/src/lib.rs` | ~3041 | ~100 个 Tauri command，任何新能力都往这里堆 |
| 各 agent 解析器 | 2500–4100 行/个 | CLI 格式一变，维护面 ×7 |

**上游视角的建议（fork 侧见 §9.2，不要自行大拆）：**

- 前端按域拆 composable：`useRemoteHost`、`usePaneLayout`、`useSessionLoader`、`useProjectSelection`
- 后端 `lib.rs` → `commands/{sessions,remote,stats,terminal}.rs`，只做注册
- 每拆一块补 3–5 条单测，避免「拆了更不敢动」

**Fork 侧替代做法：** 新能力放进**新文件**（你们已做对：`hostState.ts`、`HostManagerModal.vue`、`FileExplorerView.vue`、`src-tauri/src/remote/`），热区只留**最少 glue 代码**。

### 2.2 测试盲区

- Vitest **刻意排除** `App.vue`、`views/`、`modals/`（合理），但仓库里**没有 e2e**
- 关键壳组件 coverage 为 0：`PaneGrid`、`WindowsTitlebar`、统计图表
- CI：Rust 只在 **macOS** 跑完整 test；Windows/Linux 仅 release 构建

**最小 e2e 三条 happy path（投入产出比最高）：**

1. 选项目 → 打开会话 → 全局搜索跳转
2. 软删除 → 回收站恢复
3. 远程 host 连接 → 列出远程项目（mock 或 staging 机器）

### 2.3 类型与 API 同步

- `api.ts`（711 行）+ `types.ts`（647 行）手工双写 Rust
- 几乎每个 invoke 隐式依赖 `activeHostId` —— 容易「忘传 host 静默走本地」

**建议：** 远程 API 收拢到 `api/remote.ts`；中长期考虑 `tauri-specta` 从 Rust 生成 TS 类型。

### 2.4 小处

- README Sponsorship 段「Swift bug fixes」应为「Quick」
- `vendor/tao/` vendoring 原因与升级策略建议在文档里写一句
- `chatSystemCommands.ts` 里 Codex fork 标了 TODO —— UI 不要露出半成品入口

---

## 三、产品力与粘性：怎么让用户「每天想打开」

粘性不靠功能堆叠，靠**高频场景被更快、更准地解决**。下面按「已有优势 → 可加强 → 新杠杆」排列。

### 3.1 已有、应继续打磨的粘性锚点

| 能力 | 为何粘 | 加强方向 |
|------|--------|----------|
| 菜单栏 / 托盘统计 | 每天看一眼花了多少钱 | **预算阈值通知**（今日/本周超 ¥X 或 $X 弹一次） |
| Views 历史 + 收藏 | 「回到上次在看什么」 | 启动默认恢复**上次项目+分屏布局**（部分已有，可更显式） |
| 全局搜索 ⌘⇧F | 跨项目找一句话 | 搜索历史、最近命中、**按 agent 过滤** |
| 书签 | 固定常用 repo | 侧栏「最近活跃」自动浮顶（按 7 天 session 数） |
| 导出 HTML/Markdown | 分享、归档、离线读 | **一键「本周摘要」导出**（见 §4.2） |

### 3.2 稳定性 = 隐性粘性

用户不会因为功能多而留下，会因为**从不丢数据、从不卡死、错误能看懂**而留下。

优先做的稳定性项（比新功能更优先）：

1. **加载竞态 / 确认防重入** —— 你们已在 recent commit 里修，应作为 release 亮点持续测
2. **远程 SSH 失败可诊断** —— 连接失败时给出「ssh 命令可复制、缺 sqlite3、PATH 问题」的分级提示（Windows/WSL 文档已有，UI 要接上）
3. **CLI 格式漂移告警** —— 某 agent JSONL 解析失败率升高时，设置里或 tray 提示「请升级 App / 报告 issue」
4. **自动备份 hosts.json / 布局** —— 远程配置丢了用户会直接流失

### 3.3 提升粘性的产品杠杆（按 ROI 排序）

#### A. 「我上周在干什么」—— 会话级洞察（高 ROI）

**痛点：** 多 agent、多项目、多机器，用户记不住哪些会话没收尾、哪些 prompt 有效。

**做法：**

- 基于已有 stats + session meta，加 **Weekly Digest** 视图：
  - 本周活跃项目 Top N
  - 未读/长时间未打开的「进行中」会话（最后一条是 user，assistant 未完成或 turn 仍 running）
  - 本周 token/费用曲线 + 对比上周
- 可选：周一 tray 通知「上周 12 个会话，3 个可能未完结」

**为何粘：** 把「浏览历史」变成「工作回顾」—— 符合开发者周会、写周报、换 context 的真实节奏。

#### B. 远程能力补齐 + 接入零摩擦（高 ROI）

**痛点：** Remote SSH 已落地（见 `docs/remote-ssh-progress.md`），但：

- 远程 **统计、导出、会话树** 仍不支持
- Tailscale 接入要靠 `device-ai-setup.md` 任务书，步骤多
- tail 是 2s 轮询，大文件有延迟感

**做法：**

1. **远程 parity 路线图**（用户可见 checklist）：统计 → 导出 → 会话树 → opencode 回收站
2. **Tailscale 一键接入向导**（App 内）：扫描到设备 → 生成/展示公钥 → 复制一条 ssh 测试命令 → 绿灯后保存 host（文档逻辑 UI 化）
3. 远程 tail：大 session 用 **byte range / tail -c** 增量，而不是全量 cat

**为何粘：** 笔记本 + 台式机 + 远程 GPU 机器是典型开发者 setup；谁先把「远程和本地一样好用」做稳，谁就是 daily driver。

#### C. Local Web 模式（中高 ROI，已有规划）

见 `docs/plan/web-server-mode.md`。

**痛点：** 只想快速查一条历史、给同事看导出结果、在 iPad 上浏览 —— 不想开完整 Desktop。

**做法：** `npx cc-sessions-viewer serve` + loopback token，首版覆盖：列表、阅读、搜索、导出（只读为主）。

**为何粘：** 降低打开门槛；Desktop 仍是完整版，Web 是「随时查」的轻入口，两者互补而非替代。

#### D. Prompt / 片段复用（中 ROI）

**痛点：** 好 prompt 散落在旧会话里，每次重新写。

**做法：**

- 从任意 user 消息 **「存为片段」**（本地库，不上云）
- 侧栏或 composer `@snippet` 插入
- 可选：从书签项目里「本周高频 user 首句」推荐

**为何粘：** 直接加速下一次 coding session，和 CLI 工具链强耦合。

#### E. 跨会话对比 / diff（中 ROI，差异化）

**痛点：** 同一个 bug 问了 Claude 又问 Codex，不知道哪个方案更好。

**做法：** 选两个会话（或同会话两个 checkpoint）→ 并排 diff 关键 assistant 回复 / tool 调用链。

**为何粘：** 多 agent 用户的独特需求，竞品少做。

#### F. 团队协作（低 ROI，现阶段不建议重投入）

共享会话、评论、权限 —— 需求真实但会引入后端、账号、合规，与「本地优先」定位冲突。建议维持 **导出 HTML + 可选 Web serve** 作为分享路径，不做 SaaS。

---

## 四、下一步开发建议（优先级路线图）

结合当前代码状态、已有 plan 文档、以及「稳定性 > 差异化功能 > 锦上添花」原则。

### Phase 0 — 底座（fork 友好版，不拆上游热区）

| 项 | 解决痛点 | 产出 | Fork 说明 |
|----|----------|------|-----------|
| ~~拆 `App.vue` composable~~ | — | — | **留给上游做**；fork 只把**新逻辑**放进 `src/fork/` 或独立 module |
| **merge 区文档 + 冒烟清单** | 每次合 upstream 冲突爆炸 | `gpt建议/merge-zones.md` | 标记热区、自有模块、合完必测项 |
| **勤 merge upstream** | 分叉越大越难合 | 每周或每 2 周合一次 | 小步合，不要攒 3 个月 |
| 远程错误分级 UI | Tailscale/SSH setup 劝退 | `HostManagerModal` 扩展 | 改自有 modal，少改 App.vue |
| hosts/布局自动备份 | 配置丢失 = 用户流失 | `hostState.ts` / 独立 persistence | 不碰上游 settings 结构 |

### Phase 1 — 粘性核心（用户可感知）

| 优先级 | 功能 | 痛点 | 备注 |
|--------|------|------|------|
| P0 | **Weekly Digest + 未完结会话** | 「我到底进行到哪了」 | 复用 stats aggregate，前端新 view 即可 |
| P0 | **远程统计 + 导出 parity** | 远程用户二等公民 | `remote-ssh-progress.md` 已知限制 |
| P1 | **费用预算 / 阈值通知** | 托盘看了就忘 | 通知插件已有 |
| P1 | **Tailscale 接入向导（App 内）** | 文档任务书门槛高 | 衔接已有 scan 能力 |
| P2 | **Prompt 片段库** | 重复劳动 | 纯 localStorage/SQLite |

### Phase 2 — 边界扩展

| 优先级 | 功能 | 痛点 | 备注 |
|--------|------|------|------|
| P1 | **Local Web serve 首版** | 非 Desktop 场景查会话 | 按 `web-server-mode.md` 阶段 1–3 |
| P2 | **Codex fork 对接** | TODO 已存在 | 与 composer 能力一致 |
| P2 | **远程 tail 增量** | 大 session 2s 全量 cat 卡 | ssh 侧优化 |
| P3 | **跨会话 diff** | 多 agent 对比 | 差异化 |

### Phase 3 — 克制地加功能

- Desktop pet、background media、分屏快捷键 —— 已有用户喜欢，**不要**作为拉新主线
- 新 agent 接入：跟 CLI 生态走（Cursor CLI、新 opencode 格式等），继续 trait 模式即可
- Pi / Kimi / Grok **GUI Chat**：文档已明确 intentional 不做，保持 TUI + 浏览，避免 scope 再爆炸

---

## 五、建议刻意不做的（至少下一季）

1. **公网托管 / 多用户 SaaS** —— 与本地优先、隐私叙事冲突  
2. **再叠一层「AI 总结所有会话」的大模型功能** —— 成本高、隐私敏感、易与 agent 本身重复；Weekly Digest 用结构化 meta 足够  
3. **Fork 侧拆 App.vue / lib.rs** —— 与 upstream 热区正面冲突，merge 成本指数上升（§九）  
4. **为了功能矩阵整齐而给每个 agent 做 GUI Chat** —— Kimi/Grok/Pi 已证明 TUI 路径更稳  

---

## 六、产品定位一句话（供内部对齐）

> **Sessions Viewer 应该是「所有 coding agent 的本地记忆层」** —— 浏览、搜索、续接、度量、跨机器同步；而不是第二个 IDE。

Daily active 的来源应是：**查历史、续会话、看账单、跨设备看同一批 transcript**；不是再做一个 ChatGPT 客户端。

---

## 七、成功指标（建议跟踪）

| 指标 | 说明 |
|------|------|
| 7 日留存 / 30 日留存 | 桌面 App 可用匿名启动计数 |
| 人均周打开次数 | 托盘/菜单栏用户应 ≥3 |
| 远程 host 绑定率 | 配置了 ≥1 远程的用户占比 |
| 搜索 / Digest 使用率 | 验证「记忆层」 hypothesis |
| 崩溃率 & 命令失败率 | Tauri + 远程 ssh 错误分类上报（opt-in） |
| NPS 开放题 Top3 | 「少了什么你就卸载」 |

---

## 八、总结

| 维度 | 评价 | 下一步（fork 视角） |
|------|------|---------------------|
| 架构 | Agent 抽象优秀 | **fork 不拆热区**；新能力进冷区模块 |
| 测试 | 逻辑层强，UI 壳弱 | merge 后跑 `test:run` + 5 条冒烟 |
| 功能广度 | 很宽，略超「viewer」 | Digest / 远程 parity 做深，Web serve 等上游 |
| 粘性 | 托盘统计、Views 历史有基础 | Weekly Digest + 预算通知（新 view） |
| 稳定性 | 最近在补竞态/远程性能 | 错误可诊断、hosts 备份；勤 merge upstream |
| Merge | App.vue/lib.rs 已分叉 | §9 薄 glue + 向上游 PR 减分叉 |

**如果只选一件事（fork 版）：** 先做 **Weekly Digest + 未完结会话**（全新 `views/` + stats 调用，几乎不碰热区），同时建立 **merge 纪律**（§9.3）。不要 fork 侧大拆 App.vue。

---

## 九、Fork 维护策略（merge 友好）

你是 fork，上游（jerrywu001）还会持续加 agent、聊天、分屏、统计——**他们改得最多的文件，正是你现在已经改过的地方**。再做大结构 refactor，每次 merge 都会变成「手工三方合并 App.vue 5000 行」。

### 9.1 冲突热区（尽量少动、动则薄）

| 热区 | 上游改频 | 你 fork 已改 | 策略 |
|------|----------|-------------|------|
| `src/App.vue` | 极高 | +~424 行 | **只加 import + 1 行 init**，业务进 `src/fork/` |
| `src-tauri/src/lib.rs` | 极高 | +~434 行 | command **只注册**；实现已在 `remote/`，保持 |
| `src/api.ts` | 高 | +~88 行 | fork API 放 `src/api/remote.ts`（或 `src/fork/api.ts`） |
| `src/types.ts` | 高 | 有改 | fork 类型放 `src/fork/types.ts` extend，或明确 block 注释 |
| `src/components/Sidebar.vue` | 高 | +167 行 | 主机分组 UI 可考虑抽 `SidebarHostGroups.vue` **新组件** |
| `src/locales/*.ts` | 中 | 各 +50~60 行 | 可接受；冲突时按 key merge |

**冷区（放心加功能）：** `src/views/FileExplorerView.vue`、`src/modals/HostManagerModal.vue`、`src/hostState.ts`、`src-tauri/src/remote/**`、`docs/tailscale/**`、`gpt建议/**`

### 9.2 扩展模式：「薄 glue + 厚模块」

以后每条 fork 功能按这个 checklist 做：

```
1. 新 view / modal / Rust module —— 90% 代码在新文件
2. App.vue 只增加：import + provide/register + 路由/tab 枚举一项（≤10 行）
3. lib.rs 只增加：generate_handler! 一行 + 转发到 remote/ 或 fork/
4. api.ts 只增加：re-export 或一行 invoke 包装
5. 单测写在新 module 的 test 里，不依赖 App.vue
```

你们远程功能已经部分符合（`remote/mod.rs` 4000+ 行、`HostManagerModal` 独立）。**下一功能（Digest、预算通知）也应同样做**——新 `WeeklyDigestView.vue` + `weeklyDigest.ts`，而不是往 App.vue 塞 200 行逻辑。

### 9.3 Merge 纪律

1. **频率：** 每 1–2 周从 `origin/main` merge 一次；攒 20 个 upstream commit 再合 = 痛苦一次付清。
2. **流程：**
   ```bash
   git fetch origin
   git merge origin/main   # 或 rebase，团队选一种固定下来
   # 冲突优先级：先保留 upstream 的 App.vue/lib.rs 结构，再把 fork glue 贴回去
   npm run test:run && npm run build
   ```
3. **合完必测（冒烟 5 条）：** 本机列项目、打开会话、远程 host 连接、HostManager 增删、FileExplorer 打开。
4. **记录：** 每次 merge 在 `gpt建议/merge-log.md` 记冲突文件列表，热区会越摸越准。

### 9.4 长期路线：减少分叉，而不是减少 merge

| 策略 | 说明 |
|------|------|
| **向上游 PR** | Tailscale 扫描、Windows 远程、文件浏览器——若上游愿意收，fork 独有代码变 0，merge 几乎免费 |
| **等上游拆 App.vue** | 上帝文件问题他们迟早会碰；你不在 fork 重复做一遍 |
| **差异化放冷区** | Digest、片段库、预算通知——用户感知强、merge 风险低 |
| **不要 duplicate 上游 plan** | `web-server-mode` 上游已在规划；fork 可等或协作，别平行实现两套 |

### 9.5 修订后的优先级（fork 视角）

| 做 | 不做（fork 侧） |
|----|----------------|
| Weekly Digest（新 view + stats） | 拆 App.vue composable |
| 远程统计/导出 parity（扩 `remote/`） | 重写 lib.rs 分层 |
| Tailscale 向导（扩 HostManagerModal） | 改 api.ts 为 transport 抽象（等上游 web-server plan） |
| 向上游提 PR（远程/Tailscale 通用部分） | 与 upstream 平行做 Local Web serve |
| merge 纪律 + 冒烟清单 | 在 Sidebar/App.vue 里堆更多内联逻辑 |

### 9.6 一句话

> **Fork 的架构目标不是「比上游更干净」，而是「比 upstream 多几块积木，且 merge 时只需重贴胶水」。**

上游继续当「引擎 + 主 UI 壳」；你的 fork 当「远程 / 多机 / 文件浏览 / Digest 等插件层」。这样原作者更新 agent 解析、聊天 composer 时，你主要是 **merge + 跑测试 + 补几行 glue**，而不是重写半个 App.vue。

---

*本文件为外部审阅记录，可随时增补；fork 约束下 Phase 0 以 merge 友好为准，结构性重构留给 upstream。*
