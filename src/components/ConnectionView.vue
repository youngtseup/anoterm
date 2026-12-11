<template>
  <div class="connection-view">
    <!-- SSH 子视图：终端 + 右侧栏（系统监控 + 历史命令面板，面板可收起，终端宽度变化由 ResizeObserver 自适应） -->
    <div v-if="hasSsh" v-show="activeSub === 'ssh'" class="relative flex min-h-0 flex-1">
      <TerminalView
        ref="terminalRef"
        class="min-w-0 flex-1"
        :tab-id="tabId"
        :active="active && activeSub === 'ssh'"
        :ready="ready"
        @close="emit('close', $event)"
        @command="handleCommand"
      />
      <!-- 右侧栏：系统监控（上）+ 历史命令（下），面板各自可收起 -->
      <div
        v-if="(monitorOpen || historyOpen) && activeSub === 'ssh'"
        class="flex shrink-0 flex-col border-l border-border bg-background"
        :style="{ width: `${PANEL_WIDTH}px` }"
      >
        <SystemMonitorPanel
          v-if="monitorOpen"
          :conn-id="tabId"
          :target="monitorTarget"
          :active="active"
          :ready="ready"
          @close="monitorOpen = false"
        />
        <CommandHistoryPanel
          v-if="historyOpen"
          :connection-id="connection.id"
          @insert="insertCommand($event, false)"
          @execute="insertCommand($event, true)"
          @close="historyOpen = false"
        />
      </div>
      <!-- 右侧栏开合按钮：垂直居中；两个面板同时展开时合并为一个“全部收起”按钮 -->
      <div
        class="absolute top-1/2 z-20 flex -translate-y-1/2 flex-col gap-1"
        :style="{ right: monitorOpen || historyOpen ? `${PANEL_WIDTH}px` : '0px' }"
      >
        <button
          v-if="monitorOpen && historyOpen"
          type="button"
          class="flex h-11 w-5 items-center justify-center rounded border border-border bg-muted/40 text-muted-foreground transition-colors hover:bg-muted/60 hover:text-foreground"
          title="收起系统监控与历史命令"
          @click="collapseRightPanels"
        >
          <ChevronRight class="size-3.5" />
        </button>
        <template v-else>
          <button
            type="button"
            class="flex h-11 w-5 items-center justify-center rounded border border-border bg-muted/40 text-muted-foreground transition-colors hover:bg-muted/60 hover:text-foreground"
            :title="monitorOpen ? '收起系统监控（Ctrl+Shift+M）' : '展开系统监控（Ctrl+Shift+M）'"
            @click="monitorOpen = !monitorOpen"
          >
            <ChevronRight v-if="monitorOpen" class="size-3.5" />
            <Activity v-else class="size-3.5" />
          </button>
          <button
            type="button"
            class="flex h-11 w-5 items-center justify-center rounded border border-border bg-muted/40 text-muted-foreground transition-colors hover:bg-muted/60 hover:text-foreground"
            :title="historyOpen ? '收起历史命令（Ctrl+Shift+H）' : '展开历史命令（Ctrl+Shift+H）'"
            @click="historyOpen = !historyOpen"
          >
            <ChevronRight v-if="historyOpen" class="size-3.5" />
            <History v-else class="size-3.5" />
          </button>
        </template>
      </div>
    </div>
    <SftpView v-if="hasSftp" v-show="activeSub === 'sftp'" :tab-id="tabId" :ready="ready" />
  </div>
</template>

<script setup lang="ts">
/**
 * 连接面板：一个外层 tab 的会话宿主。
 * - 负责建立/断开会话（ssh_connect / ssh_disconnect），子视图共享该会话
 * - 挂载顺序：子组件先 onMounted → 本组件再连接，保证终端事件监听已就绪
 * - 连接成功 emit connected（App 刷新最近连接），失败则关闭 tab
 * - TerminalView / SftpView 用 v-show 切换，常驻保活
 * - SSH 子视图右侧是命令历史面板（开合状态全局共享），命令由终端捕获后写入历史
 */
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "vue-sonner";
import { Activity, ChevronRight, History } from "@lucide/vue";
import type { Connection, SubKind } from "../types";
import { useCommandHistory } from "../composables/useCommandHistory";
import { useSystemMonitor } from "../composables/useSystemMonitor";
import TerminalView from "./TerminalView.vue";
import SftpView from "./SftpView.vue";
import CommandHistoryPanel from "./CommandHistoryPanel.vue";
import SystemMonitorPanel from "./SystemMonitorPanel.vue";

const props = defineProps<{
  connection: Connection;
  tabId: string;
  active?: boolean;
  activeSub: SubKind;
  /** 右侧栏系统监控面板是否展开（状态保存在所属终端 tab 上） */
  monitorOpen?: boolean;
  /** 右侧栏历史命令面板是否展开（状态保存在所属终端 tab 上） */
  historyOpen?: boolean;
}>();
const emit = defineEmits<{
  close: [tabId: string];
  connected: [tabId: string];
  error: [message: string];
  "update:monitorOpen": [open: boolean];
  "update:historyOpen": [open: boolean];
}>();

/** 右侧栏面板开合：各终端独立，通过 v-model 同步回 tab */
const monitorOpen = computed({
  get: () => props.monitorOpen === true,
  set: (open) => emit("update:monitorOpen", open),
});
const historyOpen = computed({
  get: () => props.historyOpen === true,
  set: (open) => emit("update:historyOpen", open),
});

const hasSsh = computed(
  () => props.connection.type === "ssh" || props.connection.type === "ssh_sftp",
);
const hasSftp = computed(
  () => props.connection.type === "sftp" || props.connection.type === "ssh_sftp",
);

let disposed = false;
/** 会话建立完成（供 SftpView 开始加载、终端补发尺寸） */
const ready = ref(false);
const terminalRef = ref<InstanceType<typeof TerminalView> | null>(null);

/** 命令记录 */
const { record } = useCommandHistory();

/** 系统监控的会话状态与清理 */
const { reset: resetMonitor } = useSystemMonitor();

/** 监控目标展示：user@host（非默认端口时追加 :port） */
const monitorTarget = computed(() => {
  const { username, host, port } = props.connection;
  const base = username ? `${username}@${host}` : host;
  return port && port !== 22 ? `${base}:${port}` : base;
});

/** 历史面板宽度（px），面板与开合按钮共用，保证按钮始终紧贴面板左缘 */
const PANEL_WIDTH = 280;

/** 两个面板都展开时，右侧栏只保留一个“收起”按钮，一次收起全部 */
function collapseRightPanels() {
  monitorOpen.value = false;
  historyOpen.value = false;
}

function handleCommand(command: string) {
  record(props.connection.id, command);
}

/** 把历史命令填入终端；显式执行时再回车。命令运行期间拒绝输入，避免误触交互式程序 */
function insertCommand(command: string, execute: boolean) {
  const terminal = terminalRef.value;
  if (!terminal) return;
  if (!terminal.isAtPrompt()) {
    toast.warning("当前有命令正在执行，无法输入历史命令");
    return;
  }
  terminal.insertText(command, execute);
}

/** 挂载时建立会话（按连接类型打开 shell / sftp 通道） */
onMounted(async () => {
  // 用终端实际尺寸初始化远端 PTY，避免固定 80x24 导致提前换行
  const size = terminalRef.value?.getSize();
  try {
    await invoke("ssh_connect", {
      connId: props.tabId,
      connectionId: props.connection.id,
      ...(size ? { cols: size.cols, rows: size.rows } : {}),
    });
    ready.value = true;
    emit("connected", props.tabId);
  } catch (err) {
    if (disposed) return;
    const msg = typeof err === "string" ? err : ((err as Error)?.message ?? "连接失败");
    emit("error", msg);
    emit("close", props.tabId);
  }
});

/** 卸载时断开会话（后端清理状态与数据泵任务） */
onBeforeUnmount(() => {
  disposed = true;
  resetMonitor(props.tabId);
  invoke("ssh_disconnect", { connId: props.tabId }).catch(() => {});
});
</script>

<style scoped>
/* 背景跟随主题；终端区恒为深色，由 TerminalView 自己覆盖 */
.connection-view {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  background: var(--color-background);
}
</style>
