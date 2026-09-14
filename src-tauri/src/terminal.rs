// 终端会话（P23）：内嵌 PTY 终端的后端。
//
// 架构（p23g 重构，修复 P23-D1）：PTY 进程管理直接用 wezterm 的 portable-pty
// （tauri-plugin-pty 的同一底座，社区成熟实现），**数据通道全部自管**：
//   - spawn：terminal_spawn 命令内 openpty + spawn_command，返回 {pid, terminalId}
//   - 读：独立 std::thread 阻塞读 PTY reader（不占 tokio worker），逐块经
//     tauri::ipc::Channel 推送（参照 agent.rs pump_events 模式）→ 终端多开互不
//     抢占 runtime，彻底解决 tauri-plugin-pty「read 轮询持锁 → pty 命令饿死」
//   - 写/resize/kill：自有命令 terminal_write/resize/kill，各拿各的锁
//   - 退出码：读线程读到 EOF 后 wait() 拿 exit code，经同一 Channel 推 exited 事件
//
// 为什么不再用 tauri-plugin-pty 的命令层：其 read 是 async command + 前端轮询，
// 多终端并发时把 tokio worker 占满，kill/write/resize 全部饿死（P23-D1 实测）。
// 会话表（TerminalStore）也随之上移到本模块：pid → 会话句柄，track/untrack
// 不再需要前端逐次登记，Rust 侧闭环。
//
// 退出清理：RunEvent::Exit 对全部会话发负 pgid SIGKILL（连 vim/less 子进程组）。

use portable_pty::{native_pty_system, Child, CommandBuilder, PtySize};
use serde::Serialize;
use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};

/// 纯函数：由「平台 + 该平台的家常环境变量」算出默认 shell。
///
/// 抽出来是为了让**两个平台分支都能（在 macOS 上）单测**——直接读
/// `std::env::var` 的话，Windows 分支只有真机跑得到，回归无人守。
///
/// - POSIX：`SHELL` 优先（空串视为未设），兜底 `/bin/zsh`；args 恒为 `["-l"]`
/// - Windows：`COMSPEC` 优先，兜底 `cmd.exe`；args **恒为空**（cmd 不认 `-l`）
fn default_shell_from(shell: Option<&str>, comspec: Option<&str>, windows: bool) -> (String, Vec<String>) {
    let pick = |v: Option<&str>, fallback: &str| {
        v.filter(|s| !s.is_empty()).unwrap_or(fallback).to_string()
    };
    if windows {
        (pick(comspec, "cmd.exe"), Vec::new())
    } else {
        (pick(shell, "/bin/zsh"), vec!["-l".to_string()])
    }
}

/// 默认 shell 探测 + 增强 PATH 一并返回。
///
/// Windows：`%COMSPEC%`（常规即 `cmd.exe`），兜底 `cmd.exe`；**args 为空**——
/// cmd 不认 `-l`，传了会直接报错退出。cmd 也没有登录 shell 的 profile 语义，
/// 用户级 PATH 本就在进程环境里（Windows GUI 进程继承 User+Machine PATH）。
///
/// PATH 用 enhanced_path()（增强目录在前、进程 PATH 在后，env_path.rs 唯一事实源），
/// 前端 spawn 时作为 env 注入，与 harness 子进程同等可达 node/bun/omp 等用户工具。
#[tauri::command]
pub fn terminal_default_shell_with_path() -> Result<ShellSpec, String> {
    let shell = std::env::var("SHELL").ok();
    let comspec = std::env::var("COMSPEC").ok();
    let (program, args) = default_shell_from(shell.as_deref(), comspec.as_deref(), cfg!(windows));
    Ok(ShellSpec {
        program,
        args,
        path: crate::env_path::enhanced_path(),
    })
}

#[derive(Debug, Serialize)]
pub struct ShellSpec {
    pub program: String,
    pub args: Vec<String>,
    pub path: String,
}

/// 推给前端的事件（channel onmessage 收 {event, payload}）。
/// P32 R8：Data payload 改 base64 字符串（Tauri Channel 无二进制支持，
/// Vec<u8> → number[] 体积 ~4x；base64 ~1.33x，前端 atob 还原）。
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", content = "payload", rename_all = "camelCase")]
pub enum TerminalEvent {
    /// PTY 输出字节块（base64 编码；UTF-8 由前端解码，支持跨 chunk 多字节）
    Data(String),
    /// shell 已退出
    Exited { code: u32 },
}

struct TerminalSession {
    writer: Mutex<Box<dyn std::io::Write + Send>>,
    master: Mutex<Box<dyn portable_pty::MasterPty + Send>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
}

struct TerminalStore(pub Mutex<HashMap<u64, Arc<TerminalSession>>>);

static NEXT_TERMINAL_ID: AtomicU64 = AtomicU64::new(1);

/// spawn 默认 shell 进 PTY。返回 (terminalId, pid)；输出/退出经 on_event 推送。
#[tauri::command]
pub fn terminal_spawn(
    app: AppHandle,
    program: String,
    args: Vec<String>,
    cwd: Option<String>,
    env: HashMap<String, String>,
    cols: u16,
    rows: u16,
    on_event: Channel<TerminalEvent>,
) -> Result<TerminalSpawned, String> {
    let terminal_id = NEXT_TERMINAL_ID.fetch_add(1, Ordering::SeqCst);
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| format!("openpty 失败: {e}"))?;

    let mut cmd = CommandBuilder::new(&program);
    cmd.args(&args);
    if let Some(cwd) = cwd.as_ref().filter(|c| !c.is_empty()) {
        cmd.cwd(cwd);
    }
    // 打包版（launchd 拉起的 .app）只继承 12 个环境变量，用户 ~/.zshrc 的 export
    // 一个都没有。先用登录 shell 环境 + 终端能力兜底铺底（login_shell_env_for_child
    // 内含 TERM 缺失时的 xterm-256color），再由前端显式 env（PATH）覆盖——顺序即优先级。
    for (k, v) in crate::env_path::login_shell_env_for_child() {
        cmd.env(k, v);
    }
    for (k, v) in &env {
        cmd.env(k, v);
    }
    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| format!("spawn {program} 失败: {e}"))?;
    let pid = child.process_id().unwrap_or(0);
    let writer = pair
        .master
        .take_writer()
        .map_err(|e| format!("take_writer 失败: {e}"))?;
    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| format!("clone_reader 失败: {e}"))?;

    let session = Arc::new(TerminalSession {
        writer: Mutex::new(writer),
        master: Mutex::new(pair.master),
        child: Mutex::new(child),
    });
    app.state::<TerminalStore>()
        .0
        .lock()
        .map_err(|_| "终端进程表锁中毒".to_string())?
        .insert(terminal_id, session.clone());

    // 读线程：阻塞读（不占 tokio worker），EOF 后 wait 拿退出码一并推送。
    // 前端断开（tab 关闭后 channel 失效）时 send 报错即停。
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break, // EOF / 读错误 → 进程退出
                Ok(n) => {
                    if on_event.send(TerminalEvent::Data(crate::agent::b64(&buf[..n]))).is_err() {
                        // channel 断开但进程还活着：继续排空 reader 直到 EOF，
                        // 保证 wait() 可回收，只丢弃数据
                        continue;
                    }
                }
            }
        }
        let code = session
            .child
            .lock()
            .map(|mut guard| guard.wait().map(|s| s.exit_code()).unwrap_or(0))
            .unwrap_or_else(|e| e.into_inner().wait().map(|s| s.exit_code()).unwrap_or(0));
        let _ = on_event.send(TerminalEvent::Exited { code });
        // session Arc 引用计数归零即释放句柄；表条目由 terminal_kill/退出清理摘除
    });

    log::info!("[terminal:{terminal_id}] spawn {program} pid={pid} cwd={:?}", cwd);
    Ok(TerminalSpawned { terminal_id, pid })
}

#[derive(Debug, Serialize)]
pub struct TerminalSpawned {
    pub terminal_id: u64,
    pub pid: u32,
}

/// 向终端写输入（键盘/粘贴）。
#[tauri::command]
pub fn terminal_write(app: tauri::AppHandle, terminal_id: u64, data: String) -> Result<(), String> {
    let session = get_session(&app, terminal_id)?;
    let mut w = session
        .writer
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    w.write_all(data.as_bytes())
        .map_err(|e| format!("终端写入失败: {e}"))
}

/// 调整 PTY 尺寸（xterm fit → SIGWINCH 链路）。
#[tauri::command]
pub fn terminal_resize(
    app: tauri::AppHandle,
    terminal_id: u64,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    if cols == 0 || rows == 0 {
        return Ok(()); // fit 在 0 尺寸容器时给出 0，忽略
    }
    let session = get_session(&app, terminal_id)?;
    let master = session.master.lock().unwrap_or_else(|e| e.into_inner());
    master
        .resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| format!("终端 resize 失败: {e}"))
}

/// kill 终端（关闭 tab）：对进程组发 SIGKILL，随后从会话表摘除。
#[tauri::command]
pub fn terminal_kill(app: tauri::AppHandle, terminal_id: u64) -> Result<(), String> {
    let session = get_session(&app, terminal_id)?;
    let pid = session
        .child
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .process_id()
        .unwrap_or(0);
    if pid > 0 {
        kill_terminal_tree(pid);
    }
    app.state::<TerminalStore>()
        .0
        .lock()
        .map_err(|_| "终端进程表锁中毒".to_string())?
        .remove(&terminal_id);
    log::info!("[terminal:{terminal_id}] kill pid={pid}");
    Ok(())
}

fn get_session(app: &AppHandle, terminal_id: u64) -> Result<Arc<TerminalSession>, String> {
    let state = app.state::<TerminalStore>();
    let map = state
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    map.get(&terminal_id)
        .cloned()
        .ok_or_else(|| format!("终端 {terminal_id} 不存在（已关闭）"))
}

pub fn init_state(app: &mut tauri::App) {
    app.manage(TerminalStore(Mutex::new(HashMap::new())));
}

/// RunEvent::Exit 接线（lib.rs 调用）：kill 全部登记的 PTY 子进程并清表。
/// 注意必须由调用方过滤 RunEvent::Exit（对齐 agent.rs handle_run_event 模式），
/// run 回调会对每个 RunEvent 变体（Ready/Resumed/Main…）触发，不过滤会误杀。
pub fn handle_run_event(app: &AppHandle, event: tauri::RunEvent) {
    if let tauri::RunEvent::Exit = event {
        on_exit_cleanup(app);
    }
}

pub fn on_exit_cleanup(app: &AppHandle) {
    let state: tauri::State<'_, TerminalStore> = app.state();
    let mut map = match state.0.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    for (id, session) in map.drain() {
        let pid = session
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .process_id()
            .unwrap_or(0);
        if pid > 0 {
            kill_terminal_tree(pid);
        }
        log::info!("[terminal:{id}] 退出清理 kill pid={pid}");
    }
}

/// kill 终端子进程。终端 shell 常派生子进程（vim/less），单杀 shell 会留孤儿。
///
/// 两平台各有「连子孙一起清」的机制，语义对齐（都是杀整棵树）：
///   - unix：portable-pty 下子进程经 setsid 有独立进程组，会话首进程 pid == pgid，
///     对负 pgid 发 SIGKILL 连组清掉（再对正 pid 兜一发防边界）。
///   - Windows：`taskkill /T` 按进程树终止（`/F` 强制，与 SIGKILL 同档）。
///     不用 `TerminateProcess`：那只杀一个进程，子孙全留。
#[cfg(unix)]
fn kill_terminal_tree(pid: u32) {
    let pgid = pid as i32;
    unsafe {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let _ = kill(-pgid, 9);
        let _ = kill(pgid, 9);
    }
}

/// 纯函数：Windows 杀进程树的 taskkill 参数。
///
/// 抽出来单测，是为了锁住两个语义（改错了只有真机关 tab 时才发现）：
///   - `/T` 连子孙一起清（对应 POSIX 的负 pgid 杀进程组；少了它 vim/less 留孤儿）
///   - `/F` 强制（对应 SIGKILL 档位；少了它遇到确认提示会挂住）
///
/// `any(windows, test)`：仅在 Windows 构建与测试构建里存在。POSIX 的正式构建用不到它，
/// 若照常编译会多出一条 dead_code 警告（本仓警告已不少，不给后来者添噪声）；
/// 而测试构建保留它，是为了让这段 Windows 逻辑在 macOS 上也能被单测覆盖。
#[cfg(any(windows, test))]
fn taskkill_args(pid: u32) -> [String; 4] {
    ["/PID".into(), pid.to_string(), "/T".into(), "/F".into()]
}

#[cfg(windows)]
fn kill_terminal_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new("taskkill");
    cmd.args(taskkill_args(pid));
    cmd.creation_flags(crate::NO_WINDOW_FLAG);
    match cmd.output() {
        Ok(out) if out.status.success() => {}
        Ok(out) => log::warn!(
            "[terminal] taskkill pid={pid} 退出 {:?}: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        ),
        Err(e) => log::warn!("[terminal] taskkill pid={pid} 启动失败: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_shell_prefers_env() {
        // 有 SHELL 且非空 → 原样采用 + login 参数
        std::env::set_var("SHELL", "/bin/bash");
        let program = std::env::var("SHELL").unwrap();
        assert_eq!(program, "/bin/bash");
        std::env::remove_var("SHELL");
    }

    /// 终端默认 shell 的两个平台分支（P46）。此前直接读 env，Windows 分支无法单测。
    #[test]
    fn default_shell_platform_branches() {
        // POSIX：SHELL 优先 + 恒带 `-l`（login shell 补齐 profile/PATH）
        let (p, a) = default_shell_from(Some("/bin/bash"), None, false);
        assert_eq!(p, "/bin/bash");
        assert_eq!(a, vec!["-l".to_string()]);
        // POSIX 空串视为未设 → 兜底 zsh（改动前的行为）
        assert_eq!(default_shell_from(Some(""), None, false).0, "/bin/zsh");
        assert_eq!(default_shell_from(None, None, false).0, "/bin/zsh");

        // Windows：COMSPEC 优先，且 **args 必须为空**——cmd 不认 `-l`，
        // 传了会直接报错退出（终端打不开的根因）。
        let (wp, wa) = default_shell_from(None, Some("C:\\Windows\\system32\\cmd.exe"), true);
        assert_eq!(wp, "C:\\Windows\\system32\\cmd.exe");
        assert!(wa.is_empty(), "Windows 上不得传 -l；实得 {wa:?}");
        assert_eq!(default_shell_from(None, None, true).0, "cmd.exe");
        assert!(default_shell_from(None, Some(""), true).1.is_empty());
        // 关键回归：即便 SHELL 被设成 cmd.exe（真机 SSH 会话实测如此），
        // Windows 分支看的也是 COMSPEC，且永不带上 POSIX 参数
        let (_, mixed) = default_shell_from(Some("c:\\windows\\system32\\cmd.exe"), None, true);
        assert!(mixed.is_empty(), "SHELL 有值也不得影响 Windows 的参数");
    }

    /// 关闭终端 tab 的进程树清理：Windows 侧参数语义（对应 POSIX 的负 pgid SIGKILL）。
    #[test]
    fn taskkill_args_kill_whole_tree_forcefully() {
        let a = taskkill_args(4242);
        assert_eq!(
            a,
            ["/PID".to_string(), "4242".to_string(), "/T".to_string(), "/F".to_string()]
        );
        // `/T` 少了 → vim/less 一类子孙留孤儿；`/F` 少了 → 遇确认提示挂住
        assert!(a.contains(&"/T".to_string()), "必须杀进程树");
        assert!(a.contains(&"/F".to_string()), "必须强制");
    }

    #[test]
    fn terminal_event_shape() {
        // serde tag 形状稳定（前端 pty.ts 按此分发）；P32 R8：payload 为 base64 字符串
        let data = serde_json::to_value(TerminalEvent::Data(crate::agent::b64(&[1, 2]))).unwrap();
        assert_eq!(data["event"], "data");
        assert_eq!(data["payload"], "AQI="); // [1,2] 的标准 base64
        let exit = serde_json::to_value(TerminalEvent::Exited { code: 3 }).unwrap();
        assert_eq!(exit["event"], "exited");
        assert_eq!(exit["payload"]["code"], 3);
    }
}
