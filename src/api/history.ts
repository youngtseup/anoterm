/**
 * 终端命令历史的 Tauri 命令封装。
 *
 * 历史按连接隔离，保存在本地 SQLite；命令文本可能包含敏感信息，
 * 可在设置中关闭记录或清空。
 */

import { invoke } from "@tauri-apps/api/core";
import type { CommandHistoryEntry } from "../types";

/** 追加一条命令历史，返回新记录 id */
export async function addCommandHistory(
  connectionId: string,
  command: string,
  maxEntries: number,
): Promise<number> {
  return await invoke<number>("add_command_history", { connectionId, command, maxEntries });
}

/** 查询指定连接最近的命令历史（按时间正序） */
export async function listCommandHistory(
  connectionId: string,
  limit: number,
): Promise<CommandHistoryEntry[]> {
  return await invoke<CommandHistoryEntry[]>("list_command_history", { connectionId, limit });
}

/** 按 id 删除命令历史，返回删除条数 */
export async function deleteCommandHistory(ids: number[]): Promise<number> {
  return await invoke<number>("delete_command_history", { ids });
}

/** 清空命令历史（不传连接 id 表示清空全部连接），返回删除条数 */
export async function clearCommandHistory(connectionId: string | null): Promise<number> {
  return await invoke<number>("clear_command_history", { connectionId });
}
