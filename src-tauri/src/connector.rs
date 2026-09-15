// ACP 桥接器懒安装（DeepChat 式，用户选定方案）：
//
// 桥（ACP ↔ 各家 CLI 的转接头，纯 JS npm 包）不打进安装包（安装包体积红线：
// 当前 DMG ~9.3M，claude+pi 两桥合并去重 63M/压缩包 8M，实测否决内嵌）。
// 首次使用（点「开始对话」或设置页「测试连接」）时自动
// `bun add --omit=optional <pkg>@<pin>` 到 appConfigDir/acp-connector/<program>/，
// harness 本体 CLI 用用户已装的（经 spec.cli_env 注入绝对路径，见 agent.rs）。
//
// --omit=optional 对三个桥都必要：claude 桥省去 SDK 平台二进制（245M→53M），
// codex 桥省去捆绑的 @openai/codex 平台子包（296M→17M），pi 桥无 optional 无害。
//
// 解析优先级：用户 PATH 自装的桥 > 应用管理的桥。
// 安装运行时：bun 优先，失败回退 npm（两者实测各有快慢场合）。

use serde::Serialize;
use std::path::{Path, PathBuf};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};

/// 一条懒装桥的登记项。新增桥 = 在 BRIDGES 加一行。
#[derive(Debug, Clone, Copy)]
pub struct BridgeSpec {
    /// 适配器 program 名（find_program / adapter_status 用它检索）
    pub program: &'static str,
    /// npm 包名
    pub pkg: &'static str,
    /// 版本 pin（应用升级时同步改，marker 失配自动重装）
    pub version: &'static str,
    /// 桥依赖的 harness 本体 CLI 程序名（决定 installable 判据 + 注入路径）
    pub cli_program: &'static str,
    /// 本体绝对路径注入的 env 名（各桥官方覆盖点；None = 桥自己走 PATH）
    pub cli_env: Option<&'static str>,
    /// 老布局兼容（v0.7.0 期 claude 桥装平铺在 acp-connector/ 根）
    pub legacy_flat: bool,
}

pub const BRIDGES: &[BridgeSpec] = &[
    BridgeSpec {
        program: "claude-agent-acp",
        pkg: "@agentclientprotocol/claude-agent-acp",
        version: "0.73.0",
        cli_program: "claude",
        cli_env: Some("CLAUDE_CODE_EXECUTABLE"), // acp-agent.js claudeCliPath() 官方覆盖点
        legacy_flat: true,
    },
    BridgeSpec {
        program: "pi-acp",
        pkg: "pi-acp",
        version: "0.0.33",
        cli_program: "pi",
        cli_env: Some("PI_ACP_PI_COMMAND"), // dist/index.js 的 pi 命令覆盖点
        legacy_flat: false,
    },
    // codex 接入（懒装家族第三席）：@agentclientprotocol/codex-acp@1.10.0 已实测
    // --omit=optional 后 17M/19 包 + CODEX_PATH 指向用户 codex 握手通过；
    // spawn 侧 bridge_env_inject 的 codex-acp 分支（AINONE_CODEX_API_KEY 注入）随本表生效。
    BridgeSpec {
        program: "codex-acp",
        pkg: "@agentclientprotocol/codex-acp",
        version: "1.10.0",
        cli_program: "codex",
        cli_env: Some("CODEX_PATH"),
        legacy_flat: false,
    },
];

/// 按适配器 program 名查桥登记（非懒装程序返回 None → 走普通 PATH 语义）。
pub fn bridge_spec(program: &str) -> Option<&'static BridgeSpec> {
    BRIDGES.iter().find(|s| s.program == program)
}

// ---------------------------------------------------------------------------
// CLI 一键安装（P29 任务一）：与桥安装解耦的两层补齐中的第一层。
// 装的是 harness 本体 CLI，全部免 sudo 用户级落点；装完由 find_program 真值
// 验证（CLI 无版本 marker）。失败不清理任何东西——CLI 装到系统用户目录，
// 保留已装部分，下次打开按真实状态判定，断点续补。
// ---------------------------------------------------------------------------

/// CLI 安装候选的类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliCandidateKind {
    /// 官方安装脚本：下载到临时文件 → 执行该文件（两步 argv，不跑 shell 管道）。
    ///
    /// 执行器按平台分叉（见 `run_cli_candidate`）：
    ///   - POSIX：`sh <tmp>`，URL 指向 `.sh`
    ///   - Windows：直接执行 `<tmp>`，URL 指向 `.cmd`
    ///
    /// 用 `.cmd` 而不是 `.ps1` 是刻意的：它与「下载到临时文件 → 执行」这个既有形状
    /// 完全同构，**不需要 PowerShell 的任何参数**（`-ExecutionPolicy Bypass`、`-File`
    /// 必须最后、5.1/7 首参语义差异一概绕开），也回避了一行式 `irm|iex` 无法传参的问题。
    /// 实测 `CreateProcess` 能用绝对路径执行 `.cmd`，而裸名（无后缀）不行。
    Script { url: &'static str },
    /// 包管理器全局安装（bun 优先 npm 回退，与桥安装同回退序）
    Package { runtime: Runtime, pkg: &'static str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runtime {
    Bun,
    Npm,
}

impl Runtime {
    fn program(self) -> &'static str {
        match self {
            Runtime::Bun => "bun",
            Runtime::Npm => "npm",
        }
    }
}

impl CliCandidateKind {
    /// 测试与文案用：Package 的包名（Script 无包名，返回 url）。
    #[allow(dead_code)] // P31 后 CLI pin 路线放弃，保留供未来诊断文案用
    pub fn pkg_name(&self) -> &'static str {
        match self {
            CliCandidateKind::Script { url } => url,
            CliCandidateKind::Package { pkg, .. } => pkg,
        }
    }
}

/// 一条 CLI 安装登记项。新增 harness 的 CLI 安装 = 在 CLI_INSTALLERS 加一行。
#[derive(Debug, Clone, Copy)]
pub struct CliSpec {
    /// find_program 检索名（装完验证用）
    pub program: &'static str,
    /// 错误/文案用显示名
    pub display: &'static str,
    /// 有序候选链：先脚本后包管理器（脚本无 node/bun 依赖）
    pub candidates: &'static [CliCandidateKind],
    /// Windows 专用的候选链；`&[]` = 直接用 `candidates`（三平台一致）。
    ///
    /// 只在「该工具在 Windows 上确实没有对称安装途径」时才填。当前只有两处：
    ///   - claude：官方给了 install.sh / install.ps1 / install.cmd 三份**对称**脚本，
    ///     故这里只换 URL、结构与 POSIX 一致
    ///   - opencode：`install.ps1` / `install.cmd` 实测均 404，其 POSIX 脚本的
    ///     Windows 分支本身也是坏的（按无后缀的 `opencode` 做 mv+chmod，
    ///     而 zip 里只有 `opencode.exe`）。官方文档对原生 Windows 只列
    ///     choco / scoop / npm / mise / docker，故 Windows 走 npm 包 `opencode-ai`。
    /// 其余工具（codex/omp/pi）本就走 `Package(bun→npm)`，跨平台一致，留空。
    pub windows: &'static [CliCandidateKind],
}

impl CliSpec {
    /// 当前平台的候选链（Windows 有专用链则用之，否则回落 `candidates`）。
    pub fn candidates_for(&self, windows: bool) -> &'static [CliCandidateKind] {
        if windows && !self.windows.is_empty() {
            self.windows
        } else {
            self.candidates
        }
    }
}

pub const CLI_INSTALLERS: &[CliSpec] = &[
    CliSpec {
        program: "claude",
        display: "Claude Code",
        candidates: &[CliCandidateKind::Script {
            url: "https://claude.ai/install.sh",
        }],
        // 官方 Native Install 同一张表里的 Windows 对应物（docs: code.claude.com/docs/en/setup）
        windows: &[CliCandidateKind::Script {
            url: "https://claude.ai/install.cmd",
        }],
    },
    CliSpec {
        program: "opencode",
        display: "OpenCode",
        candidates: &[CliCandidateKind::Script {
            url: "https://opencode.ai/install",
        }],
        // 无 Windows 脚本（实测 404）→ 走官方 npm 包（官方文档 Windows 节所列途径之一）
        windows: &[
            CliCandidateKind::Package { runtime: Runtime::Bun, pkg: "opencode-ai" },
            CliCandidateKind::Package { runtime: Runtime::Npm, pkg: "opencode-ai" },
        ],
    },
    CliSpec {
        program: "codex",
        display: "Codex",
        candidates: &[
            CliCandidateKind::Package { runtime: Runtime::Bun, pkg: "@openai/codex" },
            CliCandidateKind::Package { runtime: Runtime::Npm, pkg: "@openai/codex" },
        ],
        windows: &[],
    },
    CliSpec {
        program: "omp",
        display: "Oh My Pi",
        candidates: &[
            CliCandidateKind::Package { runtime: Runtime::Bun, pkg: "@oh-my-pi/pi-coding-agent" },
            CliCandidateKind::Package { runtime: Runtime::Npm, pkg: "@oh-my-pi/pi-coding-agent" },
        ],
        windows: &[],
    },
    CliSpec {
        program: "pi",
        display: "Pi",
        candidates: &[
            CliCandidateKind::Package { runtime: Runtime::Bun, pkg: "@mariozechner/pi-coding-agent" },
            CliCandidateKind::Package { runtime: Runtime::Npm, pkg: "@mariozechner/pi-coding-agent" },
        ],
        windows: &[],
    },
];

pub fn cli_spec(program: &str) -> Option<&'static CliSpec> {
    CLI_INSTALLERS.iter().find(|s| s.program == program)
}

/// 纯函数：从 `<cli> --version` 的输出里解析版本号。
///
/// 各家 CLI 的输出形态不一（`2.1.272 (Claude Code)` / `0.117.0` / 带前导日志行），
/// 故取**首个** `数字.数字[.数字…]` 序列，不做整行匹配。解析不出返回 None——
/// 调用方据此判「版本未知」，宁可沉默也不误报警告。
pub fn parse_version_numbers(raw: &str) -> Option<Vec<u64>> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        // 找到数字起点后，一路吃 数字/点，取其中最长的一段合法版本串
        let start = i;
        let mut j = i;
        while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b'.') {
            j += 1;
        }
        let seg = &raw[start..j];
        // 必须是 `数字(.数字)+` 形态：单个裸数字（如日志里的 "2 秒"）不算版本
        let parts: Vec<&str> = seg.split('.').collect();
        if parts.len() >= 2 && parts.iter().all(|p| !p.is_empty()) {
            if let Some(nums) = parts
                .iter()
                .map(|p| p.parse::<u64>().ok())
                .collect::<Option<Vec<u64>>>()
            {
                return Some(nums);
            }
        }
        i = j.max(i + 1);
    }
    None
}

/// 纯函数：逐段比较版本号，`a < b` 为真。
/// 缺位补 0（`[2,1]` 与 `[2,1,0]` 等价），故 `[2,1] < [2,1,193]` 成立。
pub fn version_lt(a: &[u64], b: &[u64]) -> bool {
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x < y;
        }
    }
    false
}

/// 纯函数：探针应当依次尝试的候选路径。
///
/// 为什么不能直接用 `find_program` 的命中结果跑 `--version`：
/// Windows 上 `find_program("claude")` 的主候选是**裸名**在同目录的优先命中，而
/// npm 装的裸名 `claude` 是给 MSYS/git-bash 的 **sh 脚本**——`CreateProcess` 会报
/// 「不是有效的应用程序」（真机实测）。同目录的 `claude.cmd` 才是能被 `CreateProcess`
/// 拉起的形态（实测 exit=0）。故 Windows 上按原路径 + 同目录同名后缀变体依次尝试。
///
/// 有意不改 `find_program` 自身的可执行性判定：那个返回值同时喂给桥 spawn 与
/// `cli_available` 判定，改动面远超本守卫所需。
pub fn probe_candidates(path: &Path, windows: bool) -> Vec<PathBuf> {
    let mut out = vec![path.to_path_buf()];
    if !windows {
        return out;
    }
    // 已有后缀（用户显式填了 claude.exe）就不再补，避免 claude.exe.exe
    let has_suffix = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            let e = e.to_ascii_lowercase();
            matches!(e.as_str(), "exe" | "cmd" | "bat" | "com")
        });
    if has_suffix {
        return out;
    }
    for ext in ["exe", "cmd", "bat", "com"] {
        out.push(path.with_extension(ext));
    }
    out
}

/// 候选当前是否可用（Script 恒可用；Package 需对应 runtime 在）。
/// 纯函数——runtime 可用性由调用方注入，便于单测。
pub fn candidate_available(candidate: &CliCandidateKind, bun_in: bool, npm_in: bool) -> bool {
    match candidate {
        CliCandidateKind::Script { .. } => true,
        CliCandidateKind::Package { runtime, .. } => match runtime {
            Runtime::Bun => bun_in,
            Runtime::Npm => npm_in,
        },
    }
}

/// 纯函数：CLI 是否存在可用的安装候选（四态判定中 cli_installable 的判据）。
/// Windows 传入时应按 `spec.candidates_for(true)` 判定——否则会出现「四态显示可装、
/// 点下去却走不到任何候选」的矛盾（如 opencode：POSIX 的 Script 恒可用，Windows 无脚本）。
pub fn cli_installable(spec: &CliSpec, bun_in: bool, npm_in: bool, windows: bool) -> bool {
    spec.candidates_for(windows)
        .iter()
        .any(|c| candidate_available(c, bun_in, npm_in))
}

/// opencode 官方脚本支持 --no-modify-path（不写 shell profile），兑现「不替用户改配置」。
const OPENCODE_SCRIPT_ARGS: &[&str] = &["--no-modify-path"];

/// 已安装桥的信息（spawn 时由 agent.rs 消费）
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedBridge {
    /// 桥入口 JS 的绝对路径
    pub entry: String,
    pub version: String,
}

/// 安装进度事件（Channel 推送；错误走命令返回值，不在此列）
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", content = "payload", rename_all = "camelCase")]
pub enum BridgeEvent {
    /// 安装器的一行输出（截断后），前端原样展示
    Progress(String),
    Done,
}

/// 桥安装根（acp-connector/）：新布局在其下按 program 分目录
fn bridges_root(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|e| format!("解析配置目录失败: {e}"))?
        .join("acp-connector");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建桥目录失败: {e}"))?;
    Ok(dir)
}

/// 纯函数：桥的 node_modules/<pkg> 路径（pkg 含 scope 时天然成两级目录）
pub fn pkg_dir(install_dir: &Path, pkg: &str) -> PathBuf {
    install_dir.join("node_modules").join(pkg)
}

/// 纯函数：桥入口 JS（三个桥 bin 统一指向 dist/index.js）
pub fn entry_path(install_dir: &Path, pkg: &str) -> PathBuf {
    pkg_dir(install_dir, pkg).join("dist").join("index.js")
}

fn marker_path(install_dir: &Path, version: &str) -> PathBuf {
    install_dir.join(format!("installed-{version}"))
}

fn installed_at(install_dir: &Path, pkg: &str, version: &str) -> bool {
    entry_path(install_dir, pkg).is_file() && marker_path(install_dir, version).exists()
}

/// 纯函数：在 appConfigDir 下解析已装桥（新布局 → 老平铺布局回退）。
/// AppHandle 版与单测版共用此逻辑。
pub fn resolve_in(config_dir: &Path, spec: &BridgeSpec) -> Option<ResolvedBridge> {
    let dir = config_dir.join("acp-connector").join(spec.program);
    if installed_at(&dir, spec.pkg, spec.version) {
        return Some(ResolvedBridge {
            entry: entry_path(&dir, spec.pkg).to_string_lossy().into_owned(),
            version: spec.version.into(),
        });
    }
    if spec.legacy_flat {
        // v0.7.0 期老布局：平铺在 acp-connector/ 根（pin 升级后自动走新布局重装）
        let legacy = config_dir.join("acp-connector");
        if installed_at(&legacy, spec.pkg, spec.version) {
            return Some(ResolvedBridge {
                entry: entry_path(&legacy, spec.pkg).to_string_lossy().into_owned(),
                version: spec.version.into(),
            });
        }
    }
    None
}

/// 已装桥解析（应用管理目录；PATH 自装优先由调用方先判）
pub fn resolve_managed(app: &AppHandle, spec: &BridgeSpec) -> Option<ResolvedBridge> {
    let config_dir = app.path().app_config_dir().ok()?;
    resolve_in(&config_dir, spec)
}

/// 一条安装候选：运行时 × registry 的组合（P31 镜像回退）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallCandidate {
    /// 包管理器可执行文件绝对路径
    pub program: PathBuf,
    /// 完整参数（含子命令；registry 回退时含 --registry）
    pub args: Vec<String>,
    /// 日志/文案标签（如 "bun (system)"、"bun (npmmirror)"）
    pub label: String,
}

/// npmmirror 镜像。**默认首选**（国内可达性显著更好，实测同一包 120~334 KB/s）。
const NPM_MIRROR: &str = "https://registry.npmmirror.com";
/// npm 官方源。**作为回退**，且始终显式传入。
const NPM_OFFICIAL: &str = "https://registry.npmjs.org";

/// 纯函数：把一组运行时命中组装成「镜像 → 官方源」的候选序列。
/// 顺序 = 运行时优先级优先于源回退（同一运行时的两个源相邻，再换下一运行时）。
/// bun_args/npm_args 由调用方按场景给（桥装用 --omit=optional，CLI 装用 --global）。
///
/// **两个源都显式传 `--registry`**，这是刻意的：
/// bun 会读用户家目录的 `~/.npmrc`，其中 `registry=` 会劫持「不带 --registry」的调用。
/// 实测（隔离 HOME 对照）：`.npmrc` 指向一个不存在的源时，`bun add` 直接
/// `DNSResolveFailed`——即此前的「官方源」候选名不副实，实际连的是用户配的源。
/// 钉死后行为可预测：先走镜像，失败再走官方，**完全不受用户配置影响**。
pub fn build_install_candidates(
    buns: &[PathBuf],
    npms: &[PathBuf],
    bun_args: &[&str],
    npm_args: &[&str],
) -> Vec<InstallCandidate> {
    let mut out = Vec::new();
    for (paths, base_args, kind) in [
        (buns, bun_args, "bun"),
        (npms, npm_args, "npm"),
    ] {
        for path in paths {
            for (registry, label) in [
                (NPM_MIRROR, "npmmirror"),
                (NPM_OFFICIAL, "官方源"),
            ] {
                let mut args: Vec<String> =
                    base_args.iter().map(|s| s.to_string()).collect();
                args.push("--registry".into());
                args.push(registry.into());
                out.push(InstallCandidate {
                    program: path.clone(),
                    args,
                    label: format!("{kind} ({label})"),
                });
            }
        }
    }
    out
}

/// 安装运行时候选（P31 三级运行时 × 双 registry）：
/// system bun → system npm → bundled bun，各自先官方源后 npmmirror。
fn install_runtime_candidates(app: &AppHandle) -> Vec<InstallCandidate> {
    let mut buns: Vec<PathBuf> = Vec::new();
    let mut npms: Vec<PathBuf> = Vec::new();
    // system bun
    if let Some(h) = crate::env_path::find_program("bun") {
        buns.push(h.path);
    }
    // system npm（resolve_npm 内含 node 同级探测；NpmSource::System 才算 npm 候选，
    // BundledBun 形态归入 bundled bun 候选避免重复）
    match crate::embedded_runtime::resolve_npm(app) {
        Some((p, crate::embedded_runtime::NpmSource::System)) => npms.push(p),
        _ => {}
    }
    // bundled bun（system bun 已在时 resolve_bun 返回 system，须单独取 bundled）
    if let Some((p, src)) = crate::embedded_runtime::resolve_bun(app) {
        if src == "bundled" {
            buns.push(p);
        }
    }
    build_install_candidates(
        &buns,
        &npms,
        &["add", "--omit=optional", "--verbose"],
        &["install", "--omit=optional", "--no-audit", "--no-fund"],
    )
}

/// 环境是否具备懒装条件（adapter_status 的 installable 判据之一）。
/// P31：内嵌 bun 兜底后预置桥恒可装（bundled 在则真），保留函数保语义清晰。
pub fn install_runtime_available(app: &AppHandle) -> bool {
    !install_runtime_candidates(app).is_empty()
}

/// 触发安装（幂等：已装直接返回）。bun→npm 依次尝试，逐行推进度；
/// 单轮 15 分钟超时（网络挂死的兜底），全败清半成品目录留待重试。
pub async fn install_bridge(
    app: &AppHandle,
    spec: &BridgeSpec,
    on_event: Option<Channel<BridgeEvent>>,
) -> Result<ResolvedBridge, String> {
    if let Some(b) = resolve_managed(app, spec) {
        return Ok(b);
    }
    // 串行化并发安装（同目录并发写 = ETXTBSY/半成品；向导+测试连接可能同刻点）
    let _guard = install_lock().lock().await;
    if let Some(b) = resolve_managed(app, spec) {
        return Ok(b); // 等锁期间别的调用装完了
    }

    let candidates = install_runtime_candidates(app);
    if candidates.is_empty() {
        return Err("未找到可用的包管理器（bun/npm/内嵌 bun 均不可用），无法安装桥接器。".into());
    }
    let dir = bridges_root(app)?.join(spec.program);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建桥目录失败: {e}"))?;
    // package.json 是安装器的锚点（无它会向上级目录找）
    let pkg_anchor = dir.join("package.json");
    if !pkg_anchor.exists() {
        std::fs::write(&pkg_anchor, r#"{"name":"ainone-acp-bridge","private":true}"#)
            .map_err(|e| format!("写入 package.json 失败: {e}"))?;
    }

    let spec_arg = format!("{}@{}", spec.pkg, spec.version);
    let mut last_err = String::new();
    for (idx, candidate) in candidates.iter().enumerate() {
        let is_last = idx + 1 == candidates.len();
        log::info!(
            "[bridge] 安装 {} → {} [{}]（{}）",
            spec_arg,
            candidate.program.display(),
            candidate.label,
            dir.display()
        );
        match run_install(app, &candidate.program, &candidate.args, &spec_arg, &dir, &on_event).await {
            Ok(()) => {
                std::fs::write(marker_path(&dir, spec.version), spec.version)
                    .map_err(|e| format!("写入安装标记失败: {e}"))?;
                log::info!("[bridge] {} 安装完成", spec.pkg);
                if let Some(ch) = &on_event {
                    let _ = ch.send(BridgeEvent::Done);
                }
                return resolve_managed(app, spec)
                    .ok_or_else(|| format!("安装成功但未找到入口 JS（{spec_arg}）"));
            }
            Err(e) => {
                last_err = e;
                log::warn!("[bridge] 候选 {} 失败: {last_err}", candidate.label);
                if is_last {
                    // 自愈：删半成品，下次重试从干净状态开始
                    let _ = std::fs::remove_dir_all(&dir);
                }
            }
        }
    }
    Err(format!(
        "桥接器 {spec_arg} 安装失败（已尝试官方源与 npmmirror 镜像）：{last_err}。检查网络后重试。"
    ))
}

// ---------------------------------------------------------------------------
// 安装进程执行：统一的「双分隔读输出 + 停滞看门狗 + 非阻塞进度投递」
// ---------------------------------------------------------------------------

/// 进度有界队列容量。够吸收输出突发，又不至于让读侧等前端。
const PROGRESS_QUEUE: usize = 64;
/// 失败时写入日志的尾部行数（诊断用；不进 UI）。
const TAIL_LOG_LINES: usize = 40;
/// 多久没有任何输出判为停滞并终止。
///
/// **15 分钟**（与改动前的总超时同量级）。取这个值的理由：
///   - 阈值要容纳「网络很慢但确实在下」的下载。实测最慢一例
///     （`@anthropic-ai/claude-agent-sdk` 4.8MB 在 npmmirror 上 22 KB/s）约需 218 秒，
///     但用户网络可能比这慢数倍，留足余量比抢那几分钟重要——下载完比早失败有价值。
///   - 它衡量的是**静默时长**，不是总时长：只要还在输出就一直在推进，不会被中止。
///     开 `--verbose` 后 bun 每个 HTTP 请求都有输出，真卡死才会连续静默这么久。
///   - 相比原先的「总时长 15 分钟」，语义更准：慢速下载不再被总时长误杀，
///     真卡住仍能在 15 分钟内失败并切下一个候选。
const STALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(900);
/// 总时长硬上限：**仅作兜底**，防「持续有输出但永不结束」（安装器陷入重试循环）。
///
/// 定得远大于停滞阈值（2 小时 vs 15 分钟），确保它**不会**成为慢速下载的瓶颈——
/// 真正参与判死的是停滞看门狗。之所以不能完全去掉：当前没有取消按钮，
/// 若无界则异常情况下用户只能关掉整个应用。
const HARD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(7200);

/// 把保留的输出尾部写进日志（安装失败时调用）。前端可能已关窗或不再消费，
/// 故这份副本独立于进度通道——保证失败现场总能落到 `ainone-ui.log`。
fn dump_tail(label: &str, tail: &std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>) {
    let Ok(q) = tail.lock() else { return };
    if q.is_empty() {
        log::warn!("[install] {label} 失败，但子进程无任何输出（连 stderr 都空）");
        return;
    }
    log::warn!("[install] {label} 失败，尾部 {} 行输出：", q.len());
    for line in q.iter() {
        log::warn!("[install]   {line}");
    }
}

/// 纯函数：距上次输出已静默多久、是否超过停滞阈值。
fn is_stalled(last_activity_ms: u64, now_ms: u64, stall_ms: u64) -> bool {
    now_ms.saturating_sub(last_activity_ms) > stall_ms
}

/// 终止原因（决定错误文案）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KillReason {
    /// 静默超时
    Stalled,
    /// 总时长超限
    HardLimit,
}

impl KillReason {
    fn message(self) -> String {
        match self {
            KillReason::Stalled => format!(
                "安装停滞：{} 秒无任何输出，已终止（网络中断，或包管理器卡死）",
                STALL_TIMEOUT.as_secs()
            ),
            KillReason::HardLimit => format!(
                "安装超时：总时长超过 {} 分钟，已终止",
                HARD_TIMEOUT.as_secs() / 60
            ),
        }
    }
}

/// 跑一个安装子进程并转发其输出。`cmd` 由调用方构造（两处差异只在 env/cwd）。
///
/// 三个要点，都是真机事故换来的：
///
/// 1. **进度投递必须非阻塞。** `Channel::send` 最终是向前端投递，前端忙或未消费
///    时会阻塞；读取循环一停，子进程的管道写满（Windows 上仅 4~64KB 缓冲），
///    子进程写 stdout/stderr 时被操作系统挂起 → **整个安装死锁**。
///    故走「有界队列 + try_send」转发：队列满就丢进度（进度本就可丢），
///    读取循环永不等待。真机实证：同一条 `bun add` 手动 16 秒装完（253MB），
///    经应用跑却 15 分钟零进展直到超时——卡点就在这条链路。
/// 2. **按 `\r` 与 `\n` 双分隔读取**（见 `pump_lines`）：否则原地刷新的进度条
///    一行都读不到，UI 全程空白，用户无法分辨「在下」还是「卡死」。
/// 3. **停滞看门狗**取代「总时长超时」：有输出就继续跑（大包可能几分钟），
///    真卡住则 90 秒内失败并进入下一个候选，不必干等 15 分钟。
async fn run_process<T, F>(
    mut cmd: tokio::process::Command,
    label: &str,
    on_event: &Option<Channel<T>>,
    wrap: F,
) -> Result<(), String>
where
    T: serde::Serialize + Send + 'static,
    F: Fn(String) -> T + Send + 'static,
{
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(crate::NO_WINDOW_FLAG);

    let mut child = cmd.spawn().map_err(|e| format!("启动 {label} 失败: {e}"))?;
    let pid = child.id().unwrap_or(0);
    let stdout = child.stdout.take().ok_or("无法读取安装输出")?;
    let stderr = child.stderr.take().ok_or("无法读取安装错误输出")?;

    // 进度转发器：读侧 try_send 永不阻塞，队列满即丢弃（进度可丢，安装不可停）
    let tx = on_event.clone().map(|ch| {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(PROGRESS_QUEUE);
        tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if ch.send(wrap(line)).is_err() {
                    break; // 前端已断开（关窗/重渲染）→ 停止转发，不影响安装
                }
            }
        });
        tx
    });

    // 尾部留痕：失败时把最近若干行写进日志。**必要性来自真机事故**——
    // 那次桥装失败后日志里只有「开始安装」，没有任何子进程输出，无法判断
    // 倒在了哪一步（解析？下载？链接？），排查只能靠手动复现。
    // 独立于进度通道之外保留，因此不受「前端未消费/关窗」影响。
    let tail: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    let tail_ref = tail.clone();

    let start = Instant::now();
    let last = Arc::new(AtomicU64::new(0));
    let last_ref = &last;
    let tx_ref = &tx;
    let handle = |seg: &str| {
        // 任何输出都证明进程还活着 → 刷新看门狗基准（**含被过滤的噪声**：
        // 下载期正是靠 verbose 的 HTTP 行证明「在推进」）
        last_ref.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
        if is_verbose_noise(seg) {
            return; // 噪声不进 UI，但已计入心跳
        }
        let t = sanitize_progress_line(seg);
        if t.is_empty() {
            return;
        }
        if let Ok(mut q) = tail_ref.lock() {
            if q.len() >= TAIL_LOG_LINES {
                q.pop_front();
            }
            q.push_back(t.clone());
        }
        if let Some(tx) = tx_ref {
            let _ = tx.try_send(t);
        }
    };

    let read_all = async {
        tokio::join!(
            pump_lines(stdout, |seg| handle(seg)),
            pump_lines(stderr, |seg| handle(seg))
        );
        child.wait().await
    };

    let last_w = last.clone();
    let watchdog = async move {
        // 5 秒粒度足够；停滞判定本身有 15 分钟余量，不需要更细
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(5));
        tick.tick().await; // 首次立即返回，跳过
        loop {
            tick.tick().await;
            let now = start.elapsed().as_millis() as u64;
            if now > HARD_TIMEOUT.as_millis() as u64 {
                return KillReason::HardLimit;
            }
            if is_stalled(
                last_w.load(Ordering::Relaxed),
                now,
                STALL_TIMEOUT.as_millis() as u64,
            ) {
                return KillReason::Stalled;
            }
        }
    };

    tokio::pin!(read_all);
    tokio::select! {
        status = &mut read_all => {
            let status = status.map_err(|e| format!("等待安装进程失败: {e}"))?;
            if status.success() {
                Ok(())
            } else {
                dump_tail(label, &tail);
                Err(format!("退出状态 {status}"))
            }
        }
        reason = watchdog => {
            // 卡住了：连子孙一起终止（bun/npm 会派生），读取侧随即因 EOF 收尾
            log::warn!("[install] {label} 被看门狗终止：{}", reason.message());
            dump_tail(label, &tail);
            crate::env_path::kill_by_pid(pid);
            Err(reason.message())
        }
    }
}

async fn run_install(
    app: &AppHandle,
    runtime: &Path,
    base_args: &[String],
    spec_arg: &str,
    dir: &Path,
    on_event: &Option<Channel<BridgeEvent>>,
) -> Result<(), String> {
    use tokio::process::Command;

    let mut cmd = Command::new(runtime);
    cmd.args(base_args)
        .arg(spec_arg)
        .current_dir(dir)
        .env("PATH", crate::embedded_runtime::enhanced_path_for_children(app));
    run_process(cmd, &runtime.display().to_string(), on_event, BridgeEvent::Progress).await
}

fn install_lock() -> &'static tokio::sync::Mutex<()> {
    use std::sync::OnceLock;
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::const_new(()))
}

/// 安装命令（前端进度流入口：Channel 收 Progress，命令 resolve = 成功）。
#[tauri::command]
pub async fn bridge_install(
    app: AppHandle,
    program: String,
    on_event: Channel<BridgeEvent>,
) -> Result<(), String> {
    let spec = bridge_spec(&program).ok_or_else(|| format!("{program} 不是懒装桥"))?;
    install_bridge(&app, spec, Some(on_event)).await.map(|_| ())
}

/// CLI 安装事件（与 BridgeEvent 同形：逐行输出 + 完成标记，前端可共用渲染）。
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", content = "payload", rename_all = "camelCase")]
pub enum CliInstallEvent {
    Progress(String),
    Done,
}

/// CLI 安装命令（P29 任务一）。复用桥安装的锁/进度/超时机制；与装桥解耦——
/// 失败不清理（CLI 装到用户目录），装完以 find_program 真值验证。
#[tauri::command]
pub async fn cli_install(
    app: AppHandle,
    program: String,
    on_event: Channel<CliInstallEvent>,
) -> Result<(), String> {
    let spec = cli_spec(&program).ok_or_else(|| format!("{program} 没有 CLI 安装登记"))?;
    install_cli(&app, spec, Some(on_event)).await
}

/// 已装 CLI 就直接返回（幂等）；否则按候选链依次尝试。
/// 候选可用性前置判定：全不可用直接报缺失运行时，不空跑。
/// P31：bun 判定走三级解析（system → bundled），registry 镜像回退在候选执行层。
pub async fn install_cli(
    app: &AppHandle,
    spec: &CliSpec,
    on_event: Option<Channel<CliInstallEvent>>,
) -> Result<(), String> {
    if crate::env_path::find_program(spec.program).is_some() {
        return Ok(());
    }
    let bun_in = crate::embedded_runtime::resolve_bun(app).is_some();
    let npm_in = crate::embedded_runtime::resolve_npm(app).is_some();
    if !cli_installable(spec, bun_in, npm_in, cfg!(windows)) {
        return Err(format!(
            "无法安装 {}：缺少 bun 或 npm（脚本安装候选不存在）。请先安装 bun（curl -fsSL https://bun.sh/install | bash）或 Node.js ≥20。",
            spec.display
        ));
    }

    // 串行化并发安装（与桥安装共用一把锁：两者都会起包管理器子进程，
    // 同刻并发会互相拖慢且日志交错；锁粒度粗一点换来行为可预期）
    let _guard = install_lock().lock().await;
    if crate::env_path::find_program(spec.program).is_some() {
        return Ok(()); // 等锁期间别的调用装完了
    }

    let mut last_err = String::new();
    let chain = spec.candidates_for(cfg!(windows));
    let n = chain.len();
    for (idx, candidate) in chain.iter().enumerate() {
        if !candidate_available(candidate, bun_in, npm_in) {
            continue;
        }
        let is_last = idx + 1 == n;
        log::info!("[cli] 安装 {} 候选 {}/{}", spec.display, idx + 1, n);
        match run_cli_candidate(app, spec, candidate, &on_event).await {
            Ok(()) => {
                if let Some(ch) = &on_event {
                    let _ = ch.send(CliInstallEvent::Done);
                }
                return crate::env_path::find_program(spec.program)
                    .map(|_| ())
                    .ok_or_else(|| format!("安装流程结束但未找到 {} 命令（请检查安装输出）", spec.display));
            }
            Err(e) => {
                last_err = e;
                log::warn!("[cli] {} 候选失败: {last_err}", spec.display);
                // 不清理：CLI 装到用户目录，半成品由各安装器自管；
                // 已装部分保留，失败即停在该候选链尽头的报错。
            }
        }
        if !is_last {
            continue;
        }
    }
    Err(format!("{} CLI 安装失败：{last_err}", spec.display))
}

/// 跑一个安装候选：Script = curl 下载到临时文件后 sh 执行（两步 argv，
/// 不跑 shell 管道，URL 固定无注入面）；Package = bun/npm 全局安装。
async fn run_cli_candidate(
    app: &AppHandle,
    spec: &CliSpec,
    candidate: &CliCandidateKind,
    on_event: &Option<Channel<CliInstallEvent>>,
) -> Result<(), String> {
    match candidate {
        CliCandidateKind::Script { url } => {
            // 临时文件后缀按平台定：POSIX 交给 sh 执行，Windows 直接执行该文件
            // （`.cmd` 会被 CreateProcess 当作可执行；实测裸名不行、带后缀的绝对路径可以）
            let ext = if cfg!(windows) { "cmd" } else { "sh" };
            let tmp = std::env::temp_dir().join(format!(
                "ainone-cli-install-{}-{}.{ext}",
                spec.program,
                std::process::id()
            ));
            std::fs::remove_file(&tmp).ok();
            let curl = crate::env_path::find_program("curl")
                .map(|h| h.path)
                .ok_or("缺少 curl，无法下载安装脚本")?;
            let download = RunSpec {
                argv: vec![
                    curl.to_string_lossy().into_owned(),
                    "-fsSL".into(),
                    (*url).into(),
                    "-o".into(),
                    tmp.to_string_lossy().into_owned(),
                ],
            };
            progress_line(on_event, &format!("下载安装脚本 {url}…"));
            run_argv(app, &download, on_event).await.map_err(|e| format!("下载失败: {e}"))?;

            let mut script_argv: Vec<String> = if cfg!(windows) {
                // Windows：直接执行下载到的 .cmd。不需要 powershell/sh 之类解释器，
                // 因此也不受执行策略、`-File` 位置规则、5.1/7 首参差异的影响。
                vec![tmp.to_string_lossy().into_owned()]
            } else {
                let sh = crate::env_path::find_program("sh")
                    .map(|h| h.path)
                    .or_else(|| crate::env_path::find_program("bash").map(|h| h.path))
                    .ok_or("缺少 sh/bash，无法执行安装脚本")?;
                vec![sh.to_string_lossy().into_owned(), tmp.to_string_lossy().into_owned()]
            };
            // opencode 的 --no-modify-path 是 POSIX 脚本的参数（Windows 已改走 npm 候选）
            if !cfg!(windows) && spec.program == "opencode" {
                script_argv.extend(OPENCODE_SCRIPT_ARGS.iter().map(|s| s.to_string()));
            }
            let exec = RunSpec { argv: script_argv };
            let r = run_argv(app, &exec, on_event).await;
            std::fs::remove_file(&tmp).ok();
            r
        }
        CliCandidateKind::Package { runtime, pkg } => {
            // P31：运行时三级链 × registry 双源——bun 候选走 system→bundled bun，
            // npm 候选走 system npm；每级先官方源后 npmmirror（build_install_candidates）。
            let (buns, npms) = runtime_paths(app);
            let (bun_args, npm_args): (&[&str], &[&str]) = match runtime {
                Runtime::Bun => (&["add", "--global", "--verbose"], &[]),
                Runtime::Npm => (
                    &[],
                    &["install", "--global", "--no-audit", "--no-fund"],
                ),
            };
            let (paths, base, kind): (&[PathBuf], &[&str], &str) = match runtime {
                Runtime::Bun => (&buns, bun_args, "bun"),
                Runtime::Npm => (&npms, npm_args, "npm"),
            };
            // 候选已含「镜像 → 官方源」两档（build_install_candidates 内部构造），
            // 不再额外 extend 镜像——此前那样会让同一候选重复出现、白重试一次。
            let candidates = build_install_candidates(paths, &[], base, &[]);
            let _ = kind;
            if candidates.is_empty() {
                return Err(format!("未找到 {}（bun/npm/内嵌 bun 均不可用）", runtime.program()));
            }
            let mut last_err = String::new();
            for cand in &candidates {
                let mut argv = vec![cand.program.to_string_lossy().into_owned()];
                argv.extend(cand.args.iter().cloned());
                argv.push((*pkg).to_string());
                progress_line(on_event, &format!("尝试 {}…", cand.label));
                match run_argv(app, &RunSpec { argv }, on_event).await {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        last_err = e;
                        log::warn!("[cli] {} 候选失败: {last_err}", cand.label);
                    }
                }
            }
            Err(format!(
                "{} 安装失败（已尝试官方源与 npmmirror 镜像）：{last_err}",
                runtime.program()
            ))
        }
    }
}

/// 一次进程调用的参数（统一走 run_argv：增强 PATH env + 逐行进度 + 15min 超时）。
struct RunSpec {
    argv: Vec<String>,
}

/// 当前机器的 bun/npm 可执行路径集（P31 CLI Package 候选执行层用）：
/// buns = [system bun?, bundled bun?]；npms = [system npm?]。
fn runtime_paths(app: &AppHandle) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut buns = Vec::new();
    let mut npms = Vec::new();
    // system bun（resolve_bun 只回一个，bundled 被 system 遮蔽时单独补）
    let system_bun = crate::env_path::find_program("bun");
    if let Some(h) = &system_bun {
        buns.push(h.path.clone());
    }
    if system_bun.is_none() {
        if let Some((p, "bundled")) = crate::embedded_runtime::resolve_bun(app) {
            buns.push(p);
        }
    }
    if let Some((p, crate::embedded_runtime::NpmSource::System)) =
        crate::embedded_runtime::resolve_npm(app)
    {
        npms.push(p);
    }
    (buns, npms)
}

fn progress_line(on_event: &Option<Channel<CliInstallEvent>>, line: &str) {
    if let Some(ch) = on_event {
        let clipped: String = line.chars().take(160).collect();
        let _ = ch.send(CliInstallEvent::Progress(clipped));
    }
}

/// 流式切分安装器输出：**同时把 `\r` 与 `\n` 当分隔符**。
///
/// 为什么不能只用 `lines()`（按 `\n` 切）：bun/npm 的下载进度是**原地刷新**的
/// （`\r` 回到行首重画，不换行），按 `\n` 切必须等到换行才返回——下载全程一行都
/// 读不到，UI 因此永远空白，用户无法分辨「在下」还是「卡死」。真机实测：
/// 桥装 15 分钟超时的那一刻，日志里只有一句「开始安装」，没有任何进度。
///
/// 语义：`\r` 读到就立即产出该段（空段丢弃）；`\n` 产出并结束当前行。
async fn pump_lines<F, R>(r: R, mut on_segment: F)
where
    R: tokio::io::AsyncRead + Unpin,
    F: FnMut(&str),
{
    use tokio::io::AsyncReadExt;
    let mut reader = tokio::io::BufReader::new(r);
    let mut buf: Vec<u8> = Vec::with_capacity(256);
    let mut chunk = [0u8; 4096];
    loop {
        let n = match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for &b in &chunk[..n] {
            if b == b'\r' || b == b'\n' {
                if !buf.is_empty() {
                    on_segment(&String::from_utf8_lossy(&buf));
                    buf.clear();
                }
            } else if buf.len() < 8192 {
                // 单「行」上限保护：无分隔符的巨量输出不至于把内存吃光，
                // 超限就截断产出（进度展示本就只取前 160 字符）
                buf.push(b);
            }
        }
    }
    if !buf.is_empty() {
        on_segment(&String::from_utf8_lossy(&buf));
    }
}

/// 纯函数：`--verbose` 引入的 HTTP 细节行（噪声），不该进 UI。
///
/// 为什么开 verbose：bun 在**非 TTY** 下下载期间几乎不输出（实测：首次输出后
/// 长达 4 分钟 stdout 稳定在 27B，而磁盘上 cache 从 0.6MB 涨到 17.8MB）。
/// 没有输出就无法区分「正在慢慢下」和「已经卡死」——真机事故里正是这种静默
/// 拖满 15 分钟超时。开 verbose 后每个 HTTP 请求都有输出，看门狗才可靠。
///
/// 但 verbose 会打整段请求/响应头。实测其**格式很规整**：
///   ```
///   Enqueue package manifest for download: <pkg>   ← 实质行，顶格
///   Resolved dependencies                          ← 实质行，顶格
///    HTTP/1.1 GET https://registry.npmjs.org/...   ← 噪声，缩进 1 格
///    Accept: application/vnd.npm.install-v1+json   ← 噪声，缩进 1 格
///    < 200 OK                                      ← 噪声，缩进 1 格
///   ```
/// 即**噪声必缩进、实质必顶格**，据此判定（比对固定前缀表更耐受上游微调）。
fn is_verbose_noise(raw: &str) -> bool {
    let t = raw.trim_end_matches(['\r', '\n']);
    if t.trim().is_empty() {
        return true;
    }
    t.starts_with(' ') || t.starts_with('\t')
}

/// 清洗安装器输出行（UI 尾迹展示用）：
/// 1) 剥离 ANSI 转义序列（\x1b[…m 颜色/样式、\x1b]…\x07 标题等）——脚本在
///    非 TTY 下也常打印颜色码，WebView 里渲染为乱码；
/// 2) 丢弃行首孤立 "-e " 前缀——脚本用 `echo -e`，dash/sh 不支持 -e 时把
///    "-e" 当字面量打出来（opencode 安装脚本实测出现）；
/// 3) 去掉 \r 前的旧内容（spinner/进度条行：`xxx\ryyy` 只留 yyy）。
fn sanitize_progress_line(line: &str) -> String {
    // \r 处理：取最后一个 \r 之后的内容（进度条刷新语义 = 覆盖前行）
    let line = match line.rfind('\r') {
        Some(i) => &line[i + 1..],
        None => line,
    };
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // CSI 序列：\x1b[ … 直到字母；OSC：\x1b] … 直到 \x07 或 \x1b\\
            if let Some(&n) = chars.peek() {
                if n == '[' {
                    for c2 in chars.by_ref() {
                        if c2.is_ascii_alphabetic() {
                            break;
                        }
                    }
                    continue;
                }
                if n == ']' {
                    for c2 in chars.by_ref() {
                        if c2 == '\x07' {
                            break;
                        }
                    }
                    continue;
                }
                continue; // 其他单字符转义（\x1b\\ 等）直接丢弃
            }
            continue;
        }
        out.push(c);
    }
    let t = out.trim();
    t.strip_prefix("-e ").unwrap_or(t).to_string()
}

/// 跑一轮安装进程：逐行转发输出（stdout/stderr 合流语义由安装器保证，
/// 这里两路各自转发），15 分钟超时 kill，退出码非零报错。
/// 与 run_install（桥安装）的差异：argv 直接给定、失败不清理、事件类型为 CliInstallEvent。
async fn run_argv(
    app: &AppHandle,
    spec: &RunSpec,
    on_event: &Option<Channel<CliInstallEvent>>,
) -> Result<(), String> {
    use tokio::process::Command;

    let (program, args) = spec.argv.split_first().ok_or("空 argv")?;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env("PATH", crate::embedded_runtime::enhanced_path_for_children(app));
    // HOME **只在进程确实有值时透传**。此前是无条件 `.env("HOME", var("HOME").unwrap_or_default())`，
    // 于是 GUI 启动的进程（Windows 上没有 HOME；macOS 的 launchd 打包版同样可能没有）
    // 会被显式注入 `HOME=""`——包管理器据此解析缓存/配置路径会落到空路径（cwd 或盘根）。
    // 不注入时子进程自身的 USERPROFILE 回退是正确行为，不该被应用主动破坏。
    if let Some(h) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        cmd.env("HOME", h);
    }
    run_process(cmd, program, on_event, CliInstallEvent::Progress).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_installed(dir: &Path, pkg: &str, version: &str) {
        std::fs::create_dir_all(entry_path(dir, pkg).parent().unwrap()).unwrap();
        std::fs::write(entry_path(dir, pkg), "// stub").unwrap();
        std::fs::write(marker_path(dir, version), version).unwrap();
    }

    #[test]
    fn bridge_spec_lookup() {
        assert!(bridge_spec("claude-agent-acp").is_some());
        assert_eq!(bridge_spec("pi-acp").unwrap().pkg, "pi-acp");
        // codex 已接入懒装家族：CODEX_PATH 注入 + 官方 env_key 机制（keys.json）
        let codex = bridge_spec("codex-acp").expect("codex-acp 应已登记");
        assert_eq!(codex.pkg, "@agentclientprotocol/codex-acp");
        assert_eq!(codex.version, "1.10.0");
        assert_eq!(codex.cli_program, "codex");
        assert_eq!(codex.cli_env, Some("CODEX_PATH"));
        // omp/opencode 是原生 ACP 不入表
        assert!(bridge_spec("omp").is_none());
    }

    #[test]
    fn scoped_pkg_path_nests_correctly() {
        let p = entry_path(Path::new("/base"), "@agentclientprotocol/claude-agent-acp");
        assert_eq!(
            p.to_string_lossy().replace('\\', "/"),
            "/base/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js"
        );
    }

    #[test]
    fn resolve_in_new_layout_and_marker_required() {
        let base = std::env::temp_dir().join(format!("ainone-bridge-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let spec = bridge_spec("pi-acp").unwrap();
        let dir = base.join("acp-connector").join("pi-acp");

        // 空目录 → None
        assert!(resolve_in(&base, spec).is_none());
        // 只下载未标记（缺 marker）→ None（半成品不算装好）
        std::fs::create_dir_all(entry_path(&dir, spec.pkg).parent().unwrap()).unwrap();
        std::fs::write(entry_path(&dir, spec.pkg), "// stub").unwrap();
        assert!(resolve_in(&base, spec).is_none());
        // marker 到位 → Some，entry 绝对路径
        std::fs::write(marker_path(&dir, spec.version), spec.version).unwrap();
        let r = resolve_in(&base, spec).unwrap();
        assert_eq!(r.version, spec.version);
        assert!(r.entry.ends_with("node_modules/pi-acp/dist/index.js"));

        // 版本 pin 换 → 老 marker 失配 → None（触发重装）
        let mut bumped = *spec;
        bumped.version = "9.9.9";
        assert!(resolve_in(&base, &bumped).is_none());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn resolve_in_legacy_flat_only_for_claude() {
        let base = std::env::temp_dir().join(format!("ainone-bridge-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let spec = bridge_spec("claude-agent-acp").unwrap();
        // 老平铺布局：acp-connector/ 根下直接 node_modules + marker
        write_installed(&base.join("acp-connector"), spec.pkg, spec.version);
        let r = resolve_in(&base, spec).expect("老布局应被回退命中");
        assert!(r.entry.contains("acp-connector/node_modules"));
        // 非 legacy 桥（pi-acp）即使同布局也不算
        assert!(resolve_in(&base, bridge_spec("pi-acp").unwrap()).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cli_spec_lookup() {
        assert!(cli_spec("claude").is_some());
        assert!(cli_spec("opencode").is_some());
        assert_eq!(cli_spec("codex").unwrap().candidates.len(), 2);
        assert_eq!(cli_spec("pi").unwrap().candidates[0].pkg_name(), "@mariozechner/pi-coding-agent");
        // 未登记程序（如自定义 harness 的 program）→ None
        assert!(cli_spec("my-agent").is_none());
    }

    #[test]
    fn candidate_availability_matrix() {
        // 脚本候选恒可用（curl/sh 由 run_cli_candidate 届时报，不在判定层）
        let script = CliCandidateKind::Script { url: "https://x/install" };
        assert!(candidate_available(&script, false, false));
        // 包候选按 runtime 在否
        let bun_pkg = CliCandidateKind::Package { runtime: Runtime::Bun, pkg: "p" };
        let npm_pkg = CliCandidateKind::Package { runtime: Runtime::Npm, pkg: "p" };
        assert!(candidate_available(&bun_pkg, true, false));
        assert!(!candidate_available(&bun_pkg, false, true));
        assert!(candidate_available(&npm_pkg, false, true));
        assert!(!candidate_available(&npm_pkg, true, false));
    }

    #[test]
    fn cli_installable_any_candidate_hits() {
        // codex：bun 或 npm 任一在即可装（三平台候选一致）
        let codex = cli_spec("codex").unwrap();
        for win in [false, true] {
            assert!(cli_installable(codex, true, false, win));
            assert!(cli_installable(codex, false, true, win));
            assert!(!cli_installable(codex, false, false, win));
        }
        // claude 只有脚本候选 → 恒 installable（缺 curl/sh 由执行层报）
        let claude = cli_spec("claude").unwrap();
        assert!(cli_installable(claude, false, false, false));
        assert!(cli_installable(claude, false, false, true));
    }

    /// Windows 专用候选链：claude 换 URL（结构不变）、opencode 改判据（无脚本 → 依赖 npm）。
    #[test]
    fn windows_candidate_chain() {
        // claude：POSIX 与 Windows 都是单条 Script，只是 URL 不同
        let claude = cli_spec("claude").unwrap();
        assert_eq!(claude.candidates_for(false).len(), 1);
        assert_eq!(claude.candidates_for(true).len(), 1);
        assert!(matches!(
            claude.candidates_for(false)[0],
            CliCandidateKind::Script { url: "https://claude.ai/install.sh" }
        ));
        assert!(matches!(
            claude.candidates_for(true)[0],
            CliCandidateKind::Script { url: "https://claude.ai/install.cmd" }
        ));

        // opencode：POSIX 是脚本（恒可装）；Windows 无脚本 → 改由 bun/npm 决定
        let oc = cli_spec("opencode").unwrap();
        assert!(matches!(oc.candidates_for(false)[0], CliCandidateKind::Script { .. }));
        assert!(cli_installable(oc, false, false, false), "POSIX 脚本候选恒可装");
        assert!(!cli_installable(oc, false, false, true), "Windows 无脚本且无 npm → 不可装");
        assert!(cli_installable(oc, false, true, true), "Windows 有 npm → 可装");
        assert!(cli_installable(oc, true, false, true), "Windows 有 bun → 可装");
        assert!(oc
            .candidates_for(true)
            .iter()
            .all(|c| matches!(c, CliCandidateKind::Package { pkg: "opencode-ai", .. })));

        // 未登记 windows 链的（codex/omp/pi）→ 回落 candidates，三平台一致
        for id in ["codex", "omp", "pi"] {
            let s = cli_spec(id).unwrap();
            assert!(s.windows.is_empty(), "{id} 不应有 Windows 专用链");
            assert_eq!(s.candidates_for(true).len(), s.candidates.len());
        }
    }

    #[test]
    fn sanitize_strips_ansi_and_e_prefix() {
        // 实机观察：opencode 安装脚本在非 TTY 下仍打印 ANSI 颜色 + `echo -e` 被
        // sh 当字面量打出 "-e " 前缀
        assert_eq!(
            sanitize_progress_line("\x1b[32m\x1b[0mInstalling opencode version: 1.18.29"),
            "Installing opencode version: 1.18.29"
        );
        // 行首 -e 前缀（echo -e 降级为字面量）
        assert_eq!(sanitize_progress_line("-e Installing opencode…"), "Installing opencode…");
        // 正常文本不受影响
        assert_eq!(sanitize_progress_line("bun add v1.3.14"), "bun add v1.3.14");
        // 纯转义行 → 空（上层过滤空行）
        assert_eq!(sanitize_progress_line("\x1b[36m\x1b[0m"), "");
        // \r 刷新语义：留最后一段
        assert_eq!(sanitize_progress_line("10%\r\n25%\r50%"), "50%");
        // OSC 标题序列
        assert_eq!(sanitize_progress_line("\x1b]0;title\x07done"), "done");
    }

    // ---------------- P31 任务三：安装候选 × registry 矩阵 ----------------

    #[test]
    fn install_candidates_mirror_first_then_official_both_pinned() {
        // 单 bun：npmmirror → 官方源。**两档都显式带 --registry**——
        // 不带的话 bun 会读用户 ~/.npmrc 的 registry，源变得不可预测
        // （实测 .npmrc 指向失效源时 bun 直接 DNSResolveFailed）。
        let buns = vec![PathBuf::from("/x/bun")];
        let c = build_install_candidates(&buns, &[], &["add", "--omit=optional"], &[]);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].label, "bun (npmmirror)");
        assert_eq!(
            c[0].args,
            vec!["add", "--omit=optional", "--registry", "https://registry.npmmirror.com"]
        );
        assert_eq!(c[1].label, "bun (官方源)");
        assert_eq!(
            c[1].args,
            vec!["add", "--omit=optional", "--registry", "https://registry.npmjs.org"]
        );
        // 关键不变量：**没有任何候选是不带 --registry 的**（否则被 .npmrc 劫持）
        for cand in &c {
            assert!(
                cand.args.iter().any(|a| a == "--registry"),
                "候选 {:?} 缺少显式 --registry，会被用户 ~/.npmrc 劫持",
                cand.label
            );
        }
    }

    #[test]
    fn install_candidates_runtime_priority_before_source_fallback() {
        // bun+npm 双在：bun 镜像 → bun 官方 → npm 镜像 → npm 官方
        // （运行时优先级优先于源回退，同一运行时的两档相邻，不跳级）
        let buns = vec![PathBuf::from("/x/bun")];
        let npms = vec![PathBuf::from("/y/npm")];
        let c = build_install_candidates(
            &buns,
            &npms,
            &["add"],
            &["install", "--no-audit"],
        );
        assert_eq!(c.len(), 4);
        assert_eq!(c[0].label, "bun (npmmirror)");
        assert_eq!(c[1].label, "bun (官方源)");
        assert_eq!(c[2].label, "npm (npmmirror)");
        assert_eq!(c[3].label, "npm (官方源)");
        assert_eq!(c[0].program, PathBuf::from("/x/bun"));
        assert_eq!(c[1].program, PathBuf::from("/x/bun"));
        assert_eq!(c[2].program, PathBuf::from("/y/npm"));
        assert_eq!(c[3].program, PathBuf::from("/y/npm"));
        // 基础参数逐个保留（未被 --registry 覆盖或错位）
        assert!(c[2].args.starts_with(&["install".to_string(), "--no-audit".to_string()]));
    }

    /// verbose 噪声过滤：HTTP 细节行不进 UI，但（调用方保证）仍计入心跳。
    /// 判据是「噪声必缩进、实质必顶格」——真机 verbose 输出的实际形态。
    #[test]
    fn verbose_noise_is_filtered_but_real_lines_pass() {
        // 缩进的 HTTP 细节 → 噪声
        for noise in [
            " HTTP/1.1 GET https://registry.npmjs.org/x",
            " Accept: application/vnd.npm.install-v1+json; q=1.0",
            " Connection: keep-alive",
            " User-Agent: Bun/1.4.0",
            " Host: registry.npmjs.org",
            " < 200 OK",
            "\t< set-cookie: __cf_bm=...",
        ] {
            assert!(is_verbose_noise(noise), "应判为噪声: {noise:?}");
        }
        // 顶格的实质行 → 放行
        for real in [
            "Enqueue package manifest for download: @agentclientprotocol/claude-agent-acp",
            "Resolving dependencies",
            "Resolved, downloaded and extracted [392]",
            "installed @agentclientprotocol/claude-agent-acp@0.73.0 with binaries:",
            "error: something failed",
        ] {
            assert!(!is_verbose_noise(real), "应放行: {real:?}");
        }
        // 空白行 → 噪声（上方另有空判据，此处保证不产生空 UI 行）
        assert!(is_verbose_noise("   "));
        assert!(is_verbose_noise(""));
    }

    /// verbose 必须真的在候选参数里——它是看门狗可靠的前提
    /// （不开则 bun 下载期静默数分钟，看门狗会误杀正常下载）。
    #[test]
    fn verbose_flag_present_in_bun_candidates() {
        let buns = vec![PathBuf::from("/x/bun")];
        let c = build_install_candidates(&buns, &[], &["add", "--omit=optional", "--verbose"], &[]);
        assert!(!c.is_empty());
        for cand in &c {
            assert!(
                cand.args.iter().any(|a| a == "--verbose"),
                "bun 候选缺 --verbose: {:?}",
                cand.args
            );
        }
    }

    /// 停滞判定（看门狗核心）：真机事故是「15 分钟零输出才超时」，
    /// 改成有输出就放行、静默超阈值才杀。
    #[test]
    fn stall_detection_allows_progress_but_catches_silence() {
        // 刚有输出 → 不算停滞
        assert!(!is_stalled(10_000, 10_500, 90_000));
        // 实测最慢一例（4.8MB 包 @22KB/s ≈ 218 秒）必须不被误杀——远在容忍内
        assert!(!is_stalled(0, 218_000, 900_000), "正常慢速下载不得判为停滞");
        // 但要分清：**总耗时长**不等于**静默久**。慢下载只要持续有输出，
        // 心跳基准就被不断刷新（handle 每次输出都 store），永远不会触发；
        // 这里断言的是「连续静默」——静默 2180 秒就是真死了，必须判停滞。
        assert!(is_stalled(0, 2_180_000, 900_000), "连续静默远超阈值必须判停滞");
        // 静默 899 秒 → 仍在容忍内（阈值 900s，用 > 判定）
        assert!(!is_stalled(0, 899_000, 900_000));
        // 静默 901 秒 → 判停滞
        assert!(is_stalled(0, 901_000, 900_000));
        // 边界：恰好等于阈值不算（> 而非 >=）
        assert!(!is_stalled(0, 900_000, 900_000));
        // 有输出就刷新基准：大包下载几分钟也不该被杀
        assert!(!is_stalled(600_000, 610_000, 90_000));
        // 时钟回拨/异常值不得误判为停滞
        assert!(!is_stalled(100_000, 50_000, 90_000));
    }

    #[test]
    fn install_candidates_empty_when_no_runtime() {
        let c = build_install_candidates(&[], &[], &["add"], &["install"]);
        assert!(c.is_empty());
    }

    // ---------------- P48：CLI 版本解析与探针候选 ----------------

    #[test]
    fn parse_version_numbers_from_real_output() {
        // 真机实测输出形态（Windows npm 版 claude）
        assert_eq!(
            parse_version_numbers("2.1.272 (Claude Code)"),
            Some(vec![2, 1, 272])
        );
        // 无后缀的裸版本号（codex/omp 一类）
        assert_eq!(parse_version_numbers("0.117.0"), Some(vec![0, 117, 0]));
        // 带前导日志/警告行：取第一个版本串，不要求整行匹配
        assert_eq!(
            parse_version_numbers("warning: something (v2.0.76)\n"),
            Some(vec![2, 0, 76])
        );
        // 两段版本号也认
        assert_eq!(parse_version_numbers("1.4"), Some(vec![1, 4]));
    }

    #[test]
    fn parse_version_numbers_rejects_non_versions() {
        // 关键：解析不出必须返回 None 而非瞎猜——调用方据此判「版本未知」，
        // 否则会拿垃圾版本号去比阈值，凭空标红。
        assert_eq!(parse_version_numbers(""), None);
        assert_eq!(parse_version_numbers("no digits here"), None);
        // 单个裸数字不算版本（如日志 "took 2 seconds"）
        assert_eq!(parse_version_numbers("took 2 seconds"), None);
        // 孤立的小数点/悬空点不得当成版本
        assert_eq!(parse_version_numbers("1."), None);
        assert_eq!(parse_version_numbers("."), None);
    }

    #[test]
    fn version_lt_orders_numerically_not_lexically() {
        let v = |s: &str| parse_version_numbers(s).unwrap();
        // 字符串比较会把 "2.0.76" 排到 "2.1.193" 之后（'0'<'1' 但位数不同时更乱），
        // 必须逐段数值比较
        assert!(version_lt(&v("2.0.76"), &v("2.1.193")));
        assert!(version_lt(&v("2.1.191"), &v("2.1.193")));
        assert!(version_lt(&v("2.1.192"), &v("2.1.193")));
        assert!(!version_lt(&v("2.1.193"), &v("2.1.193")), "相等不算小于");
        assert!(version_lt(&v("2.1.193"), &v("2.1.272")));
        assert!(!version_lt(&v("2.2.0"), &v("2.1.193")));
        // 数值而非字典序：76 < 193（字典序会得出相反结论）
        assert!(version_lt(&v("2.1.76"), &v("2.1.193")));
        // 缺位补 0：[2,1] 等价 [2,1,0]，故小于 [2,1,193]
        assert!(version_lt(&[2, 1], &[2, 1, 193]));
        assert!(!version_lt(&[2, 1, 193], &[2, 1]));
    }

    #[test]
    fn probe_candidates_posix_is_unchanged() {
        // POSIX：裸名就是可执行文件本身，不得多试任何后缀
        let c = probe_candidates(Path::new("/usr/local/bin/claude"), false);
        assert_eq!(c, vec![PathBuf::from("/usr/local/bin/claude")]);
    }

    #[test]
    fn probe_candidates_windows_falls_back_to_suffix_variants() {
        // 真机实测：find_program 命中 D:\...\claude（MSYS 的 sh 脚本），
        // CreateProcess 拒绝执行；必须回退到同目录的 claude.cmd
        let c = probe_candidates(Path::new("D:\\Develop\\node\\claude"), true);
        assert_eq!(c[0], PathBuf::from("D:\\Develop\\node\\claude"), "原路径仍排第一");
        assert!(c.contains(&PathBuf::from("D:\\Develop\\node\\claude.cmd")));
        assert!(c.contains(&PathBuf::from("D:\\Develop\\node\\claude.exe")));
        // 已带后缀的路径不得再补（否则 claude.exe.exe）
        let e = probe_candidates(Path::new("D:\\node\\claude.exe"), true);
        assert_eq!(e, vec![PathBuf::from("D:\\node\\claude.exe")]);
        // .cmd 同理
        let m = probe_candidates(Path::new("D:\\node\\claude.cmd"), true);
        assert_eq!(m, vec![PathBuf::from("D:\\node\\claude.cmd")]);
    }
}
