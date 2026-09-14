// 登录 shell 环境：桌面应用不经 login shell，进程环境常缺用户工具目录与 rc 变量
// （leju 实测：~/.bun/bin、~/.local/bin、nvm 目录全部缺失，omp/claude 检测不到；
//  打包版更严重——launchd 拉起的进程只有 12 个变量，~/.zshrc 的 export 一个没有）。
//
// 本模块是「登录 shell 环境」的唯一事实源，消费点：
//   1. adapter_available / adapter_status —— 程序检测（adapters.rs）
//   2. terminal_spawn —— PTY 终端 env 注入（terminal.rs）
//   3. spawn_inner / spawn_bridge —— harness 子进程 env 注入（agent.rs）
//
// 策略（借鉴 DeepChat detectionEnv / AionUi fixPath / Tauri fix-path-env-rs）：
//   - 用户目录 + nvm/版本管理器展开 + 平台默认目录，存在才收，增强目录在前
//   - login shell 全量环境后台抓取一次并缓存（8s 超时、负缓存），命中才注入
//   - 非 unix 平台退化为仅进程环境（当前不支持 Windows，见 plan 不做清单）

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 程序命中的来源（UI 展示「找到于 …」用）
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum PathSource {
    /// 用户目录（~/.local/bin、~/.bun/bin 等）
    Home,
    /// nvm 管理的 node 版本目录
    Nvm,
    /// 其他版本管理器（volta/fnm/asdf）
    VersionManager,
    /// 平台默认目录（/opt/homebrew/bin 等）
    PlatformDefault,
    /// login shell 抓取的 PATH（缓存命中后并入 enhanced_dirs，按位置归入对应来源）
    #[allow(dead_code)]
    LoginShell,
    /// 应用进程继承的 PATH
    ProcessPath,
}

/// find_program 的命中结果
#[derive(Debug, Clone)]
pub struct ProgramHit {
    pub path: PathBuf,
    pub source: PathSource,
}

/// 抓取用的哨兵（前后各一，取中段可屏蔽 rc 文件往 stdout 打的字）
const ENV_SENTINEL: &str = "___AINONE_ENV_SEP___";

/// 不属于用户配置、注入子进程会误导的会话态变量
const ENV_SKIP: [&str; 4] = ["PWD", "OLDPWD", "SHLVL", "_"];

/// 登录 shell 环境缓存：Some(有效变量表) / None（抓取失败或未就绪，负缓存）
static LOGIN_SHELL_ENV: OnceLock<Option<HashMap<String, String>>> = OnceLock::new();

fn home() -> Option<PathBuf> {
    // POSIX 用 HOME；Windows 不设 HOME，只有 USERPROFILE（实测 GUI/WMI 启动的进程
    // 两者皆无 HOME，注册表 User/Machine 亦无该值）。HOME 优先——Git Bash / msys
    // 用户会显式设它，须尊重其选择；顺序颠倒会让那类用户的家目录被改写。
    for key in ["HOME", "USERPROFILE"] {
        if let Some(v) = std::env::var_os(key) {
            let p = PathBuf::from(v);
            if !p.as_os_str().is_empty() {
                return Some(p);
            }
        }
    }
    None
}

/// PATH 列表分隔符：Windows 是 `;`，其余平台是 `:`。
///
/// 这是本模块最容易写错的一处——Windows 的 PATH（如 `C:\a;C:\b`）按 `:` 切分会得到
/// `["C", "\a;C", "\b"]` 这类碎片，逐段 `is_dir()` 全部落空，**整个进程 PATH 被解析为空**。
/// 目标机实测：真实 PATH 32 段，按 `:` 切完只剩 1 个存活目录。
pub fn path_sep() -> char {
    if cfg!(windows) {
        ';'
    } else {
        ':'
    }
}

/// 分隔符归一化（`\` → `/`），供路径来源标签做字面量比较用。
/// Windows 路径用 `\`，而本模块的来源判据历史上写的是 `/.nvm/`、`/opt/homebrew` 一类字面量。
fn normalized(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// 目录存在才收进列表
fn push_if_dir(out: &mut Vec<PathBuf>, p: PathBuf) {
    if p.is_dir() {
        out.push(p);
    }
}

/// 展开 nvm 的各 node 版本 bin 目录，按目录名（版本号）倒序取最新，cap 32
fn nvm_bins(out: &mut Vec<PathBuf>) {
    let root = std::env::var("NVM_DIR")
        .map(PathBuf::from)
        .ok()
        .filter(|p| p.is_dir())
        .or_else(|| home().map(|h| h.join(".nvm")).filter(|p| p.is_dir()));
    let Some(root) = root else { return };
    let versions = root.join("versions").join("node");
    let Ok(entries) = std::fs::read_dir(&versions) else { return };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_by(|a, b| b.cmp(a)); // 倒序：v24 排在 v20 前
    for name in names.into_iter().take(32) {
        push_if_dir(out, versions.join(&name).join("bin"));
    }
}

/// 构造增强目录列表：增强目录在前、进程 PATH 在后（prepend 语义，
/// 解决 /usr/local/bin 旧版工具遮蔽 ~/.bun/bin 新版的问题）
pub fn enhanced_dirs() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let push = |out: &mut Vec<PathBuf>, p: PathBuf| {
        if !out.contains(&p) {
            push_if_dir(out, p);
        }
    };

    if let Some(h) = home() {
        // Windows 的 npm 全局落在 %APPDATA%\npm（不是 ~/.local/bin 的同位替换）
        #[cfg(windows)]
        for rel in [".local\\bin", ".bun\\bin", ".cargo\\bin", ".opencode\\bin"] {
            push(&mut out, h.join(rel));
        }
        #[cfg(windows)]
        if let Some(appdata) = std::env::var_os("APPDATA") {
            push(&mut out, PathBuf::from(appdata).join("npm"));
        }
        #[cfg(windows)]
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            // WinGet Links 是 Windows 包管理器安装的可执行 shim 落点
            push(&mut out, PathBuf::from(&local).join("Microsoft").join("WinGet").join("Links"));
            push(&mut out, PathBuf::from(&local).join("Programs"));
            push(&mut out, PathBuf::from(&local).join("Volta").join("bin"));
        }
        #[cfg(windows)]
        push(&mut out, h.join("scoop").join("shims"));

        #[cfg(unix)]
        for rel in ["bin", ".local/bin", ".bun/bin", ".cargo/bin", ".opencode/bin"] {
            push(&mut out, h.join(rel));
        }
        // nvm versions/*/bin
        let before = out.len();
        nvm_bins(&mut out);
        if out.len() > before {
            // nvm 命中后去重（nvm_bins 内部不去重）
            dedup_tail(&mut out, before);
        }
        // 其他版本管理器（Windows 的 Volta 落点在 LOCALAPPDATA，见上方）
        #[cfg(unix)]
        {
            push(&mut out, h.join(".volta/bin"));
            push(&mut out, h.join(".local/share/fnm/aliases/default/bin"));
            push(&mut out, h.join(".asdf/shims"));
        }
    }

    // 平台默认目录
    #[cfg(unix)]
    for p in [
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
    ] {
        push(&mut out, PathBuf::from(p));
    }
    // Windows：node 官方安装器的全局目录（npm.cmd 在此）与 Git 的 cmd 目录。
    // 不铺 System32——它本就在进程 PATH 上，最终会并入。
    #[cfg(windows)]
    for p in ["C:\\Program Files\\nodejs", "C:\\Program Files\\Git\\cmd"] {
        push(&mut out, PathBuf::from(p));
    }

    // login shell 抓取结果（缓存命中才展开，绝不阻塞）
    if let Some(path) = login_shell_path_cached() {
        for dir in path.split(path_sep()) {
            if dir.is_empty() {
                continue;
            }
            push(&mut out, PathBuf::from(dir));
        }
    }

    // 进程 PATH 放最后
    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(path_sep()) {
            if dir.is_empty() {
                continue;
            }
            push(&mut out, PathBuf::from(dir));
        }
    }
    out
}

/// 从 from 下标起按首现顺序去重（nvm_bins 已 push 过的目录避免与后续重复）
fn dedup_tail(out: &mut Vec<PathBuf>, from: usize) {
    let mut seen: Vec<PathBuf> = out[..from].to_vec();
    let head = out[..from].to_vec();
    let tail: Vec<PathBuf> = out[from..]
        .iter()
        .filter(|p| {
            if seen.contains(p) {
                false
            } else {
                seen.push((*p).clone());
                true
            }
        })
        .cloned()
        .collect();
    out.clear();
    out.extend(head);
    out.extend(tail);
}

/// 增强目录列表串成 PATH 字符串（P2 spawn env 注入用）
#[allow(dead_code)]
pub fn enhanced_path() -> String {
    enhanced_dirs()
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(&path_sep().to_string())
}

/// 注入子进程的登录 shell 环境（terminal / harness spawn 共用）。
///
/// 过滤掉会污染子进程的键，再由调用方按优先级叠加自己的 env：
///   - PATH：增强 PATH 已并入 login shell PATH，且带 nvm 展开与平台默认目录，更全
///   - TERM / COLORTERM：终端能力由**终端模拟器**声明，不是 shell 环境的职责。
///     实测无 TERM 时登录取到的就是缺失（zsh 不自设 TERM）；但用户 rc 里若有
///     `export TERM=dumb` 一类硬编码，注入过去会直接废掉着色——一律不带，
///     由 terminal_capability_env 统一补。
pub fn login_shell_env_for_child() -> HashMap<String, String> {
    let mut out: HashMap<String, String> = login_shell_env_cached()
        .map(|env| {
            env.iter()
                .filter(|(k, _)| !matches!(k.as_str(), "PATH" | "TERM" | "COLORTERM"))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    for (k, v) in terminal_capability_env() {
        out.insert(k, v);
    }
    out
}

/// 终端能力兜底：应用自身无 TERM 时声明 xterm-256color。
///
/// 打包版由 launchd 拉起，环境里没有 TERM；此时 zsh 查不到 terminfo，表现为
/// 不出彩色 + Backspace 退化成吐空格（实测：无 TERM 回显 `b' '`，有则 `b'\x08 \x08'`）。
/// 从终端跑 dev 时已继承真实 TERM，返回空——由用户的终端说了算，不覆盖。
/// 声明 xterm-256color 是准确的：渲染端就是 xterm.js 6，支持真彩色。
pub fn terminal_capability_env() -> Vec<(String, String)> {
    if std::env::var_os("TERM").is_some() {
        return Vec::new();
    }
    vec![
        ("TERM".to_string(), "xterm-256color".to_string()),
        ("COLORTERM".to_string(), "truecolor".to_string()),
    ]
}

/// 检查文件是否可执行（0o111 任一位置位）
/// 纯函数：可执行判定，输入是元数据而非路径（便于跨平台单测两个分支）。
///
/// - unix：必须是文件，且权限位含任一执行位（0o111）
/// - Windows：必须是文件且**非空**（见下）
fn executable_from_meta(is_file: bool, len: u64, mode: u32, windows: bool) -> bool {
    if !is_file {
        return false;
    }
    if windows {
        // 光 `is_file()` 不够：**0 字节文件会被误判为可执行**。
        // 真机实证（Windows 10 19045）：`C:\Windows\system32\npm` 是个 0 字节的普通文件
        // （Attributes=Archive、无重解析点、Target 为空），它排在进程 PATH 里
        // `C:\nvm4w\nodejs` 之前，于是 `find_program("npm")` 会命中它并返回；
        // 而 CreateProcess 跑它直接报「指定的可执行文件不是此操作系统平台的有效应用程序」，
        // 结果就是「找到了 npm，但用它装什么都失败」——最难查的一类。
        //
        // 用「非得有内容」而不是「后缀白名单」：白名单会误杀无扩展名的可执行，
        // 而空文件在任何平台上都不可能是可执行的。
        len > 0
    } else {
        mode & 0o111 != 0
    }
}

/// 检查文件是否可执行（0o111 任一位置位 / Windows 判非空文件）
fn is_executable(p: &Path) -> bool {
    let Ok(m) = std::fs::metadata(p) else {
        return false;
    };
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode()
    };
    // Windows（及非 unix 平台）无权限位，该值不被使用
    #[cfg(not(unix))]
    let mode = 0u32;
    executable_from_meta(m.is_file(), m.len(), mode, cfg!(windows))
}

/// 纯函数：由 PATHEXT 文本算出候选后缀顺序（便于跨平台单测）。
///
/// **原名优先，再按 PATHEXT 补后缀**——即 Windows 命令解析的惯例顺序。
///
/// 曾经为躲开一个诱饵把这顺序倒过来（后缀优先），结果在另一台机器上踩了新坑：
/// `claude` 在 npm 安装下同时存在两个垫片——
///   - `claude`（无扩展名，433B，bun 能执行 → 输出 `2.0.76 (Claude Code)`）
///   - `claude.cmd`（347B，**bun/node 都拒绝 spawn，报 EINVAL**）
/// 后缀优先会选中后者，桥拿到它去 spawn 必失败，表现为 `session/new` 返回
/// `RequestError: Internal error`（握手能过、一开会话就挂）。
/// `.cmd`/`.bat` 无法直接 spawn 是 CVE-2024-27980 之后 Node/bun 的硬限制
/// （必须 shell: true），故**不能把 .cmd 排在能执行的垫片之前**。
///
/// 那个诱饵（`C:\Windows\system32\npm`，0 字节）已由 `executable_from_meta`
/// 的「非空」判据挡掉，不需要靠调顺序——两处修复留一个正确的就够了。
///
/// POSIX：只有空串一项（原名），与改动前逐字一致。
fn suffix_order_from(pathext: &str, windows: bool) -> Vec<String> {
    if !windows {
        return vec![String::new()];
    }
    let mut found: Vec<String> = pathext
        .split(';')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.starts_with('.') && s.len() > 1)
        .collect();
    if found.is_empty() {
        // PATHEXT 缺失/异常时的默认集（Windows 的常规值）
        found = vec![".com".into(), ".exe".into(), ".bat".into(), ".cmd".into()];
    }
    // 原名在前，再补后缀
    let mut ordered = vec![String::new()];
    ordered.extend(found);
    ordered
}

/// 当前平台的候选后缀顺序（PATHEXT 语义）。
///
/// 为什么必须显式补：`CreateProcess` **不做 PATHEXT 展开**（只自动补 `.exe`），
/// 而 `find_program` 命中后拿到的路径会被直接用于 spawn。真机实测：
/// `app=npm` → `ERROR_FILE_NOT_FOUND(2)`，`app=C:\nvm4w\nodejs\npm.cmd` → 成功。
/// 若不补，`npm`/`codex`/`opencode` 这些 `.cmd` 程序在 Windows 上恒找不到。
fn exe_suffixes() -> Vec<String> {
    suffix_order_from(&std::env::var("PATHEXT").unwrap_or_default(), cfg!(windows))
}

/// 程序名是否已带 PATHEXT 里的后缀（带则不再追加，避免 `claude.exe.exe`）
fn has_exe_suffix(program: &str) -> bool {
    let lower = program.to_ascii_lowercase();
    [".com", ".exe", ".bat", ".cmd", ".ps1"]
        .iter()
        .any(|s| lower.ends_with(s))
}

/// 纯函数：裸程序名的候选文件名（原名优先，再按后缀表逐个补）。
///
/// 程序名已带后缀（`claude.exe`）时只返回原名——否则会拼出 `claude.exe.exe`。
/// 抽成纯函数是为了让 PATHEXT 这段核心逻辑可跨平台单测（注入后缀表），
/// 而不必依赖真机上是否恰好装了某个程序。
fn candidate_names(program: &str, suffixes: &[String]) -> Vec<String> {
    if has_exe_suffix(program) {
        return vec![program.to_string()];
    }
    suffixes
        .iter()
        .map(|suf| {
            if suf.is_empty() {
                program.to_string()
            } else {
                format!("{program}{suf}")
            }
        })
        .collect()
}

/// 纯函数：该入参是否「用户明确了路径」而非「待 PATH 检索的程序名」。
///
/// Windows 上必须同时认 `\`：只看 `/` 会把 `C:\Users\x\claude.exe`、
/// `.\claude.exe` 误当作裸程序名，转而去 PATH 里找一个叫这串字符的文件。
/// POSIX 上 `\` 是合法的文件名字符（如 `foo\bar`），加进去会让原本走 PATH 的
/// 名字变成「明确路径」——故按平台分开，**POSIX 判据与改动前逐字一致**。
fn looks_like_explicit_path(program: &str) -> bool {
    if cfg!(windows) {
        program.contains('/') || program.contains('\\') || Path::new(program).is_absolute()
    } else {
        program.contains('/')
    }
}

/// 在增强 PATH 上查找程序，返回绝对路径与命中来源。
/// 绝对/相对路径直接返回（用户在设置里填了明确路径）。
pub fn find_program(program: &str) -> Option<ProgramHit> {
    if looks_like_explicit_path(program) {
        let p = PathBuf::from(program);
        return is_executable(&p).then(|| ProgramHit { path: p, source: PathSource::ProcessPath });
    }
    let names = candidate_names(program, &exe_suffixes());
    // 相同文件名可在多个来源命中，按 enhanced_dirs 顺序取第一个（即增强优先级）；
    // 同一目录内原名优先于补后缀（POSIX 上后缀表只有空串，行为与改动前一致）
    for (idx, dir) in enhanced_dirs().iter().enumerate() {
        for name in &names {
            let candidate = dir.join(name);
            if is_executable(&candidate) {
                let source = source_at(idx, dir);
                return Some(ProgramHit { path: candidate, source });
            }
        }
    }
    None
}

/// 按 enhanced_dirs 的下标区间粗分来源（展示用，够用即可）
fn source_at(idx: usize, dir: &Path) -> PathSource {
    // 判据里的字面量历史上写的是 POSIX 形态；Windows 路径用 `\`，
    // 故先归一分隔符，再对字面量做大小写不敏感比较。
    let s = normalized(dir);
    let lower = s.to_ascii_lowercase();
    if lower.contains("/.nvm/") || lower.contains("/nvm/") {
        PathSource::Nvm
    } else if lower.contains("/.volta/") || lower.contains("/fnm") || lower.contains("/.asdf/") {
        PathSource::VersionManager
    } else if lower.starts_with("/opt/homebrew")
        || lower.starts_with("/usr/local")
        || lower.starts_with("/program files")
        || lower.contains("/microsoft/winget/")
    {
        PathSource::PlatformDefault
    } else if home().is_some_and(|h| dir.starts_with(&h)) {
        PathSource::Home
    } else if idx < 12 {
        PathSource::Home
    } else {
        PathSource::ProcessPath
    }
}

/// 后台抓取 login shell 全量环境（启动时调用一次，永不阻塞）。
/// `$SHELL -l -i -c '<哨兵包裹的 env>'`，8s 超时 kill；见 fetch_login_shell_env。
pub fn fetch_login_shell_env_async() {
    std::thread::spawn(|| {
        let result = fetch_login_shell_env();
        let _ = LOGIN_SHELL_ENV.set(result);
    });
}

/// 读缓存：未就绪/抓取失败返回 None（调用方跳过，不触发抓取）
pub fn login_shell_env_cached() -> Option<&'static HashMap<String, String>> {
    LOGIN_SHELL_ENV.get().and_then(|o| o.as_ref())
}

/// 读缓存里的 PATH（未就绪/抓取失败/无 PATH 返回 None）
pub fn login_shell_path_cached() -> Option<&'static str> {
    login_shell_env_cached()?.get("PATH").map(String::as_str)
}

/// 抓取登录 shell 的全量环境变量。
///
/// 为什么抓全量而不是只抓 PATH：打包版（launchd 拉起的 .app）只继承 12 个变量，
/// `~/.zshrc` 的 export 一个都拿不到——终端里 Claude Code 不出彩色（无 TERM）、
/// Backspace 变空格（zsh ZLE 查不到 terminfo 退化成吐空格）、Skill 读不到
/// OPENAI_API_KEY 等，全是这一个根因。
///
/// 命令构造（三点都有实测依据）：
///   - `-l -i`：login 读 zprofile/profile，interactive 读 zshrc/bashrc
///   - 哨兵包裹：rc 里常有 echo，中段取值屏蔽污染
///   - 显式 source .bashrc：bash 只在**非**登录的交互 shell 读 bashrc，登录时读的是
///     .bash_profile（且它未必 source bashrc，实测此场景 bashrc 变量全丢）；
///     `[ -n "$BASH_VERSION" ]` 保证 zsh/sh 下短路，零影响
fn fetch_login_shell_env() -> Option<HashMap<String, String>> {
    // Windows 无 POSIX 登录 shell 语义：SHELL 可能被设为 cmd.exe（目标机 SSH 会话实测
    // 就是 `SHELL=c:\windows\system32\cmd.exe`），而 `-l -i -c`、`env`、哨兵解析全部不成立。
    // 不门控会白起一个进程、白弹一个控制台窗口，再以解析失败告终。
    if cfg!(windows) {
        return None;
    }
    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty())?;
    let script = format!(
        r#"[ -n "$BASH_VERSION" ] && [ -f "$HOME/.bashrc" ] && . "$HOME/.bashrc" >/dev/null 2>&1; echo -n "{s}"; env; echo -n "{s}""#,
        s = ENV_SENTINEL
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let mut child = std::process::Command::new(&shell)
        .args(["-l", "-i", "-c", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        // 与 Tauri fix-path-env-rs 同样的保险：禁掉 Oh My Zsh 自动更新一类会卡住的东西
        .env("DISABLE_AUTO_UPDATE", "true")
        .spawn()
        .ok()?;
    let pid = child.id();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = String::new();
        if let Some(mut out) = child.stdout.take() {
            let _ = out.read_to_string(&mut buf);
        }
        let _ = child.wait();
        let _ = tx.send(buf);
    });
    let output = rx
        .recv_timeout(std::time::Duration::from_secs(8))
        .or_else(|_| {
            // 超时：杀掉子进程（不含孙进程，够用；zshrc 卡死场景已兜住）
            kill_by_pid(pid);
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        })
        .ok()?;
    match parse_shell_env(&output) {
        Some(env) => Some(env),
        None => {
            log::warn!(
                "[env_path] login shell env 输出非法，忽略: {:?}",
                output.chars().take(80).collect::<String>()
            );
            None
        }
    }
}

/// 超时兜底：按 pid 终止子进程（不含孙进程，够用）。
///
/// 为什么不用 `std::process::Child::kill()`：`child` 已被 move 进读 stdout 的线程并
/// 在那里 `wait()`，主线程要拿它得加 `Arc<Mutex<..>>`，而 `wait()` 持锁会阻塞到进程结束——
/// 正是超时场景下最坏的选择。按 pid 外部终止反而是这里最直接的形态。
///
/// Windows 分支是**防御性**的：`fetch_login_shell_env` 已在 Windows 提前返回，
/// 当前走不到这里；但若将来放开（例如支持 Git Bash 的抓取），Windows 没有 `kill`
/// 命令，留着旧写法会静默失败并泄漏进程。
pub(crate) fn kill_by_pid(pid: u32) {
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("kill").arg(pid.to_string()).output();
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"]);
        // 兜底路径同样要抑制控制台窗口（taskkill 是控制台程序）
        cmd.creation_flags(crate::NO_WINDOW_FLAG);
        let _ = cmd.output();
    }
}

/// 从哨兵包裹的 `env` 输出里解析变量表。
/// 哨兵缺失或段内无合法条目 → None（调用方记负缓存，不再重试）。
fn parse_shell_env(raw: &str) -> Option<HashMap<String, String>> {
    // 交互 shell 可能吐 ANSI 转义（提示符），先剥掉再找哨兵
    let cleaned = strip_ansi(raw);
    let mut parts = cleaned.split(ENV_SENTINEL);
    parts.next()?; // 前哨兵之前的引导内容（rc 的 echo 等）丢弃
    let body = parts.next()?;

    let env: HashMap<String, String> = body
        .lines()
        .filter_map(|line| {
            let line = line.trim_end_matches(['\r', '\n']);
            let (key, value) = line.split_once('=')?;
            // 合法键名 + 非会话态变量
            let mut chars = key.chars();
            let head_ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
            let tail_ok = chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !head_ok || !tail_ok || ENV_SKIP.contains(&key) {
                return None;
            }
            Some((key.to_string(), value.to_string()))
        })
        .collect();

    // 至少要有 PATH 才算抓成功（空的 env 输出说明 shell 根本没起来）
    if env.contains_key("PATH") {
        Some(env)
    } else {
        None
    }
}

/// 剥掉 ANSI 转义序列（CSI 与两字符 ESC 序列）。只服务本模块的解析，不做通用实现。
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            // CSI: ESC [ ... 终结于 0x40-0x7E
            Some('[') => {
                for n in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&n) {
                        break;
                    }
                }
            }
            // 其余两字符序列（如 ESC ( B）：吞掉紧随的一个字符
            Some(_) => {}
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_executable_and_find_by_path() {
        // 明确的绝对路径（各平台取一个必然存在的可执行）
        #[cfg(unix)]
        let (exe, dir_path) = ("/bin/sh", "/tmp");
        #[cfg(windows)]
        let (exe, dir_path) = (r"C:\Windows\System32\cmd.exe", r"C:\Windows");
        let hit = find_program(exe).expect("系统可执行文件应可找到");
        assert_eq!(hit.path, PathBuf::from(exe));
        // 目录不可执行
        assert!(find_program(dir_path).is_none() || Path::new(dir_path).is_file());
        assert!(find_program("/nonexistent/no-such-bin").is_none());
    }

    /// PATH 分隔符：Windows `;`、其余 `:`。这条错了会让整条 PATH 解析为空。
    #[test]
    fn test_path_sep_per_platform() {
        #[cfg(windows)]
        assert_eq!(path_sep(), ';');
        #[cfg(not(windows))]
        assert_eq!(path_sep(), ':');
    }

    /// 可执行判定：**Windows 上空文件不算**（真机诱饵 `C:\Windows\system32\npm`
    /// 是 0 字节文件，会遮蔽后面真正的 `npm.cmd`）；unix 上仍按执行位。
    #[test]
    fn test_executable_rejects_empty_file_on_windows() {
        // Windows 分支：非空才行
        assert!(!executable_from_meta(true, 0, 0, true), "0 字节文件不得判为可执行");
        assert!(executable_from_meta(true, 1, 0, true));
        assert!(!executable_from_meta(false, 100, 0, true), "目录不算");
        // POSIX 分支：看权限位，空文件只要有执行位仍然可执行（如空脚本）
        assert!(executable_from_meta(true, 0, 0o755, false));
        assert!(!executable_from_meta(true, 100, 0o644, false), "无执行位");
        assert!(!executable_from_meta(false, 100, 0o755, false), "目录不算");
    }

    /// 后缀顺序是 R1 的核心：Windows 上后缀在前（躲无扩展名诱饵）、原名垫底；
    /// POSIX 只有原名（与改动前逐字一致）。
    #[test]
    fn test_suffix_order_windows_prefers_bare_name() {
        // **原名优先**，再按 PATHEXT 补后缀（Windows 命令解析惯例）。
        // 顺序倒过来会选中 npm 的 `claude.cmd`——它无法被 spawn（EINVAL），
        // 真机表现为 session/new 报 RequestError: Internal error。
        let order = suffix_order_from(".COM;.EXE;.BAT;.CMD", true);
        assert_eq!(order, vec!["", ".com", ".exe", ".bat", ".cmd"]);
        assert!(order.first().unwrap().is_empty(), "首项必须是原名");

        // PATHEXT 缺失/异常 → 退默认集，仍原名在前
        let fallback = suffix_order_from("", true);
        assert_eq!(fallback, vec!["", ".com", ".exe", ".bat", ".cmd"]);
        let garbage = suffix_order_from(";;;junk;.", true);
        assert_eq!(garbage, vec!["", ".com", ".exe", ".bat", ".cmd"]);

        // 大小写归一（真机 PATHEXT 是大写）
        assert!(suffix_order_from(".EXE", true).contains(&".exe".to_string()));
    }

    /// 回归：可执行的「无扩展名垫片」必须排在 `.cmd` 之前被选中。
    /// 真机现场——npm 装的 claude 同时有两个垫片，只有前一个能跑。
    #[test]
    fn test_bare_shim_wins_over_cmd_shim() {
        let order = suffix_order_from(".COM;.EXE;.BAT;.CMD", true);
        let names = candidate_names("claude", &order);
        assert_eq!(names[0], "claude", "应先试无扩展名垫片（bun 能执行）");
        let cmd_pos = names.iter().position(|n| n == "claude.cmd").unwrap();
        assert!(cmd_pos > 0, "`.cmd` 不能排在原名之前（Node/bun 无法 spawn 它）");
    }

    #[test]
    fn test_suffix_order_posix_is_bare_name_only() {
        assert_eq!(suffix_order_from(".EXE;.CMD", false), vec![String::new()]);
        assert_eq!(suffix_order_from("", false), vec![String::new()]);
    }

    /// 裸程序名 → 候选文件名：原名优先，再按后缀表补。
    /// 这是 R1（`find_program` 不补 PATHEXT）的核心逻辑，注入后缀表后可跨平台单测。
    #[test]
    fn test_candidate_names_appends_suffixes_in_order() {
        let sufs = vec![String::new(), ".exe".into(), ".cmd".into()];
        assert_eq!(
            candidate_names("claude", &sufs),
            vec!["claude".to_string(), "claude.exe".into(), "claude.cmd".into()]
        );
        // POSIX 形态：只补空串 → 与改动前行为逐字一致
        assert_eq!(
            candidate_names("claude", &[String::new()]),
            vec!["claude".to_string()]
        );
    }

    /// 程序名已带后缀时不再追加（否则拼出 `claude.exe.exe`）
    #[test]
    fn test_candidate_names_no_double_suffix() {
        let sufs = vec![String::new(), ".exe".into(), ".cmd".into()];
        assert_eq!(candidate_names("claude.exe", &sufs), vec!["claude.exe".to_string()]);
        assert_eq!(candidate_names("npm.cmd", &sufs), vec!["npm.cmd".to_string()]);
        // 大小写不敏感（Windows 上 PATHEXT 常为大写，程序名可能小写）
        assert_eq!(candidate_names("Claude.EXE", &sufs), vec!["Claude.EXE".to_string()]);
    }

    #[test]
    fn test_enhanced_dirs_includes_platform_defaults() {
        let dirs = enhanced_dirs();
        #[cfg(unix)]
        assert!(
            // mac: /opt/homebrew/bin 或 /usr/local/bin；linux CI: /usr/local/bin
            dirs.iter().any(|d| d.ends_with("/usr/local/bin") || d.ends_with("/opt/homebrew/bin")),
            "dirs = {dirs:?}"
        );
        #[cfg(windows)]
        assert!(
            // Windows 分支的「平台默认目录」= 系统级程序目录（存在才收）
            dirs.iter().any(|d| d.ends_with("nodejs") || d.ends_with("cmd")),
            "dirs = {dirs:?}"
        );
    }

    #[test]
    fn test_enhanced_dirs_starts_with_home_dirs() {
        let Some(h) = home() else {
            return; // 无家目录（罕见）时跳过
        };
        let dirs = enhanced_dirs();
        // 用 Path::ends_with 做分量比较：`\` 与 `/` 由平台各自解释，
        // 避免字符串后缀在 Windows 上因分隔符不同而漏判
        #[cfg(unix)]
        let rel = ".local/bin";
        #[cfg(windows)]
        let rel = r".local\bin";
        assert!(
            dirs.iter().any(|d| d.ends_with(rel) || d.starts_with(&h)),
            "家目录派生目录应进列表: dirs = {dirs:?}"
        );
    }

    #[test]
    fn test_enhanced_path_joins_with_platform_sep() {
        let path = enhanced_path();
        assert!(!path.is_empty());
        assert!(path.contains(path_sep()));
        assert!(!path.contains('\n'));
    }

    /// 分隔符用错的反向断言：POSIX 上拼出的 PATH 不得含 `;`。
    /// （Windows 不能这样反向断言——盘符 `C:\` 里天生带 `:`，无法据此判断。）
    #[test]
    #[cfg(unix)]
    fn test_enhanced_path_has_no_windows_sep_on_unix() {
        assert!(!enhanced_path().contains(';'));
    }

    #[test]
    fn test_dedup_tail() {
        let mut v = vec![PathBuf::from("/a"), PathBuf::from("/b")];
        v.push(PathBuf::from("/a"));
        v.push(PathBuf::from("/c"));
        dedup_tail(&mut v, 2);
        assert_eq!(v, vec![PathBuf::from("/a"), PathBuf::from("/b"), PathBuf::from("/c")]);
    }

    /// 造一段带哨兵的 shell 输出（模拟 `echo -n SEP; env; echo -n SEP`）
    fn wrapped(body: &str) -> String {
        format!("{ENV_SENTINEL}{body}{ENV_SENTINEL}")
    }

    #[test]
    fn test_parse_shell_env_normal() {
        let raw = wrapped("PATH=/usr/bin:/bin\nHOME=/Users/x\nOPENAI_API_KEY=sk-1\n");
        let env = parse_shell_env(&raw).expect("应解析成功");
        assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin:/bin"));
        assert_eq!(env.get("OPENAI_API_KEY").map(String::as_str), Some("sk-1"));
    }

    #[test]
    fn test_parse_shell_env_value_may_contain_equals() {
        // 值里含 '=' 不能被截断（split_once 语义）
        let raw = wrapped("PATH=/usr/bin\nBASE=https://x/v1?a=b\n");
        let env = parse_shell_env(&raw).expect("应解析成功");
        assert_eq!(env.get("BASE").map(String::as_str), Some("https://x/v1?a=b"));
    }

    #[test]
    fn test_parse_shell_env_filters_rc_noise() {
        // 哨兵之外是 rc 的输出（欢迎语、提示符），段内混入非 KEY=VALUE 行也要滤掉
        let raw = format!(
            "Welcome to zsh!\n[1m%~[0m{ENV_SENTINEL}PATH=/usr/bin\nnot-a-var\n\nalso bad =value\nZ=1\n{ENV_SENTINEL}bye\n"
        );
        let env = parse_shell_env(&raw).expect("应解析成功");
        assert_eq!(env.len(), 2, "只应留下 PATH 与 Z: {env:?}");
        assert!(env.contains_key("PATH") && env.contains_key("Z"));
    }

    #[test]
    fn test_parse_shell_env_strips_ansi() {
        // 交互 shell 的提示符转义不能干扰解析
        let raw = format!("\u{1b}[1m\u{1b}[7m%\u{1b}[27m{ENV_SENTINEL}PATH=/usr/bin\u{1b}[0m\nFOO=bar\n{ENV_SENTINEL}");
        let env = parse_shell_env(&raw).expect("应解析成功");
        assert_eq!(env.get("FOO").map(String::as_str), Some("bar"));
        assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
    }

    #[test]
    fn test_parse_shell_env_skips_session_vars() {
        // 会话态变量注入子进程会误导（PWD 指向应用启动目录等）
        let raw = wrapped("PATH=/usr/bin\nPWD=/somewhere\nOLDPWD=/old\nSHLVL=3\n_=/usr/bin/env\n");
        let env = parse_shell_env(&raw).expect("应解析成功");
        assert_eq!(env.len(), 1, "只应留下 PATH: {env:?}");
        for k in ENV_SKIP {
            assert!(!env.contains_key(k), "{k} 应被剔除");
        }
    }

    #[test]
    fn test_parse_shell_env_rejects_bad_output() {
        // 缺哨兵（shell 没起来 / 被 rc 卡死）→ None，调用方记负缓存
        assert!(parse_shell_env("PATH=/usr/bin\n").is_none());
        // 有哨兵但段内为空 → None
        assert!(parse_shell_env(&wrapped("")).is_none());
        // 有变量但没有 PATH → 视为无效（PATH 是抓取成功的最低标志）
        assert!(parse_shell_env(&wrapped("FOO=1\n")).is_none());
    }

    #[test]
    fn test_login_shell_env_for_child_excludes_terminal_caps() {
        // TERM/COLORTERM 由 terminal_capability_env 统一决定，不随 rc 透传
        // （用户 rc 里的 `export TERM=dumb` 会直接废掉子进程着色）
        let child = login_shell_env_for_child();
        assert!(!child.contains_key("PATH"), "PATH 由调用方的 enhanced_path 负责");
        assert!(!child.contains_key("TERM"));
        assert!(!child.contains_key("COLORTERM"));
        for k in ENV_SKIP {
            assert!(!child.contains_key(k), "{k} 应被剔除");
        }
    }

    #[test]
    fn test_terminal_capability_env_follows_process_term() {
        let caps = terminal_capability_env();
        if std::env::var_os("TERM").is_some() {
            // 进程已有 TERM（如从终端启动）→ 不覆盖，交还给真实终端
            assert!(caps.is_empty(), "进程有 TERM 时不应注入兜底");
        } else {
            let map: HashMap<_, _> = caps.into_iter().collect();
            assert_eq!(map.get("TERM").map(String::as_str), Some("xterm-256color"));
            assert_eq!(map.get("COLORTERM").map(String::as_str), Some("truecolor"));
        }
    }

    /// 端到端抓取冒烟：真起一次登录 shell，验证整条管线（命令构造 → 解析 → 过滤）。
    /// 用 `cargo test -- --ignored` 手动跑（会起交互 shell，不进 CI 默认集）。
    #[test]
    #[ignore = "起交互式登录 shell，耗时且依赖本机配置"]
    fn smoke_real_fetch() {
        let env = fetch_login_shell_env().expect("登录 shell 抓取应成功");
        println!("抓到 {} 个变量", env.len());
        for k in ["PATH", "OPENAI_API_KEY", "OPENAI_API_BASE", "BUN_INSTALL", "LANG"] {
            let shown = env.get(k).map(|s| s.chars().take(50).collect::<String>());
            println!("  {k} = {shown:?}");
        }
        assert!(env.contains_key("PATH"), "PATH 必须抓到");
        assert!(env.len() > 5, "只抓到 {} 个变量，明显偏少", env.len());
        for k in ENV_SKIP {
            assert!(!env.contains_key(k), "{k} 应被剔除");
        }
    }
}
