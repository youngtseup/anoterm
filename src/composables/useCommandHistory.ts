/**
 * 命令历史状态（全局单例）：
 * - 面板开合状态，持久化到 localStorage
 * - 记录开关与保留上限，持久化到后端设置（terminal.history）
 * - 按连接缓存历史列表：面板打开时从数据库加载，记录命令时乐观追加
 */

import { reactive, ref, watch } from "vue";
import {
  addCommandHistory,
  clearCommandHistory,
  deleteCommandHistory,
  getSetting,
  listCommandHistory,
  notifyError,
  setSetting,
} from "../api";
import type { CommandHistoryEntry } from "../types";

const PANEL_KEY = "anoterm.history.panel";
const SETTING_KEY = "terminal.history";
const DEFAULT_MAX_ENTRIES = 1000;
const MIN_MAX_ENTRIES = 100;
const MAX_MAX_ENTRIES = 10000;

export interface HistorySettings {
  /** 是否记录命令历史 */
  enabled: boolean;
  /** 每个连接保留的条数上限 */
  maxEntries: number;
}

/** 面板展开状态（所有标签共享，与 SFTP 布局一样持久化到 localStorage） */
const panelOpen = ref(localStorage.getItem(PANEL_KEY) === "1");
watch(panelOpen, (open) => localStorage.setItem(PANEL_KEY, open ? "1" : "0"));

const settings = ref<HistorySettings>({ enabled: true, maxEntries: DEFAULT_MAX_ENTRIES });
/** 已加载的连接历史（按执行时间正序） */
const entries = reactive(new Map<string, CommandHistoryEntry[]>());
/** 正在加载的连接 */
const loading = reactive(new Set<string>());

function parseSettings(raw: string | null): HistorySettings {
  if (!raw) return { enabled: true, maxEntries: DEFAULT_MAX_ENTRIES };
  try {
    const value = JSON.parse(raw) as Partial<HistorySettings>;
    const max = Number(value.maxEntries);
    return {
      enabled: value.enabled !== false,
      maxEntries: Number.isFinite(max)
        ? Math.min(Math.max(Math.round(max), MIN_MAX_ENTRIES), MAX_MAX_ENTRIES)
        : DEFAULT_MAX_ENTRIES,
    };
  } catch {
    return { enabled: true, maxEntries: DEFAULT_MAX_ENTRIES };
  }
}

/** 读取设置；失败时保留默认值 */
async function loadSettings(): Promise<void> {
  try {
    settings.value = parseSettings(await getSetting(SETTING_KEY));
  } catch {
    /* 使用默认设置 */
  }
}

/** 保存设置；上限变化后按新上限重新加载已缓存的历史 */
async function saveSettings(next: Partial<HistorySettings>): Promise<void> {
  settings.value = { ...settings.value, ...next };
  try {
    await setSetting(SETTING_KEY, JSON.stringify(settings.value));
  } catch (err) {
    notifyError(err);
  }
  if (next.maxEntries !== undefined) {
    for (const connectionId of [...entries.keys()]) void load(connectionId, true);
  }
}

/** 加载指定连接的历史（已加载则直接复用，force 时重新拉取） */
async function load(connectionId: string, force = false): Promise<void> {
  if (loading.has(connectionId)) return;
  if (!force && entries.has(connectionId)) return;
  loading.add(connectionId);
  try {
    entries.set(connectionId, await listCommandHistory(connectionId, settings.value.maxEntries));
  } catch (err) {
    notifyError(err);
  } finally {
    loading.delete(connectionId);
  }
}

/** 记录一条命令（关闭记录时忽略；写入失败不影响终端使用） */
function record(connectionId: string, command: string): void {
  if (!settings.value.enabled) return;
  const ts = Date.now();
  addCommandHistory(connectionId, command, settings.value.maxEntries)
    .then((id) => {
      const list = entries.get(connectionId);
      if (!list) return;
      list.push({ id, command, ts });
      if (list.length > settings.value.maxEntries) {
        list.splice(0, list.length - settings.value.maxEntries);
      }
    })
    .catch(() => {
      /* 忽略写入失败 */
    });
}

/** 删除一组记录（相邻相同的命令整组删除） */
async function remove(connectionId: string, ids: number[]): Promise<void> {
  const list = entries.get(connectionId);
  if (list) {
    entries.set(
      connectionId,
      list.filter((entry) => !ids.includes(entry.id)),
    );
  }
  await deleteCommandHistory(ids);
}

/** 清空指定连接的历史 */
async function clear(connectionId: string): Promise<void> {
  await clearCommandHistory(connectionId);
  entries.set(connectionId, []);
}

/** 清空全部连接的历史（设置页使用） */
async function clearAll(): Promise<number> {
  const removed = await clearCommandHistory(null);
  for (const connectionId of [...entries.keys()]) entries.set(connectionId, []);
  return removed;
}

export function useCommandHistory() {
  return {
    panelOpen,
    settings,
    entries,
    loading,
    loadSettings,
    saveSettings,
    load,
    record,
    remove,
    clear,
    clearAll,
  };
}
