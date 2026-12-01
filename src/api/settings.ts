import { invoke } from "@tauri-apps/api/core";

export async function getSetting(key: string): Promise<string | null> {
  return await invoke<string | null>("get_setting", { key });
}

export async function setSetting(key: string, value: string): Promise<void> {
  await invoke("set_setting", { key, value });
}

/** 清除所有已保存的连接密码/私钥口令（保留连接记录） */
export async function clearAllCredentials(): Promise<number> {
  return await invoke<number>("clear_all_credentials");
}
