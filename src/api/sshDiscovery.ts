/**
 * `.ssh` 发现相关的 Tauri 命令封装。
 *
 * 仅返回路径与元数据，私钥内容和口令不会传到前端。
 */

import { invoke } from "@tauri-apps/api/core";
import type { SshKeyCandidate } from "../types";

/** 扫描 ~/.ssh 下的私钥候选 */
export async function discoverSshKeys(): Promise<SshKeyCandidate[]> {
  return invoke<SshKeyCandidate[]>("ssh_discover_keys");
}
