/**
 * 操作日志的 Tauri 命令封装。
 *
 * 日志以按天的 `.log` 文件保存，后端负责读取、筛选、格式化导出。
 */

import { invoke } from "@tauri-apps/api/core";
import type { OperationLogFilter, OperationLogPage } from "../types";

/** 分页查询操作日志（按时间倒序） */
export async function listOperationLogs(
  filter: OperationLogFilter,
  limit = 50,
  offset = 0,
): Promise<OperationLogPage> {
  return await invoke<OperationLogPage>("list_operation_logs", { filter, limit, offset });
}

/** 按筛选条件导出 `.log` 文件，返回导出条数 */
export async function exportOperationLogs(
  path: string,
  filter: OperationLogFilter,
): Promise<number> {
  return await invoke<number>("export_operation_logs", { path, filter });
}

/** 清空全部操作日志文件，返回删除的文件数 */
export async function clearOperationLogs(): Promise<number> {
  return await invoke<number>("clear_operation_logs");
}
