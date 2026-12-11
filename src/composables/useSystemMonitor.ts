/**
 * 系统监控状态（按连接隔离）：
 * - 面板开合状态保存在各终端 tab 上，终端之间互不影响
 * - 每个 SSH 标签监控自己的远端主机，数据按 connId 缓存
 * - 只有“面板展开 + 标签激活 + 会话已建立 + 面板已挂载”时才轮询该连接，
 *   避免后台标签或连接过程中持续在远端执行采样命令
 */

import { reactive } from "vue";
import { fetchSystemStats } from "../api";
import type { SystemStats } from "../types";

const POLL_INTERVAL = 2000;

/** connId → 最近一次采样；后台标签保留最后一份数据，切回时立即刷新 */
const statsByConn = reactive(new Map<string, SystemStats>());
/** connId → 最近一次采样是否失败 */
const failedByConn = reactive(new Map<string, boolean>());

interface MonitorTarget {
  /** 对应标签是否处于激活状态 */
  active: boolean;
  /** SSH 会话是否已建立；未建立前不采样，避免把连接中的失败误报给用户 */
  ready: boolean;
  /** 已挂载的监控面板数量 */
  refs: number;
}

const targets = reactive(new Map<string, MonitorTarget>());
const timers = new Map<string, ReturnType<typeof setInterval>>();
const inFlight = new Set<string>();

async function poll(connId: string) {
  if (inFlight.has(connId)) return;
  inFlight.add(connId);
  try {
    const stats = await fetchSystemStats(connId);
    // 标签可能已在请求期间关闭，避免把结果写回已清理的连接
    if (targets.has(connId)) {
      statsByConn.set(connId, stats);
      failedByConn.set(connId, false);
    }
  } catch {
    if (targets.has(connId)) failedByConn.set(connId, true);
  } finally {
    inFlight.delete(connId);
  }
}

function stopTimer(connId: string) {
  const timer = timers.get(connId);
  if (timer) {
    clearInterval(timer);
    timers.delete(connId);
  }
}

function syncPolling(connId: string) {
  const target = targets.get(connId);
  const shouldRun = !!target && target.refs > 0 && target.active && target.ready;
  if (shouldRun && !timers.has(connId)) {
    void poll(connId);
    timers.set(
      connId,
      setInterval(() => void poll(connId), POLL_INTERVAL),
    );
  } else if (!shouldRun) {
    stopTimer(connId);
  }
}

/** 面板挂载时调用；卸载时配对调用 detach */
function attach(connId: string, active: boolean, ready: boolean) {
  const target = targets.get(connId) ?? { active, ready, refs: 0 };
  target.active = active;
  target.ready = ready;
  target.refs += 1;
  targets.set(connId, target);
  syncPolling(connId);
}

function detach(connId: string) {
  const target = targets.get(connId);
  if (!target) return;
  target.refs = Math.max(0, target.refs - 1);
  if (target.refs === 0) targets.delete(connId);
  syncPolling(connId);
}

/** 标签激活状态变化时调用：只有激活标签才轮询远端 */
function setActive(connId: string, active: boolean) {
  const target = targets.get(connId);
  if (!target) return;
  target.active = active;
  syncPolling(connId);
}

/** SSH 会话建立完成时调用，开始 / 恢复采样 */
function setReady(connId: string, ready: boolean) {
  const target = targets.get(connId);
  if (!target) return;
  target.ready = ready;
  syncPolling(connId);
}

/** 会话结束（标签关闭）后清理该连接的缓存与定时器 */
function reset(connId: string) {
  stopTimer(connId);
  targets.delete(connId);
  statsByConn.delete(connId);
  failedByConn.delete(connId);
}

export function useSystemMonitor() {
  return {
    statsByConn,
    failedByConn,
    attach,
    detach,
    setActive,
    setReady,
    reset,
  };
}
