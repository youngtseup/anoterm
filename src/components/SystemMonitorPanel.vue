<template>
  <section class="flex shrink-0 flex-col border-b border-border bg-background">
    <header class="flex h-10 shrink-0 items-center gap-1.5 px-2">
      <Activity class="size-4 shrink-0 text-muted-foreground" />
      <span class="shrink-0 text-[12.5px] font-medium">系统监控</span>
      <span
        class="min-w-0 flex-1 truncate text-[11px] text-muted-foreground"
        :title="`监控目标：${target}`"
      >
        {{ target }}
      </span>
      <Button variant="ghost" size="icon-xs" title="收起（Ctrl+Shift+M）" @click="emit('close')">
        <ChevronUp class="size-3" />
      </Button>
    </header>

    <div class="flex flex-col gap-2 px-3 py-2">
      <!-- CPU -->
      <div class="flex items-center gap-2">
        <span class="w-12 shrink-0 text-xs text-muted-foreground">CPU</span>
        <div class="h-1.5 min-w-0 flex-1 overflow-hidden rounded-full bg-muted">
          <div
            class="h-full rounded-full transition-[width] duration-500"
            :class="barClass(cpu)"
            :style="{ width: `${clampPct(cpu)}%` }"
          />
        </div>
        <span class="w-11 shrink-0 text-right font-mono text-xs">{{ fmtPercent(cpu) }}</span>
      </div>
      <!-- 内存 -->
      <div class="flex items-center gap-2">
        <span class="w-12 shrink-0 text-xs text-muted-foreground">内存</span>
        <div class="h-1.5 min-w-0 flex-1 overflow-hidden rounded-full bg-muted">
          <div
            class="h-full rounded-full transition-[width] duration-500"
            :class="barClass(memoryPercent)"
            :style="{ width: `${clampPct(memoryPercent)}%` }"
          />
        </div>
        <span class="shrink-0 text-right font-mono text-xs">
          {{ memoryText }}
        </span>
      </div>
      <!-- 磁盘 -->
      <div
        v-for="disk in disks"
        :key="disk.mount"
        class="flex items-center gap-2"
        :title="disk.mount"
      >
        <span class="w-12 shrink-0 truncate text-xs text-muted-foreground">{{ disk.name }}</span>
        <div class="h-1.5 min-w-0 flex-1 overflow-hidden rounded-full bg-muted">
          <div
            class="h-full rounded-full transition-[width] duration-500"
            :class="barClass(diskPercent(disk))"
            :style="{ width: `${clampPct(diskPercent(disk))}%` }"
          />
        </div>
        <span class="shrink-0 text-right font-mono text-xs">
          {{ formatBytes(disk.used) }} / {{ formatBytes(disk.total) }}
        </span>
      </div>
      <p v-if="failed" class="text-[11px] text-muted-foreground">无法获取远端系统信息，重试中…</p>
    </div>
  </section>
</template>

<script setup lang="ts">
/**
 * 系统监控面板：展示**当前 SSH 连接的目标主机**（而非本机）的实时使用情况。
 * - 数据由 useSystemMonitor 按 connId 轮询（2s），面板只负责展示
 * - 只有面板展开且所属标签激活时才轮询，避免后台标签给远端增加负担
 */
import { computed, onBeforeUnmount, onMounted, watch } from "vue";
import { Activity, ChevronUp } from "@lucide/vue";
import { useSystemMonitor } from "../composables/useSystemMonitor";
import type { DiskStats } from "../types";
import { Button } from "./ui/button";

const props = defineProps<{
  /** 标签页会话 id（同时是远端连接的 key） */
  connId: string;
  /** 被监控的远端目标，如 root@10.0.0.1 */
  target: string;
  /** 标签页是否处于激活状态 */
  active?: boolean;
  /** SSH 会话是否已建立 */
  ready?: boolean;
}>();

const emit = defineEmits<{ close: [] }>();

const { statsByConn, failedByConn, attach, detach, setActive, setReady } = useSystemMonitor();

onMounted(() => attach(props.connId, props.active !== false, props.ready !== false));
onBeforeUnmount(() => detach(props.connId));
watch(
  () => props.active,
  (active) => setActive(props.connId, active !== false),
);
watch(
  () => props.ready,
  (ready) => setReady(props.connId, ready !== false),
);
// 正常不会变化，兜底处理标签复用
watch(
  () => props.connId,
  (connId, previous) => {
    detach(previous);
    attach(connId, props.active !== false, props.ready !== false);
  },
);

const stats = computed(() => statsByConn.get(props.connId) ?? null);
const failed = computed(() => failedByConn.get(props.connId) ?? false);
const cpu = computed(() => stats.value?.cpu ?? null);
const memoryPercent = computed(() => {
  const value = stats.value;
  if (!value || value.memoryTotal <= 0) return null;
  return (value.memoryUsed / value.memoryTotal) * 100;
});
const memoryText = computed(() => {
  const value = stats.value;
  if (!value || value.memoryTotal <= 0) return "—";
  return `${formatBytes(value.memoryUsed)} / ${formatBytes(value.memoryTotal)}`;
});
const disks = computed(() => stats.value?.disks ?? []);

function diskPercent(disk: DiskStats): number | null {
  return disk.total > 0 ? (disk.used / disk.total) * 100 : null;
}

function clampPct(pct: number | null): number {
  return pct === null ? 0 : Math.min(100, Math.max(0, pct));
}

/** 无数据时显示占位符 */
function fmtPercent(pct: number | null): string {
  return pct === null ? "—" : `${Math.round(pct)}%`;
}

/** 使用率越高颜色越警示（>=90 红 / >=70 黄 / 其余主题色） */
function barClass(pct: number | null): string {
  if (pct === null) return "bg-muted";
  if (pct >= 90) return "bg-red-500";
  if (pct >= 70) return "bg-amber-500";
  return "bg-primary";
}

function formatBytes(bytes: number): string {
  if (bytes >= 2 ** 40) return `${(bytes / 2 ** 40).toFixed(1)}TB`;
  return `${(bytes / 2 ** 30).toFixed(1)}GB`;
}
</script>
