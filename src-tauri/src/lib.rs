// ainone-ui：统一多 harness 的 ACP 桌面客户端
//
// UI 均为 React（src/）。这里（Rust 层）只做两件网页沙箱做不了的事：
//   1. ACP 的 fs/* 回调——读/写本地绝对路径文件（fs.rs）
//   2. 进程管道——spawn harness 子进程并双向搬运 stdin/stdout 字节（agent.rs）
//
// 本文件只做模块声明 + 应用组装（Builder/插件/命令注册/退出清理），
// 各命令实现在对应职责模块内。

mod adapters;
mod agent;
mod asr;
mod connector;
mod embedded_runtime;
mod env_path;
mod fs;
mod fslist;
mod gitmeta;
mod harness_config;
mod harness_keys;
mod harness_meta;
mod harness_probe;
mod notify;
mod quickask;
mod sessions;
mod terminal;
mod tray;
mod webview_resilience;
mod workspaces;

/// Windows：抑制子进程的控制台窗口（`CREATE_NO_WINDOW`）。
///
/// 打包版是 GUI 子系统进程（见 main.rs 的 `windows_subsystem`），**没有控制台**。
/// Win32 语义下，无控制台的进程用 `CreateProcess` 起「控制台子系统」子进程时，
/// 若不带此标志，Windows 会**为子进程新分配一个控制台 → 弹出一个可见窗口**。
/// 本仓 `gitmeta.rs` 每次查分支都起一次 `git`，用户感知最强（闪黑框）；
/// 装桥/装 CLI 的窗口则会挂满整个安装过程（上限 15 分钟）。
///
/// 注意范围：`tauri-plugin-shell` 已对 `app.shell().command(..)` 设了同一标志
/// （其 `process/mod.rs` 的 `#[cfg(windows)] command.creation_flags(CREATE_NO_WINDOW)`），
/// 故 `agent.rs` 的 harness/桥 spawn **无需**重复设置。
/// 需要显式设置的是本仓自己用 `std::process::Command` / `tokio::process::Command`
/// 起进程的地方：connector（装桥/装 CLI）、gitmeta、embedded_runtime、harness_meta。
#[cfg(windows)]
pub const NO_WINDOW_FLAG: u32 = 0x0800_0000;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 日志：stdout（dev 终端）+ 日志目录（macOS ~/Library/Logs/com.zhubaoduo.ainone-ui/）
    // 到达 1MB 轮转并保留全部（KeepAll），级别过滤到 WARN 以上可用 level_for 单独调。
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        // P33 F-32-1 系统通知（触发决策在前端 shouldNotify，Rust 只发）
        .plugin(tauri_plugin_notification::init())
        // P33 F-32-3 自动更新（设置页手动检查，不自动）
        .plugin(tauri_plugin_updater::Builder::new().build());
    // 内嵌终端 PTY（P23，p23g 重构）：portable-pty + 自管读线程 + Channel 推送，
    // 命令 terminal_spawn/write/resize/kill 由 terminal.rs 注册（不再用
    // tauri-plugin-pty 的命令层——read 轮询持锁会饿死 pty 命令，P23-D1）。
    // 前端调试桥（P19c，仅 dev 且带 webdriver feature）：W3C WebDriver 服务内嵌
    // 在应用里，AI agent 可经 HTTP 直接驱动 WebView（执行 JS / 截图 / 查元素）。
    // dev：tauri.conf.json build.features 含 "webdriver"；打包用 tauri.dist.conf.json
    // 覆盖（features 空）→ release 完全不含。README「前端调试」。
    #[cfg(all(debug_assertions, feature = "webdriver"))]
    let builder = builder.plugin(tauri_plugin_webdriver::init());
    builder
        .plugin(
            tauri_plugin_log::Builder::new()
                .targets([
                    tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::Stdout),
                    tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::LogDir {
                        file_name: Some("ainone-ui".into()),
                    }),
                ])
                .max_file_size(1_000_000)
                .rotation_strategy(tauri_plugin_log::RotationStrategy::KeepAll)
                .timezone_strategy(tauri_plugin_log::TimezoneStrategy::UseLocal)
                .level(log::LevelFilter::Info)
                .build(),
        )
        .setup(|app| {
            agent::init_state(app);
            terminal::init_state(app);
            // P33 F-32-2 系统托盘：图标常驻 + 会话数 + 菜单退出（app.exit 走清理链）
            if let Err(e) = tray::setup_tray(app.handle()) {
                // 托盘创建失败不阻塞应用（R-32-4：无 appindicator 的 Linux 桌面）
                log::warn!("[tray] 托盘初始化失败（功能降级为无托盘）: {e}");
            }
            // P35 白屏自愈：监听 WebKitWebProcess 崩溃（web-process-crashed），
            // 取证落日志 + 自动 reload（60s 窗口内 ≥3 次停止重载防崩溃循环）
            webview_resilience::install(app.handle());
            // 启动即后台抓取 login shell 全量环境（8s 超时，永不阻塞 UI）
            env_path::fetch_login_shell_env_async();
            // P29：全局 AppHandle 存档——spawn 注入 codex keys env 等非命令上下文用
            agent::store_app_handle(app.handle().clone());
            log::info!("ainone-ui 启动完成");
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            fs::fd_read,
            fs::fd_write,
            fs::abs_path,
            adapters::adapters_list,
            adapters::adapters_save,
            adapters::adapter_available,
            adapters::adapter_status,
            adapters::default_cwd,
            connector::bridge_install,
            connector::cli_install,
            embedded_runtime::runtime_diagnostics_cmd,
            harness_config::harness_config_read,
            harness_config::harness_config_save,
            harness_config::permission_mode_read,
            harness_config::permission_mode_save,
            harness_meta::harness_meta,
            harness_meta::harness_settings_write,
            harness_meta::models_probe,
            webview_resilience::webview_heartbeat,
            agent::agent_spawn,
            agent::agent_stdin_write,
            agent::agent_kill,
            agent::agent_kill_idle,
            sessions::sessions_list,
            sessions::sessions_upsert,
            sessions::sessions_remove,
            sessions::sessions_deleted_list,
            sessions::sessions_restore,
            sessions::sessions_purge,
            sessions::log_read,
            sessions::log_append,
            sessions::log_truncate,
            sessions::log_copy,
            sessions::draft_read,
            sessions::draft_write,
            sessions::draft_clear,
            workspaces::workspaces_list,
            workspaces::workspaces_upsert,
            workspaces::workspaces_remove,
            fslist::workspace_list_dir,
            gitmeta::git_current_branch,
            quickask::quick_ask,
            quickask::quickask_config_get,
            quickask::quickask_config_save,
            asr::asr_transcribe,
            asr::asr_config_get,
            asr::asr_config_save,
            terminal::terminal_default_shell_with_path,
            terminal::terminal_spawn,
            terminal::terminal_write,
            terminal::terminal_resize,
            terminal::terminal_kill,
            notify::notify_send,
            tray::tray_set_busy_count,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            // 应用退出时清理所有自管子进程（harness agent + 终端 PTY）。
            // RunEvent 非 Copy，先判 Exit 再分派给两个 handler。
            let is_exit = matches!(event, tauri::RunEvent::Exit);
            if is_exit {
                agent::on_exit_cleanup(app);
                terminal::on_exit_cleanup(app);
            }
        });
}
