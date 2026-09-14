# P46 Windows 平台适配：env_path 跨平台化 + CLI/桥安装链 + 终端/进程语义

> 状态：**实施中**（2026-09-13 起；2026-09-14 追加安装链事故修复，见 A.10）。§3.1/§3.3/§3.5/§3.6/§3.9 与 §5 的步骤 1~6 已落地，
> `cargo test`（201 项）与 `vitest`（865 项）全绿；真机端到端验收见 §4 的各条状态。
> 本文档的「现状」与「实测」在两台真机上验证过：
>   - 机器甲 `hui@10.0.0.8`（Windows 11 家庭中文版 22631 / 用户 `李前辉` / 中文用户名）
>   - 机器乙 `zhubaoduo@r7000p`（Windows 10 家庭中文版 19045 / 全 ASCII 用户名 / nvm4w）
> 机器甲已于 2026-09-14 起失联，后续验证在机器乙进行。命令与输出见附录 A。
> 前序：P31（内嵌运行时）、P29（onboarding 四态）、P23（内嵌终端）。
> **本文档修正三处历史结论**，见 §1.3。

## 0. 一句话

仓库在 macOS/Linux 上工作良好，但 `src-tauri` 里 `env_path.rs` 是**纯 Unix 假设**的单一事实源，
且 P31/P29/P23 三份规格书都写了「不做 Windows / 另案处理」（`plan-p31:50`、`plan-p29:49`、
`plan-p23:123`）。**同时 CI 与官网一直在发布 Windows 包**（`release.yml` 的 `windows-latest`
腿 → NSIS）。本文把这个已经存在的平台从「构建成功但不可用」变成「可用」，并给出可验收的标准。

---

## 1. 背景与实测结论

### 1.1 症状（用户报障，2026-09-13）

朋友在 Windows 上使用本应用：
1. **识别不到 Claude Code**（本机 `C:\Users\李前辉\.local\bin\claude.exe` v2.1.220 正在运行中）。
2. **「一键安装」（Oh My Pi）拉起窗口后应用消失**。

真机取证还原（`%LOCALAPPDATA%\com.zhubaoduo.ainone-ui\logs\ainone-ui.log`）：

```
17:22:52  ainone-ui 启动完成
17:24:14  [quickask] 自动采用 harness 配置：claude-code（anthropic 协议，模型 deepseek-v4-flash）
17:26:34  [cli] 安装 Oh My Pi 候选 1/2
17:27:33  [cli] 安装 Oh My Pi 候选 1/2
17:28:03  [cli] 安装 Oh My Pi 候选 1/2      ← 之后日志永久停在此处
```

「候选 1/2」后再无下文 = 走完候选链全部失败；包本体**其实装成功了**
（`~/.bun/bin/omp.exe` 落盘时间 17:28:04，与日志同一秒），
失败发生在**装完之后的真值验证**：`find_program("omp")` 找不到。
「拉起窗口后消失」= 安装动作触发后无任何 harness 可渲染，用户自行关窗；应用进程本身不崩
（60s 稳定性实测存活，事件日志无 `ainone-ui.exe` 崩溃记录，`Crashpad\reports` 为空）。

### 1.2 根因（四个独立缺陷叠加）

| # | 位置 | 现状 | Windows 实测后果 |
|---|---|---|---|
| R1 | `env_path.rs:230` `find_program` | `dir.join(program)`，**不补 PATHEXT** | `claude.exe`/`npm.cmd`/`omp.exe` 一律找不到 → **总闸** |
| R2 | `env_path.rs:53` `home()` | 只读 `HOME` | **GUI 进程没有 `HOME`** → 所有 home 派生目录整块失效 |
| R3 | `env_path.rs:123,133,171` | PATH 按 `:` 切分/拼接 | 真实 PATH 32 段 → 切完只剩 1 个存活目录；拼出的 PATH 是非法串 |
| R4 | `connector.rs:773` | `.env("HOME", …unwrap_or_default())` | 上游 `HOME` 缺失 → 显式注入 **`HOME=""` 空值** |

R4 的性质：无 HOME 时应用不覆盖，子进程自身有正确的 `USERPROFILE` 可回退；
而注入空值后，凡「HOME 优先」的工具会解析空路径。**这是应用主动引入的退化**，非平台限制。

### 1.3 对既有文档结论的修正（以本文实测为准）

P31 任务二把内嵌 bun 定为 `1.3.4`（`runtime-versions.json`），当时未覆盖 OMP 这一档。
本次实测发现**内嵌 bun 版本是 OMP 在 Windows 上的硬阻塞**：

| 实验 | 结果 |
|---|---|
| 内嵌 `bun.exe` 1.3.4 跑 `omp/dist/cli.js --version` | `exit=1`，`SyntaxError: Unexpected identifier 'u'`（`dist/cli.js:163`） |
| `bun 1.3.14`（官方下载）跑同一个 `cli.js` | `exit=0`，输出 `omp/18.1.19` |
| `omp.exe --version`，PATH 上放 1.3.14 | `exit=0`，输出 `omp/18.1.19` |
| `omp.exe acp`，PATH 上放 1.3.14 | **存活**（PID 持续 > 8s） |

`@oh-my-pi/pi-coding-agent@18.1.19` 的 `package.json` 声明 `engines.bun = ">=1.3.14"`，
内嵌 1.3.4 **不满足其声明下限**（实测确认不可运行，非仅警告）。
另：`~/.bun/bin` **不在**用户 PATH 上，而 `~/.bun/bin/omp.exe` 是 bun 编译的 shim
（`omp.bunx` 内容为 UTF-16 的 `install\global\node_modules\@oh-my-pi\pi-coding-agent\dist\cli.js`），
运行时**依赖 `bun` 在 PATH 上**——所以「内嵌 bun 目录必须进注入的 PATH」是 OMP 可用的前提。

### 1.4 一条必须记下的环境事实

`C:\Users\李前辉` 被系统自己占用了。该目录下**同时存在**：真实用户 profile、
名为 `李前辉\AppData` 的目录、以及 `ÀîÇ°»Ô`、`鏉庡墠杈`、`鏉庡墠杈塡AppData` 等乱码目录。
**这是 GBK/UTF-8 编码往返产生的垃圾，不是本应用写的**（应用只写
`%APPDATA%\com.zhubaoduo.ainone-ui`，文件级，不可能生成 `xxx\AppData` 形式）。
但结论很重：**中文用户名路径在本机会以多种编码形态泄漏到文件系统**，
「全 ASCII 路径」是 Windows 场景下必须保住的安全边界，不能在运行时去猜编码。

---

## 2. 目标与范围

### 2.1 目标（本期必须达成）

**G1** Windows 上「识别 harness」与 macOS 同等正确：`claude` / `codex` / `omp` / `opencode`
装在各自标准目录（含中文用户名）时，设置页四态显示 `ready`，新建会话可启动。
**G2** Windows 上内嵌终端可开、可关、进程不泄漏。
**G3** Windows 上 CLI / 桥的一键安装链不再依赖 POSIX `curl|sh`，且 OMP 装完即用。
**G4** macOS / Linux 行为**逐条不变**（回归证据见 §9）。

### 2.2 范围外（明确不做，本期）

- **不做 Windows 的窗口/托盘/通知之外的系统集成**：`webview_resilience`（白屏自愈、卡死看门狗）
  维持 `#[cfg(target_os = "linux")]`，Windows 无自愈（模块头注释已声明不做跨平台）。
  理由：WebView2 的崩溃模型与 WKWebView/WebKitGTK 不同，需独立 API（`ICoreWebView2` 事件），
  本期无真机验证纵深，宁可显式缺失也不做未验证的实现。
- **不改前端与 Windows 无关的路径展示逻辑**，但 §5.2 列出的必改项除外。
- **不做 Windows 安装包签名**（与 P33 的 macOS 签名同属发版前置，另案）。
- **不替用户改 shell profile / 系统 PATH**（延续 P29「不替用户写 shell profile」）。
- **不做 `bun build --compile` 单文件化**，不改桥的内嵌策略（延续 P31 不做清单）。
- **不做 nvm-windows / fnm / volta 的完整覆盖**：只覆盖 §3.2 清单里实测存在的落点，
  未验证的版本管理器不加代码（宁可漏装让用户手配，不写猜的路径）。

---

## 3. 设计

### 3.1 `env_path.rs` 跨平台化（核心，单点改造）

该模块是「登录 shell 环境」的唯一事实源，被三个消费点共用
（`adapters.rs` 程序检测、`terminal.rs` 终端 env、`agent.rs` harness 子进程 env），
**改一处即全链生效**——这是选择在此处修而不是在各调用点打补丁的理由。

| 子项 | 设计 |
|---|---|
| 家目录 | 新增 `pub fn home()` 语义：**优先 `HOME`（保留 Git Bash/msys 用户的真实选择），空则退 `USERPROFILE`**。`dirs::home_dir()` 也可，但本模块已有自己的 `home()`，统一走它避免两套语义 |
| 目录分隔符 | 新增 `pub fn path_sep() -> char`（Windows `;` / 其他 `:`）；`split(':')` → `split(path_sep())`，`join(":")` → `join(path_sep())`。**`enhanced_path()` 现有三处调用点自动受益** |
| 可执行判定 | `find_program` 增加 PATHEXT 展开。**两处经第二台真机修正**（见 A.8）：① **Windows 上后缀候选排在原名之前**（`suffix_order_from`）——原名优先会命中 `C:\Windows\system32\npm` 这个 0 字节无扩展名诱饵；② `is_executable` 在 Windows 上要求**文件非空**（`executable_from_meta`）——0 字节文件不可能可执行。两者都抽成纯函数，可在 macOS 上单测 Windows 分支 |
| 增强目录 | Windows 分支追加：`%USERPROFILE%\.bun\bin`、`.local\bin`、`.cargo\bin`、`%APPDATA%\npm`、`%LOCALAPPDATA%\Microsoft\WinGet\Links`、`%LOCALAPPDATA%\Programs`、`%LOCALAPPDATA%\Volta\bin`、`%USERPROFILE%\scoop\shims`、`C:\Program Files\nodejs`、`C:\Program Files\Git\cmd`。**一律「存在才 push」**，沿用现有 `push_if_dir` 纪律 |
| 绝对路径判据 | `looks_like_explicit_path`：Windows 认 `/`、`\`、`is_absolute()`；POSIX **只认 `/`**（`\` 在 POSIX 是合法文件名，加进去会改变原行为） |
| 来源标签 | `source_at` 里的 `"/.nvm/"`、`"/opt/homebrew"` 等字面量 → 先归一分隔符（`normalized`）再做大小写不敏感比较 |
| 登录 shell 抓取 | Windows **不抓**（无 POSIX 语义；`SHELL` 可能被设为 cmd.exe）。`fetch_login_shell_env` 提前返回 None。**POSIX 参数语义留给 Git Bash 用户不做**（本期范围外） |
| 超时 kill | 抽 `kill_by_pid(pid)`：POSIX 保持 `Command::new("kill")` **逐字不变**；Windows 用 `taskkill /T /F`。不用 `child.kill()`——`child` 已被 move 进读线程，`wait()` 持锁会阻塞到进程结束（正是超时场景下最坏的选择） |

**红线：不得引入「Windows 猜测逻辑」到 POSIX 路径。**
所有平台分支用 `#[cfg(windows)]` / `cfg!(windows)` 显式隔离，
POSIX 侧代码路径逐字保持（§9 用测试证明）。

### 3.2 各 harness 的标准落点（Windows）

**实测覆盖两台差异很大的机器**（`李前辉` 用 native installer；`zhubaoduo` 用 npm 全局 + nvm4w）。
下表「机器甲/乙」两列都填出，是为了不把某一台的特例当成普遍规律：

| harness | 程序名 | 机器甲（`李前辉`） | 机器乙（`zhubaoduo`） |
|---|---|---|---|
| Claude Code | `claude` | `%USERPROFILE%\.local\bin\claude.exe`（native installer） | `D:\Develop\node\claude.cmd`（npm 全局，**非标准位置**） |
| Codex | `codex` | `%APPDATA%\npm\codex.cmd` | `D:\Develop\node\codex.cmd` |
| Oh My Pi | `omp` | `%USERPROFILE%\.bun\bin\omp.exe`（bun shim，**需 bun 在 PATH**） | 未装 |
| Pi | `pi` | 未装 | 未装 |
| OpenCode | `opencode` | 未装 | 未装 |
| node | `node` | `C:\Program Files\nodejs` | **nvm4w**：`NVM_SYMLINK=C:\nvm4w\nodejs` → `D:\Develop\nvm\v20.19.6` |

由此得出两条实现决定（都不写死具体路径，而是覆盖「约定」）：
- **npm 全局目录不能只猜 `%APPDATA%\npm`**：机器乙把它设在 `D:\Develop\node`，靠
  用户 PATH 里的条目覆盖即可（进程 PATH 在增强目录之后兜底），应用**不改用户配置**。
- **nvm4w 的落点是 `C:\nvm4w\nodejs`（一个 reparse point / junction）**，不是
  POSIX 的 `~/.nvm/versions/node/*/bin`。`nvm_bins()` 的 POSIX 展开在 Windows 上不适用，
  但该目录**本来就在进程 PATH 上**（`NVM_SYMLINK`），故无需另加代码；
  `push_if_dir` 用 `is_dir()` 判 junction 会正常通过。


### 3.3 CLI 安装链（`connector.rs`）跨平台

**设计原则：与既有设计保持一致，不发明新模式。** 现状 `CLI_INSTALLERS` 是**按工具分别设计**的
（非统一 npm）：Claude Code / OpenCode 走官方 `Script`，Codex / OMP / Pi 走 `Package(bun→npm)`。
因此 Windows 适配只在「Script 在哪两个工具上无法成立」处破例，其余一律不动。

**Claude Code：对称性成立，按平台选脚本。** 官方文档
（`https://code.claude.com/docs/en/setup`，正文实测抓取）在同一个 "Native Install (Recommended)"
表里给了三份：

```
macOS, Linux, WSL:  curl -fsSL https://claude.ai/install.sh | bash
Windows PowerShell: irm https://claude.ai/install.ps1 | iex
Windows CMD:        curl -fsSL https://claude.ai/install.cmd -o install.cmd && install.cmd && del install.cmd
```

**采用 `install.cmd` 而非 `install.ps1`**，理由是它与现有 `Script` 候选的形状完全同构：
「下载到临时文件 → 执行该文件」两步 argv。且实测证明 `CreateProcess` **能**用绝对路径执行
`.cmd`（见附录 A.5），因此**不需要** PowerShell 的任何参数（`-ExecutionPolicy Bypass`、
`-File` 位置规则、5.1/7 首参差异一概绕开），也天然回避一行式 `irm|iex` 无法传参的问题。
落点 `%USERPROFILE%\.local\bin\claude.exe`（官方文档明载，且已在目标机实见）。

**OpenCode：对称性经实测证伪，Windows 只能走 npm。** 证据：

| 检查 | 结果 |
|---|---|
| `https://opencode.ai/install.ps1` | **404** |
| `https://opencode.ai/install.cmd` | **404** |
| `https://opencode.ai/install` | 200，正文 `#!/usr/bin/env bash`（POSIX only） |
| 官方文档 Windows 节 | 首推 **WSL**；原生 Windows 只列 `choco` / `scoop` / `npm install -g opencode-ai` / `mise` / `docker` |

即：OpenCode 在 Windows 上**不存在对称脚本**，且其 POSIX 脚本连 Windows 分支本身都是坏的
（脚本按 `opencode`（无扩展名）`mv`+`chmod`，而 `opencode-windows-x64.zip` 里只有
`opencode.exe`）。可用的进程内手段只剩 npm（bun/npm 是应用已有的运行时链）。

设计：
- `CliSpec` 增 `windows: &'static [CliCandidateKind]`；`&[]` = 继承 `candidates`（三平台一致）。
- Claude Code → `windows = [Script { url: "https://claude.ai/install.cmd" }]`
- OpenCode → `windows = [Package(Bun, "opencode-ai"), Package(Npm, "opencode-ai")]`
- Codex / OMP / Pi → `windows = &[]`（`Package` 本就跨平台，一字不改）
- `Script` 执行层按平台分叉：POSIX = `sh <tmp>`（现状不变）；Windows = 直接执行 `<tmp>.cmd`。
  POSIX 的 `--no-modify-path`（opencode 专用）保持只在 POSIX 分支出现。
- 失败文案里的 `curl -fsSL https://bun.sh/install | bash` 按平台分叉——Windows 给
  `powershell -c "irm bun.sh/install.ps1|iex"`（bun 官方 Windows 方式；目标机上 `omp.exe`
  自身报错时给出的就是这一句，可直接引用）。

> **已知限制**：目标机所在网络访问 `claude.ai` 被区域拦截（302 →
> `claude.com/app-unavailable-in-region`，正文为 HTML）。官方排障文档明确记载该现象
> （「HTML 被 iex 当脚本跑」= URL 返回 HTML 而非脚本，若写着 "App unavailable in region"
> 即区域不支持）。因此 **Claude Code 的安装链在目标机上无法端到端验证**，
> AC-3.2 只验证到「候选构造正确、URL 与官方文档一致」，不谎报安装成功。

### 3.4 终端（`terminal.rs`）

- 默认 shell：Windows = `%COMSPEC%`（`cmd.exe`），**无 `-l` 参数**（cmd 不认）；
  有 `pwsh.exe` 则优先 `pwsh`（本机无 pwsh，有 `powershell.exe`；不擅自用 `powershell.exe`
  作为默认，因其启动慢且交互体验差，作为 `pwsh` 缺失时的次选需用户拍板）。
- `kill_unix` → 新增 `kill_tree(pid)`：Windows 走 `taskkill /PID <pid> /T /F`
  （系统自带，实测 `where taskkill` 可用；`/T` 杀进程树对应 POSIX 的进程组语义）。
  POSIX 侧 `kill(-pgid, 9)` **逐字不动**。
- `pty.rs`（前端）兜底的 `program: "/bin/zsh", args: ["-l"]` → 平台分叉。

### 3.5 内嵌 bun 版本提升（`runtime-versions.json`）

`1.3.4` → **`1.4.0`**（用户 2026-09-13 拍板：已在本机与他人环境验证）。
- 四个 target 的 sha256 取自官方 `bun-v1.4.0/SHASUMS256.txt`（见附录 A.4）。
  Windows 那一份经**实际下载校验吻合**（`e6f093d3…c95901`），非仅抄录。
- 影响面：`scripts/prepare-runtime.mjs` 幂等逻辑按 sha256 判定，版本变了会自动重下；
  CI 四个矩阵腿都会重新下载（约 35~99MB/腿）。
- 兼容性：`1.4.0` 高于 OMP 声明的下限 `>=1.3.14`，且**已在目标机实测**跑通
  `omp cli.js --version` / `omp.exe --version` / `omp acp`（附录 A.4）。

### 3.6 「内嵌 bun 必须进注入的 PATH」

`agent.rs` / `connector.rs` 注入的 PATH 由 `embedded_path_for_children(app)` 产出：
`enhanced_path()` + **内嵌 bun 目录（追加在最后）**。

**为什么放最后而不是最前**：仓库既有的 `resolve_bun_in` 明确规定「system bun 优先，
bundled 兜底」。若 PATH 里把内嵌 bun 置于首位，就会出现「桥用 system bun 启动、
但 PATH 上的 `bun` 却是内嵌版」这种自相矛盾的状态。放最后 = 与既有优先级口径一致，
且仍能修掉目标故障（PATH 上**一个 bun 都没有**时不再 exit 255）。

理由（OMP 的硬依赖）：`omp.exe` 是 bun 编码的 shim（其 `.bunx` 记录目标 JS 路径），
运行时**要在 PATH 上找到一个 `bun`**，否则直接
`exit 255` 报 `error: bun is not installed in %PATH%`。
机器甲实测：装是装成功了，跑不起来。内嵌 bun 是应用自带的运行时，应当由应用自己提供，
而不是要求用户另装一个。

### 3.7 控制台窗口（`CREATE_NO_WINDOW`）

`main.rs:2` 的 `windows_subsystem = "windows"` 让 release 版成为无控制台的 GUI 进程；
凡自行 `std::process::Command` / `tokio::process::Command` 起「控制台子系统」子进程且不带
`CREATE_NO_WINDOW`，Windows 会为子进程新开可见控制台窗口。

- **已豁免**：`agent.rs:155,204` 走 `app.shell().command(...)` ——
  `tauri-plugin-shell-2.3.6/src/process/mod.rs:20,173` 在 `#[cfg(windows)]` 下设了
  `CREATE_NO_WINDOW`（已核对依赖源码）。
- **需补**（全仓 `grep creation_flags` 目前 0 命中）：
  `connector.rs:428`（装桥）、`connector.rs:770`（装 CLI）、`gitmeta.rs:21`（查分支，
  **感知最强，每次闪一次**）、`embedded_runtime.rs:184`（运行时诊断）、`harness_meta.rs:883`（sqlite3）。
- 统一加一个 `#[cfg(windows)] .creation_flags(CREATE_NO_WINDOW)` 的小包装，
  避免 5 处重复字面量。

### 3.8 其他必须同时修的次级缺陷

| 项 | 位置 | 处理 |
|---|---|---|
| **OMP 默认模型写入（跨平台既有 bug）** | `harness_meta.rs:866-896`（写）、`:951-985`（测试） | 见 §3.9，**这是本期优先级最高的修复，且不止影响 Windows** |
| 路径尾分隔符 | `workspaces.rs:61`、前端 `normPath.ts:5` | 同时去 `/` 与 `\`，**两侧语义保持一致**（该文件注释明确要求与 Rust 同步） |
| 前端绝对路径判据 | `chat/logic/fileRef.ts:11` | `startsWith("/")` → 兼容 `X:\` 与 UNC `\\` |
| OpenCode 的 XDG 落点 | `harness_config.rs:75`、`harness_meta.rs:49`、`adapters.rs:305` | Windows 改用 `%APPDATA%` 族。**本机未装 OpenCode，落点无法实测**，标注为待验证 |

### 3.9 OMP 默认模型：从「外部 `sqlite3` 写 db」改为「`omp config set`」

#### 现状是坏的，且不是 Windows 特有

`omp_set_default_model`（`harness_meta.rs:866`）用外部 `sqlite3` 命令写
`~/.omp/agent/agent.db` 的 `settings` 表。两重问题：

**① Windows 无 `sqlite3.exe`**（目标机实测 `<not found>`），该调用直接失败，仅 `log::warn!`。

**② 即便有 sqlite3，它在所有平台上都已失效。** OMP 已改用 **`bun:sqlite`**（内置，无外部命令），
且 `config.yml` 是权威设置源、`agent.db.settings` 只是**旧安装的迁移来源**。
隔离 `HOME` 对照实验（附录 A.6）：

| 场景 | `omp config get modelRoles` |
|---|---|
| 只有 `agent.db`（无 `config.yml`） | 读 db 值，**且 omp 启动时把 db 迁移生成了 `config.yml`** |
| `config.yml` 已存在 | 读 `config.yml`；`omp config set` **完全不更新 db** |
| 无 yml 时用 `sqlite3` 写 db | 有效（触发迁移）——**这是唯一的有效路径** |

本机（macOS）即活证据：`agent.db` 的 `modelRoles` 是 `glm-5.3`（更新时间 2026-09-12 07:26，
比 `config.yml` 的 09-11 21:25 **更晚**），而实际生效值来自 `config.yml` 的
`deepseek/deepseek-v4.1-flash`。**说明仓库确实写进了 db，但 omp 根本不看。**

#### 目标状态

改用 OMP 官方的非交互配置入口（`omp config` 子命令，`ACTION = list|get|set|reset|path|init-xdg`）：

```rust
// 伪码：先读回现有 record，合并 default，再整条写回
let cur = run_omp(&["config", "get", "modelRoles"])?;      // JSON 对象字符串
let merged = merge_default(cur, &format!("ainone/{model}"));
run_omp(&["config", "set", "modelRoles", &merged])?;
```

**两个实测约束（都踩过）**：
- **点号路径不通**：`omp config set modelRoles.default xxx` → `Unknown setting: modelRoles.default`
  （`findSettingDef` 要求 key 精确命中 schema 路径）。必须整条 record 写。
- **整键是覆盖**：所以**必须先 `get` 合并再 `set`**，否则会清掉用户的 `plan` / `smol` / `vision`
  等其他模型角色。

**Windows 实测已通过**（附录 A.6）：`omp config set/get` 退出码 0，`config.yml` 正确生成。

失败面沿既有纪律：`omp` 不在 PATH（如 OMP 未装）→ 跳过联动并 `log::warn!`，不阻塞模型写回。

#### 连带必须改的既有注释

以下注释描述的是 OMP 的**旧行为**，当前版本源码已不成立，须一并更正，否则会误导后来者：
- `harness_meta.rs:861-865`（「只认 ~/.omp/agent/agent.db settings 表的 modelRoles.default」）
- `harness_meta.rs:951-957` 测试名与注释（`omp_default_model_sync_writes_settings_table`）
- `harness_config.rs:871-873`

同样，测试 `harness_meta.rs:951-985` 现用 `sqlite3` 建表 + `.expect("sqlite3 可用")`，
Windows 必失败（附录 B），须随实现改写为对 `omp config` 的调用（注入式纯函数保留）。

---

## 4. 验收标准

判定方式缩写：**真机** = 在 `hui@10.0.0.8` 上以用户 `李前辉` 实测；
**cargo** = `cargo test`；**vitest** = `pnpm test`。

### 4.1 env_path 跨平台化（G1 核心）

| # | 验收项 | 判定方式 |
|---|---|---|
| AC-1.1 | Windows 上 `home()` 返回 `%USERPROFILE%`；`HOME` 有值时仍优先 `HOME` | cargo（注入环境的纯函数单测） |
| AC-1.2 | `path_sep()` Windows=`;`、其他=`:`；`enhanced_path()` 用 `path_sep()` 拼接 | cargo |
| AC-1.3 | `find_program("claude")` 在 `%USERPROFILE%\.local\bin\claude.exe` 存在时命中，返回的 path 以 `.exe` 结尾 | 真机 + cargo（临时目录伪造 PATHEXT 场景） |
| AC-1.4 | `find_program("npm")` 命中 `%APPDATA%\npm\npm.cmd`；`find_program("node")` 命中 `node.exe` | 真机 |
| AC-1.5 | `PATHEXT` 环境变量缺失时退默认集，仍能命中 `.exe` | cargo |
| AC-1.6 | PATH 用 `;` 切分：给定真实 Windows PATH，存活的目录数 = `;` 段数（对比现状 32→1） | 真机（打印口径）+ cargo |
| AC-1.7 | 用户填绝对路径 `C:\...\claude.exe` 时不做 PATH 检索，直接判定 | cargo |
| AC-1.8 | **POSIX 侧零回归**：`cargo test env_path` 全绿，且 `enhanced_dirs()` 在 macOS 上的输出与改动前**逐元素相同**（测试内固化基线快照） | cargo（macOS 本机） |

### 4.2 harness 识别（G1 用户可见面）

| # | 验收项 | 判定方式 |
|---|---|---|
| AC-2.1 | 设置页 Claude Code 卡片状态为 `ready`，`resolvedPath` = `C:\Users\李前辉\.local\bin\claude.exe` | 真机（UI 截图 + `adapter_status` 返回值） |
| AC-2.2 | Codex 卡片 `ready`，路径指向 `%APPDATA%\npm\codex.cmd` | 真机 |
| AC-2.3 | OMP 卡片：CLI 在 → `ready`（不是 `installable`/`cli_installable`） | 真机 |
| AC-2.4 | 新建会话选 Claude Code → 「开始对话」不再报「未找到程序」 | 真机（端到端发一条消息拿回复） |
| AC-2.5 | 中文用户名路径下以上全部成立（`C:\Users\李前辉\…`） | 真机（本机天然条件） |
| AC-2.6 | 源标签（「找到于 …」）不再恒显示 `ProcessPath` | 真机 |

### 4.3 CLI 安装链（G3）

| # | 验收项 | 判定方式 |
|---|---|---|
| AC-3.1 | Windows 上 `Script` 候选被跳过，不出现「缺少 sh/bash」类错误 | cargo（候选选择纯函数）+ 真机（日志） |
| AC-3.2 | Windows 的 Claude Code 候选构造指向 `https://claude.ai/install.cmd`，且 URL 与官方文档一致 | cargo（候选选择的纯函数）+ 代码走查 |
| AC-3.2b | **（已知无法端到端验证）** 在一台无 Claude Code 的 Windows 上点「一键安装」→ 装出可执行 `claude` | **不做**：目标机访问 `claude.ai` 被区域拦截，脚本内容不可得。见 §3.3 已知限制 |
| AC-3.3 | OMP 一键安装：装完后 `find_program("omp")` 命中，四态转 `ready`（现状：装完仍报「未找到 Oh My Pi 命令」） | 真机（对比现状日志） |
| AC-3.4 | `cli_install` 子进程不再注入 `HOME=""`（无 HOME 时不覆盖该变量） | cargo（env 构造断言） |
| AC-3.5 | POSIX 上 Claude Code / OpenCode 的 `Script` 安装链行为逐字不变（`install.sh` / `opencode.ai/install` + `--no-modify-path`） | cargo + macOS 本机冒烟 |

### 4.3b OMP 默认模型写入链（跨平台既有 bug）

| # | 验收项 | 判定方式 |
|---|---|---|
| AC-3b.1 | 切 OMP 模型后，`~/.omp/agent/config.yml` 的 `modelRoles.default` 变为新值 | macOS 本机 + Windows 真机（`omp config get`） |
| AC-3b.2 | **不丢其它角色**：`config.yml` 原有的 `plan`/`smol`/`vision` 等键在写入后仍在 | cargo（纯函数：合并语义）+ 真机（构造多角色 fixture） |
| AC-3b.3 | 写入前 `get` 失败（`omp` 不在 PATH / 未装 OMP）→ 跳过联动、`log::warn!`，不阻塞模型写回 | cargo（注入失败桩） |
| AC-3b.4 | `omp` 不在 PATH 时不再尝试 `sqlite3`（全仓 `Command::new("sqlite3")` 归零） | `grep` 走查 + cargo |
| AC-3b.5 | 测试不再依赖外部 `sqlite3`（Windows 上可跑） | cargo（Windows 真机跑该测试） |

### 4.4 内嵌 bun 与 OMP 运行（G3）

| # | 验收项 | 判定方式 |
|---|---|---|
| AC-4.1 | `runtime-versions.json` 的 `bun` = `1.3.14`，四 target sha256 与官方 `SHASUMS256.txt` 一致 | 代码走查 + `node scripts/prepare-runtime.mjs --target x86_64-pc-windows-msvc` 成功 |
| AC-4.2 | 内嵌 bun 1.3.14 跑 `omp/dist/cli.js --version` → exit 0，输出 `omp/18.1.19` | 真机（对照实验，已预先验证见 §1.3） |
| AC-4.3 | 内嵌 bun 所在目录在注入 PATH 中；`omp.exe` 仅凭应用注入的 PATH 即可运行 `--version` | 真机 |
| AC-4.4 | 端到端：Windows 上新建 OMP 会话 → 握手成功 → 发消息拿到回复 | 真机 |
| AC-4.5 | macOS 内嵌 bun 1.3.14 上 claude/pi/codex 三桥正常（版本升级不回归桥的运行） | cargo + macOS 本机冒烟 |

### 4.5 终端（G2）

| # | 验收项 | 判定方式 |
|---|---|---|
| AC-5.1 | Windows 打开终端 tab → 出现可用 shell 提示符（默认 `cmd.exe`） | 真机（截图 + 输入 `echo ok`） |
| AC-5.2 | 关闭终端 tab → 对应 shell 进程消失（`Get-Process` 计数归零） | 真机 |
| AC-5.3 | 退出应用 → 所有终端子进程消失，无 `cmd.exe` 残留 | 真机 |
| AC-5.4 | POSIX 终端默认 shell / `-l` 参数 / `kill(-pgid)` 行为逐字不变 | cargo + macOS 本机 |

### 4.6 平台卫生

| # | 验收项 | 判定方式 |
|---|---|---|
| AC-6.1 | Windows release 版下，查分支 / 装桥 / 装 CLI / 运行时诊断**均不闪控制台窗口** | 真机（目视 + 逐动作录像/截图） |
| AC-6.2 | Windows 编译期无 `cfg` 遗漏：`cargo check --target x86_64-pc-windows-msvc` 通过 | 本机交叉 check（需装 target，见 §7） |
| AC-6.3 | Windows 上 `cargo test` 全绿（§8 列出的 9 处 Unix-only 测试已按平台门控或改写） | 真机 cargo |
| AC-6.4 | 前端 vitest 全绿；`normPath` / `fileRef` 的 Windows 用例新增且失败可复现 | vitest |
| AC-6.5 | macOS / Linux `cargo test` + `pnpm test` 全绿（G4） | 本机 |

---

## 5. 实施顺序（每一步可独立验证）

1. **`env_path.rs` 跨平台化 + 单测**（AC-1.x, AC-2.6）——单点改动，其他全链自动受益。
2. **`connector.rs` HOME 注入修正 + `CliSpec.windows` 候选分叉**（AC-3.1~3.5）。
3. **`runtime-versions.json` → 1.4.0 + 内嵌 bun 进 PATH**（AC-4.1~4.3）。
4. **OMP 默认模型改走 `omp config set`**（AC-3b.1~3b.5）——**与 Windows 无关的既有 bug，
   先做先受益**（macOS 上该功能当前是空转的）。
5. **`terminal.rs` 默认 cmd + `taskkill /T` 替代 `kill_unix`**（AC-5.x）。
6. **`CREATE_NO_WINDOW` 统一包装**（AC-6.1）。
7. **次级缺陷**（§3.8 表内除 OMP 外的项 + AC-6.4）。
8. **真机端到端**（AC-2.x, AC-3.3, AC-3b.1, AC-4.4, AC-5.1~5.3）。
9. **跨平台回归**（AC-1.8, 3.5, 5.4, 6.5）。

---

## 6. 风险与已知限制

| 风险 | 说明 | 缓解 |
|---|---|---|
| 中文用户名路径 | 本机 `C:\Users\李前辉` 已是多编码垃圾现场（§1.4） | 全部走 `PathBuf`/`OsStr`，**绝不把路径转 `String` 再比较**；AC-2.5 专门覆盖 |
| `omp` 装完即用依赖内嵌 bun | 若用户 PATH 上有更旧 bun 抢先命中，仍会失败 | §3.6 把内嵌 bun 目录放 PATH **首部**；AC-4.3 验证 |
| 内嵌 bun 版本升级波及 macOS/Linux | 四平台共用一份清单 | AC-4.5 三桥冒烟；本质是 bun 小版本升级，风险低但不为零 |
| `claude.ai` 在本机被区域拦截 | **Claude Code 安装链无法在目标机端到端验证**（官方排障文档记载该现象即区域不支持） | AC-3.2 只验证候选构造与 URL 正确性；AC-3.2b 显式标为「不做」，不谎报通过 |
| OpenCode 未安装 | XDG → `%APPDATA%` 的落点改动无实测 | §3.8 标注待验证；不写未验证的猜测定论 |
| OpenCode Windows shim 已知损坏 | 社区反馈 `opencode-ai` 的 npm shim 在 Windows 上调 `/bin/sh.exe` 失败 | 属上游问题；本期只保证「能装上并找到程序」，运行故障记入已知限制 |
| OMP 写 config.yml 的并发 | `omp config set` 自带 `config.yml.lock`，但应用直接写 `models.yml` 时无锁 | `models.yml` 与 `config.yml` 是不同文件、不同用途，暂无冲突；若后续合并写入需重新评估 |
| CI 不跑测试 | `.github/workflows/release.yml` 只打包，无 `cargo test`/`vitest` step | 用户已定：**不加 CI 腿**。AC-6.3 靠 Windows 真机手动跑，风险由人工承担 |

---

## 7. 决策记录（原「待确认」均已拍板）

| # | 问题 | 决定（2026-09-13，用户） |
|---|---|---|
| Q1 | Windows 的 CLI 安装源 | **不引入 npm 新模式，保持既有设计对称**：Claude Code 按平台分叉脚本（`install.sh` / `install.cmd`）；OpenCode 实测无 Windows 脚本，Windows 走 npm `opencode-ai`；Codex/OMP/Pi 本就走 npm，不动。详见 §3.3 |
| Q2 | 内嵌 bun 版本 | **1.4.0**（已在本机与他人环境验证；目标机实测 `omp cli.js` / `omp.exe` / `omp acp` 全通） |
| Q3 | Windows 终端默认 shell | **`cmd.exe`**（`%COMSPEC%`），逐级回退不做 |
| Q4 | `sqlite3` 外部依赖 | **改走 `omp config set`**——调研中发现它在所有平台上都已失效（不止 Windows），见 §3.9 |
| Q5 | Windows 是否加入 CI 测试 | **不加**。Windows 真机手动验证承担 AC-6.3；`release.yml` 维持只打包 |

---

## 8. 附录 A：真机实测命令与输出

所有命令经 `ssh hui@10.0.0.8` 执行；PowerShell 脚本以 UTF-16LE base64（`-EncodedCommand`）
投递以绕开 SSH 管道编码问题。以下为关键结论的原始证据。

### A.1 环境基线

```
OS        Microsoft Windows 11 家庭中文版   10.0.22631  Arch=AMD64
WebView2  152.0.4191.66
应用      D:\ainone-ui\ainone-ui.exe   v0.3.2（2026-09-12 15:40）
账户      hui（管理员，SSH 用）/ 李前辉（实际使用者，中文名）
PATHEXT   .COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC;.CPL
COMSPEC   C:\WINDOWS\system32\cmd.exe
SHELL     c:\windows\system32\cmd.exe
HOME      （GUI/WMI 启动的进程不存在；SSH 会话里是 cmd.exe 自己设的）
```

### A.2 R2 的决定性证据（GUI 进程无 `HOME`）

用 `Win32_Process.Create`（等价 GUI/服务启动的环境构造路径）起 `cmd /c set`：

```
ReturnValue=0 ProcessId=275640
**HOME 不存在** ← GUI/服务路径启动的进程没有 HOME
变量总数 = 58
  ComSpec=C:\WINDOWS\system32\cmd.exe
  PATHEXT=.COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC
  USERPROFILE=C:\Users\hui
```

对照：注册表 `HKEY_USERS\...\Environment` 里 `HOME` **不存在**（李前辉与 hui 账户均无）；
HKLM 系统环境里 `HOME` 也为空。SSH 会话里看到的 `HOME=C:\Users\hui` 是 `cmd.exe`+OpenSSH
的组合产物，**不代表 GUI 启动场景**。

### A.3 R1/R3 的决定性证据（PATH 切分与 PATHEXT）

```
# R3：应用式 ':' 切分后逐段 Test-Path
存活目录数 = 1   （原 PATH 段数 = 32）      ← 只剩 C:\
broken PATH 长度 = 25

# R1：原生 CreateProcessW（Win32 API，Rust Command::new 的等价语义）
FAIL  app=[npm]        err=2 (ERROR_FILE_NOT_FOUND)
FAIL  app=[npm.cmd]    err=2
OK    app=[C:\Program Files\nodejs\npm.cmd]   pid=266208    ← 绝对路径 + 带后缀才成
OK    app=[C:\Program Files\nodejs\node.exe]  pid=298688
```

结论：**Windows 的 `CreateProcess` 不做 PATHEXT 展开**（只补 `.exe`），
所以 `find_program` 必须自己补后缀，且补到的**绝对路径**可以直接 spawn。
另实测：`.NET Process.Start` 用绝对路径 `npm.cmd` 起进程**能正确回传 stdout**
（`npm --version` → `11.9.0`），故「绝对路径 + `.cmd`」是可行的 spawn 形态。

### A.4 bun 1.4.0 对照实验（§1.3 / §3.5）

官方 `bun-v1.4.0/SHASUMS256.txt`：

```
c669e97f6164e1c96e0701748db98dfa77492908cbd8394c7557134a735de381  bun-darwin-aarch64.zip
1d0211b8f1dc991182344687ad15e72ee86f154845a5f7fa477994cd341dd9b0  bun-darwin-x64.zip
2d03fb5fb83ac8b567aca0a281b2ce1a1a19d488f56c2968d88c3f25e92fe452  bun-linux-x64.zip
e6f093d39da486b20262ca8cdd5ed6a9e8bc9c2f275b78e6d3a0c5b28cc95901  bun-windows-x64.zip
```

Windows 那份经**实际下载校验**（`shasum -a 256` 得到同值），非仅抄录。目标机实测：

```
bun 1.4.0 --version                                  => 1.4.0
bun 1.4.0 跑 omp dist/cli.js --version               => exit=0  omp/18.1.19
omp.exe --version（PATH 上有 bun 1.4.0）              => exit=0  omp/18.1.19
omp.exe acp                                          => 存活（PID 持续 > 8s）
```

对照（bun 1.3.4，即当前内嵌版本）：`omp cli.js --version` → `exit=1`，
`SyntaxError: Unexpected identifier 'u'`（`cli.js:163`）。OMP 声明 `engines.bun = ">=1.3.14"`。

### A.5 原生 `CreateProcessW` 语义（§3.3 依赖此结论）

用 Win32 API 直接调用（`STARTUPINFO` 结构大小校验为 104 字节，排除 P/Invoke 自身问题）：

```
FAIL  app=null                        err=3  (ERROR_PATH_NOT_FOUND)
FAIL  app=npm                         err=2  (ERROR_FILE_NOT_FOUND)
FAIL  app=npm.cmd                     err=2
OK    app=C:\Program Files\nodejs\npm.cmd   pid=266208
OK    app=C:\Program Files\nodejs\node.exe  pid=298688
OK    app=C:\Program Files\Git\cmd\git.exe  pid=283812
```

结论：**`CreateProcess` 不做 PATHEXT 展开**（只补 `.exe`），但**绝对路径 + `.cmd` 可以执行**。
另实测 `.NET Process.Start` 用绝对路径 `npm.cmd` 起进程能正确回传 stdout（`npm --version` → `11.9.0`）。

### A.6 OMP 配置机制实测（§3.9）

**隔离 HOME 对照实验（macOS）**：

| 场景 | `omp config get modelRoles` |
|---|---|
| 只有 `agent.db`（`settings.modelRoles` = `LEGACY-FROM-DB`），无 `config.yml` | `{"default":"LEGACY-FROM-DB"}`，且 omp **自动生成** `config.yml` 内容同值 |
| 上一步后 `omp config set modelRoles '{"default":"FROM-CONFIG-YML"}'` | `{"default":"FROM-CONFIG-YML"}`；**`agent.db` 仍是 `LEGACY-FROM-DB`（未被更新）** |
| 删掉 `config.yml`，用 `sqlite3` 改 db 为 `WRITTEN-BY-SQLITE` | 读得 `WRITTEN-BY-SQLITE`，并再次生成 `config.yml` |

**点号路径不通（实测）**：
```
$ omp config set modelRoles.default "ainone/X"
Unknown setting: modelRoles.default
```
整条 record 写回则成功：
```
$ omp config set modelRoles '{"default":"ainone/X"}'
✔ Set modelRoles = {"default":"ainone/X"}
```

**Windows 真机实测**（隔离 `USERPROFILE`）：
```
config set => exit=0 out=[✔ Set modelRoles = {"default":"ainone/PROBE-WIN"}]
config get => exit=0 out=[{"default":"ainone/PROBE-WIN"}]
生成的 %USERPROFILE%\.omp\agent\config.yml:
    modelRoles:
      default: ainone/PROBE-WIN
```

**本机（macOS）现状证据**——db 与 yml 不一致，且 db 更晚被写：
```
agent.db   settings.modelRoles = {"default":"ainone/glm-5.3"}   updated_at 2026-09-12T07:26:52Z
config.yml modelRoles.default  = ainone/deepseek/deepseek-v4.1-flash   文件时间 2026-09-11 21:25
omp config get modelRoles      → {"default":"ainone/deepseek/deepseek-v4.1-flash"}
```
（写入本机前已备份 `~/.omp/agent/config.yml`，探测后已复原并逐字节 diff 一致。）

### A.7 npm 官方包核实（Windows 可用性）

```
@anthropic-ai/claude-code          2.1.270  bin={"claude":"bin/claude.exe"}
opencode-ai                        1.18.30  bin={"opencode":"bin/opencode.exe"}  os=["darwin","linux","win32"]
@openai/codex                      0.154.0  bin={"codex":"bin/codex.js"}
@oh-my-pi/pi-coding-agent          18.1.19  bin={"omp":"dist/cli.js"}  engines={"bun":">=1.3.14"}
@mariozechner/pi-coding-agent      0.73.1   bin={"pi":"dist/cli.js"}   engines={"node":">=20.6.0"}
@agentclientprotocol/claude-agent-acp 0.76.0  bin={"claude-agent-acp":"dist/index.js"}
```

### A.8 第二台真机（r7000p，Windows 10）加测：暴露并修掉一个误命中缺陷

> 首台机器（Windows 11 / 中文用户名 / 用户 `李前辉`）失联后，验证改在
> `zhubaoduo@r7000p`（10.0.0.3 / Windows 10 家庭中文版 19045 / x64 / 全 ASCII 用户名）进行。

环境差异（说明「一台通过」不等于「普遍可用」）：

| 维度 | 首台（Win11） | 本台（Win10） |
|---|---|---|
| 用户名 | 中文 `李前辉` | 全 ASCII `zhubaoduo` |
| Claude Code | native installer → `%USERPROFILE%\.local\bin\claude.exe` | **npm 全局** → `D:\Develop\node\claude.cmd` |
| node | `C:\Program Files\nodejs` | **nvm4w**：`NVM_SYMLINK=C:\nvm4w\nodejs` → `D:\Develop\nvm\v20.19.6` |
| npm 全局 | `%APPDATA%\npm` | `D:\Develop\node`（**不在标准位置**） |
| git | `C:\Program Files\Git\cmd` | `D:\Develop\Development Tool\Git\cmd`（**含空格**） |
| bun / omp / opencode / pi / sqlite3 | omp 有 | **全无** |
| 应用是否已装 | 已装 | **未装**（需先构建/安装才能做端到端） |
| Rust 工具链 | 无 | 无 |

**新发现（P46 实施期暴露）**：`C:\Windows\system32\npm` 是个 **0 字节的普通文件**
（`Attributes=Archive`、无重解析点、`Target` 为空、读出 0 字节）。它排在进程 PATH 的
第 8 位，而真正可用的 `C:\nvm4w\nodejs\npm.cmd` 在第 34 位。

实证：`CreateProcess` 跑它会失败——「指定的可执行文件不是此操作系统平台的有效应用程序」；
对照 `C:\nvm4w\nodejs\npm.cmd --version` → `10.8.2`。

用真实 PATH 模拟 `find_program` 的对照结果（同一份数据，两种算法）：

| 程序 | 实施前（原名优先 + `is_file()`） | 实施后（后缀优先 + 拒空文件） |
|---|---|---|
| `npm` | `C:\Windows\system32\npm`（**0 B，不可执行**） | `C:\nvm4w\nodejs\npm.cmd`（538 B） |
| `node` | **`<not found>`** | `C:\nvm4w\nodejs\node.exe` |
| `claude` | `D:\Develop\node\claude`（433 B，bash 脚本，CreateProcess 跑不了） | `D:\Develop\node\claude.cmd` |
| `codex` | — | `D:\Develop\node\codex.cmd` |
| `git` | — | `D:\Develop\Development Tool\Git\cmd\git.exe`（含空格路径 OK） |
| `curl` | — | `C:\Windows\system32\curl.exe` |

即实施前的行为不是「找不到」，而是**找到了错的文件**——比找不到更难排查
（表现为「npm 明明在，用它装什么都失败」）。两处修正：

1. **`is_executable` 要文件非空**（纯函数 `executable_from_meta`，可跨平台单测）：
   0 字节文件在任何平台上都不可能是可执行的；用「非空」而非「后缀白名单」，
   是为了不误杀无扩展名的可执行。
2. **Windows 上后缀候选排在原名之前**（`suffix_order_from`）：按 Windows 约定可执行几乎
   总带后缀，无扩展名者作为最后兜底。POSIX 仍只有原名一项，与改动前逐字相同。

**HOME 缺失在本机再次确认**：`Win32_Process.Create`（等价 GUI/服务启动的环境构造路径）
起的进程 `HOME` 不存在，只有 `USERPROFILE`（变量总数 79）。与首台结论一致——
R2 的 `USERPROFILE` 回退是必需的，不是某台机器的特例。

#### A.8.1 真机跑**真实 Rust 逻辑**（不止模拟）

PowerShell 模拟只能验证算法思路，验不了类型/借用/`cfg` 分支。为此把 `env_path.rs` 里
与平台相关的实现**逐字复制**成一个独立 `main.rs`，用交叉编译产出 Windows 原生 exe
（本机 `brew install mingw-w64` + `rustc --target x86_64-pc-windows-gnu`，`-O` 后 5.1MB），
上传到机器乙直接运行：

```
== 环境 ==
path_sep     = ';'
home()       = Some("C:\\Users\\zhubaoduo")      ← USERPROFILE 回退生效
suffix 顺序  = [".com",".exe",".bat",".cmd",...,""]  ← 后缀在前，空串垫底

== find_program（真实逻辑 × 真实 PATH）==
  npm      => C:\nvm4w\nodejs\npm.cmd  (size=538)
  node     => C:\nvm4w\nodejs\node.exe (size=71175376)
  claude   => D:\Develop\node\claude.cmd (size=347)
  codex    => D:\Develop\node\codex.cmd (size=341)
  git      => D:\Develop\Development Tool\Git\cmd\git.exe (size=46472)
  curl     => C:\Windows\system32\curl.exe (size=711736)

== 0 字节诱饵是否被拒 ==
  诱饵存在 = true   被 is_executable 接受 = false     ← 关键：诱饵被拒

== 显式路径判据 ==
  C:\x\claude.exe             explicit=true
  D:\Develop\node\claude.cmd  explicit=true
  cmd.exe / npm               explicit=false
```

即：真实实现绕过了诱饵、命中真 npm，`node`/`claude`/`codex`/`git`（含空格路径）全部正确，
且 `enhanced_path` 用 `;` 拼接、无换行污染。**这是本方案在 Windows 上的最强证据**——
跑的是产品代码本体，不是等价物。

> 复现方式：`rustc --edition 2021 --target x86_64-pc-windows-gnu -O -o envtest.exe envtest.rs`。
> 注意该 exe 是**临时验证物**，验证完即删（不属于仓库产物）。


### A.10 安装链真机事故（r7000p）：卡死 15 分钟的真实成因与修复

**现象**：点「测试连接」触发自动装桥，界面无任何进度，15 分钟后报
`[cli] bun (官方源) 候选失败: 安装超时（15 分钟）`。

**排查过程（含两次自我纠错）**：

1. 先怀疑网络慢。**第一次测量是错的**——用单流 curl 测小 tarball，被启动开销
   主导，得出「npmmirror 慢 13 倍」。用真实包 + 足够窗口重测后结论相反。
2. 直接复现产品的安装命令：

   ```
   bun add --omit=optional @agentclientprotocol/claude-agent-acp@0.73.0
   → 102 packages installed [16.33s]     ← 253 MB，约 16 MB/s
   ```

   **手动 16 秒，经应用 15 分钟超时** → 卡点在应用侧，不在网络。
3. 查卡住进程：跑满 13.7 分钟、CPU 仅 1.5s（纯 I/O 等待）。杀掉后应用又试下一个
   候选，同样超时。
4. 决定性测量（冷缓存，观察 stdout/stderr 字节与 cache 增长）：

   | 时刻 | stdout | stderr | bun cache |
   |---|---|---|---|
   | 10s | 27 B | 23 B | 0.6 MB |
   | 30s | 27 B | 23 B | 7.1 MB |
   | 90s | 27 B | 23 B | 7.1 MB |
   | 180s | 27 B | 23 B | 17.8 MB |
   | 240s | 27 B | 23 B | 17.8 MB |

   即 **bun 在非 TTY 下下载期间几乎不输出**（进度条只在真实终端渲染）。

**三个真实缺陷**（都在应用侧）：

| # | 缺陷 | 后果 |
|---|---|---|
| 1 | `Channel::send` 在读取循环里同步调用 | 前端未及时消费时读循环停摆 → 子进程管道写满 → **写端挂起，安装死锁**（Windows 管道缓冲仅 4~64KB） |
| 2 | 按 `\n` 逐行读（`lines()`） | bun 用 `\r` 原地刷新进度 → 等不到换行 → **UI 全程空白**，无法分辨「在下」还是「卡死」 |
| 3 | 「总时长 15 分钟」超时 | 真卡住也要干等 15 分钟；且候选链里重复项让它白重试一次 |

**修复**：

- **非阻塞投递**：有界队列（64）+ `try_send`，队列满即丢进度（进度可丢，安装不可停），
  读循环永不等待；转发放到独立 task。
- **按 `\r` 与 `\n` 双分隔读取**（新增 `pump_lines`）。
- **加 `--verbose`**：这是让看门狗可靠的前提——bun 默认静默，verbose 后
  **每个 HTTP 请求都有输出**。实测一次桥装从 0 段输出变成 12334 段
  （过滤噪声后 4439 段进 UI）。
- **噪声过滤**（`is_verbose_noise`）：verbose 会打整段 HTTP 头。实测其格式规整——
  **噪声必缩进、实质必顶格**，据此过滤（比对固定前缀表更耐受上游微调）。
  被过滤的行**仍计入心跳**（下载期正是靠它证明在推进）。
- **停滞看门狗取代总时长超时**：连续 **15 分钟**无输出即判停滞并终止。
  与改动前的总超时同量级，但语义更准——它衡量**静默时长**而非总时长，
  慢速下载只要还在输出就一直在推进、不会被中止。
  阈值按实测定：最慢一例（`@anthropic-ai/claude-agent-sdk` 4.8MB 在 npmmirror 上
  22 KB/s）约 218 秒，余量充足；用户网络更慢也不会误杀。
  另设 2 小时硬上限兜底「持续有输出但永不结束」——定得远大于停滞阈值，
  确保它不会成为慢速下载的瓶颈（当前无取消按钮，故不能完全无界）。
- **前端尾迹**：抽 `appendInstallTail` 纯函数，保留行数 3 → 8，并**每行打 HH:MM:SS**。
  卡住时最后一条的时间戳一眼可见（「3 分钟没动」是用户能直接读出的信号）。

**源策略（用户要求：不受用户配置影响）**：

现状 `bun` 会读 `~/.npmrc`，用户机器上写着 `registry=https://registry.npmmirror.com/`，
于是候选链里**号称「官方源」的那一档实际连的是镜像**——名不副实。
对照实验（隔离 HOME）：`.npmrc` 指向不存在的源时 `bun add` 直接 `DNSResolveFailed`。

改为**两档都显式带 `--registry`**：npmmirror 优先 → npmjs 回退。行为不再受用户配置影响。

**但「哪个源更快」因包而异**，实测同一台机器：

| 包 | npmmirror | npmjs |
|---|---|---|
| `@agentclientprotocol/claude-agent-acp` 0.73.0 | 334 KB/s | 89 KB/s |
| `@anthropic-ai/claude-agent-sdk` 0.3.257（4.8MB） | 22 KB/s | 329 KB/s |

所以钉死单一源并无「一直最快」的选项；采用「镜像优先 + 官方回退」，
配合停滞看门狗，某档真卡住时 15 分钟内自动切下一档。

**未做**：取消按钮。看门狗让「真卡住」能在 15 分钟内失败并切档，取消的边际价值下降；
实现取消需要后端持有 Child 句柄 + 新命令 + 并发生命周期处理，属独立功能，
未在本次一并实现（如实记录，不假装做了）。

### A.9 崩溃取证（证伪「应用崩溃」，首台机器）

```
Application Error / WER（近 3 天）：仅 ACE-Helper.exe（第三方），无 ainone-ui.exe
EBWebView\Crashpad\reports：空
应用 60s 稳定性实测：存活（手动 kill 收尾）
应用日志止于 17:28:03，无 panic、无 ERROR 级记录
```

## 9. 附录 B：Windows 上必失败的既有测试（AC-6.3 的清单）

| 位置 | 原因 |
|---|---|
| `env_path.rs:411-415` | `find_program("/bin/sh")` |
| `env_path.rs:419-426` | 断言存在 `/usr/local/bin` 或 `/opt/homebrew/bin` |
| `env_path.rs:437-443` | 断言 `enhanced_path()` 非空且含 `:` |
| `gitmeta.rs:49-54` | 用 `"/tmp"` 当真实目录并期望 `Ok("main")` |
| `embedded_runtime.rs:434-440` | 期望 `.../bun`，Windows 得 `bun.exe` |
| `harness_meta.rs:951-985` | `.expect("sqlite3 可用")` |
| `connector.rs:858` / `:876` | 断言 `entry` 含 `node_modules/pi-acp/dist/index.js`（`\` 分隔） |
| `adapters.rs:687-712` | `real_machine_tests` 断言本机 claude/codex/omp 均 Api，无 `#[ignore]`、无平台门控 |

> 当前 CI **不跑测试**（`release.yml` 只做构建），故这些是「埋着的地雷」；
> 本地 `pnpm test:all` 在 Windows 上会立即暴露。
