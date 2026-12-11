//! 应用装配入口：初始化插件、数据目录与全局状态，并注册全部 Tauri 命令。
//!
//! 模块划分：
//! - [`db_commands`]：数据库（分组/连接/最近连接）命令
//! - [`ssh`]：SSH/SFTP 会话管理（连接、终端、文件操作）
//! - [`sys_stats`]：远端系统监控（CPU / 内存 / 磁盘）
//! - [`local_fs`]：本地文件系统命令（SFTP 双栏模式的本地侧）
//! - [`storage`]：SQLite 数据层

mod crypto;
mod db_commands;
mod key_store;
mod local_fs;
mod log_commands;
mod operation_log;
mod ssh;
mod storage;
mod sys_stats;

use std::sync::Mutex;

use db_commands::{
    add_command_history, clear_all_credentials, clear_command_history, clear_recent,
    create_connection, create_group, delete_command_history, delete_connection, delete_group,
    get_credential_status, get_setting, list_command_history, list_groups, list_recent,
    rename_group, reorder_tree, set_setting, update_connection,
};
use local_fs::{local_drives, local_home, local_list, local_mkdir, local_remove, local_rename};
use log_commands::{clear_operation_logs, export_operation_logs, list_operation_logs};
use operation_log::{OperationLogDraft, OperationLogger};
use ssh::connect::{ssh_confirm_host_key, ssh_connect, ssh_test_connection};
use ssh::discover::ssh_discover_keys;
use ssh::sftp::{
    sftp_cancel_transfer, sftp_canonicalize, sftp_download_items, sftp_list, sftp_mkdir,
    sftp_remove, sftp_rename, sftp_resolve_conflict, sftp_upload_items, Transfers,
};
use ssh::shell::{ssh_disconnect, ssh_resize, ssh_send};
use ssh::{HostKeyState, SshManager};
use storage::{Db, Storage};
use sys_stats::{system_stats, SysMonitor};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

/// 应用入口：数据库固定存放于系统默认应用数据目录（与安装位置无关）。
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 开发构建使用独立 identifier，隔离开发数据（不污染正式数据目录）
    #[allow(unused_mut)]
    let mut context = tauri::generate_context!();
    #[cfg(debug_assertions)]
    {
        context.config_mut().identifier = "top.youngtse.anoterm.dev".to_string();
    }

    tauri::Builder::default()
        // 单实例：重复启动时聚焦已有主窗口（必须第一个注册）
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_os::init())
        .setup(|app| {
            // 初始化操作日志（先于数据库，保证启动失败也能留下记录）
            let data_dir = app.path().app_data_dir()?;
            app.manage(OperationLogger::new(data_dir.join("logs")));
            app.state::<OperationLogger>().log(
                OperationLogDraft::info("app", "app_start")
                    .with_target("Anoterm")
                    .with_detail(format!(
                        "版本 {} · {} {}",
                        env!("CARGO_PKG_VERSION"),
                        std::env::consts::OS,
                        std::env::consts::ARCH
                    )),
            );

            // 初始化数据库存储与会话管理器，注册为全局状态
            let storage = match Storage::open(&data_dir) {
                Ok(storage) => storage,
                Err(e) => {
                    app.state::<OperationLogger>().log(
                        OperationLogDraft::error("app", "db_open")
                            .with_target(data_dir.display().to_string())
                            .with_error(&e),
                    );
                    app.dialog()
                        .message(format!(
                            "无法打开数据库或系统凭据库。\n\n{e}\n\n请解锁系统凭据库后重试。"
                        ))
                        .title("Anoterm 启动失败")
                        .kind(MessageDialogKind::Error)
                        .blocking_show();
                    return Err(std::io::Error::other(e).into());
                }
            };
            app.manage(Db(Mutex::new(storage)));
            app.manage(SshManager(Default::default()));
            app.manage(HostKeyState::default());
            app.manage(Transfers::default());
            app.manage(SysMonitor::default());

            // 主窗口在代码中创建：配置窗口不支持开启 WebView 剪贴板访问
            let mut window = WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
                .title("Anoterm")
                .inner_size(1325.0, 805.0)
                .min_inner_size(960.0, 600.0)
                .center()
                .enable_clipboard_access();

            // macOS 使用系统原生标题栏（交通灯在左侧），内容覆盖到标题栏下方；
            // 其他平台保持无边框，由前端 TitleBar 绘制窗口控制按钮
            #[cfg(target_os = "macos")]
            {
                window = window
                    .decorations(true)
                    .title_bar_style(tauri::TitleBarStyle::Overlay)
                    .hidden_title(true)
                    // 交通灯默认按 28px 原生标题栏定位，在前端 40px 标题栏里会偏上；
                    // y=20 使按钮在 40px 标题栏内垂直居中（TitleBar 高度变化时需同步调整）
                    .traffic_light_position(tauri::LogicalPosition::new(13.0, 20.0));
            }
            #[cfg(not(target_os = "macos"))]
            {
                window = window.decorations(false);
            }

            window.build()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // 数据库命令
            list_groups,
            create_group,
            rename_group,
            delete_group,
            create_connection,
            update_connection,
            delete_connection,
            clear_all_credentials,
            get_credential_status,
            reorder_tree,
            list_recent,
            clear_recent,
            get_setting,
            set_setting,
            // 操作日志命令
            list_operation_logs,
            export_operation_logs,
            clear_operation_logs,
            // 命令历史命令
            add_command_history,
            list_command_history,
            delete_command_history,
            clear_command_history,
            // SSH 命令
            ssh_connect,
            ssh_test_connection,
            ssh_confirm_host_key,
            ssh_discover_keys,
            ssh_send,
            ssh_resize,
            ssh_disconnect,
            // SFTP 命令
            sftp_list,
            sftp_canonicalize,
            sftp_mkdir,
            sftp_rename,
            sftp_remove,
            sftp_upload_items,
            sftp_download_items,
            sftp_cancel_transfer,
            sftp_resolve_conflict,
            // 本地文件系统命令（双栏模式）
            local_home,
            local_drives,
            local_list,
            local_mkdir,
            local_rename,
            local_remove,
            // 系统监控命令
            system_stats
        ])
        .run(context)
        .expect("error while running tauri application");
}
