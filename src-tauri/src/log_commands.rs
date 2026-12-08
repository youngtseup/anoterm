//! 操作日志相关的 Tauri 命令：查询、导出与清空。

use std::path::Path;

use tauri::State;

use crate::operation_log::{LogFilter, LogPage, OperationLogDraft, OperationLogger};

/// 分页查询操作日志（按时间倒序）。
#[tauri::command]
pub fn list_operation_logs(
    logger: State<'_, OperationLogger>,
    filter: LogFilter,
    limit: u32,
    offset: u32,
) -> Result<LogPage, String> {
    logger.list(&filter, limit, offset)
}

/// 按筛选条件导出 `.log` 文件，返回导出条数。
#[tauri::command]
pub fn export_operation_logs(
    logger: State<'_, OperationLogger>,
    path: String,
    filter: LogFilter,
) -> Result<usize, String> {
    if path.trim().is_empty() {
        return Err("导出路径不能为空".to_string());
    }
    let target = Path::new(&path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.clone());
    match logger.export(Path::new(&path), &filter) {
        Ok(count) => {
            logger.log(
                OperationLogDraft::info("app", "export_logs")
                    .with_target(target)
                    .with_detail(format!("导出 {count} 条操作日志")),
            );
            Ok(count)
        }
        Err(error) => {
            logger.log(
                OperationLogDraft::error("app", "export_logs")
                    .with_target(target)
                    .with_error(&error),
            );
            Err(error)
        }
    }
}

/// 清空全部操作日志文件，返回删除的文件数。
#[tauri::command]
pub fn clear_operation_logs(logger: State<'_, OperationLogger>) -> Result<usize, String> {
    logger.clear()
}
