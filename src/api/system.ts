/**
 * 系统监控的 Tauri 命令封装：采集指定 SSH 会话**远端主机**的 CPU、内存、磁盘使用情况。
 */

import { invoke } from "@tauri-apps/api/core";
import type { SystemStats } from "../types";

/** 采集一次远程系统使用情况；connId 为标签页会话 id */
export async function fetchSystemStats(connId: string): Promise<SystemStats> {
  return await invoke<SystemStats>("system_stats", { connId });
}
