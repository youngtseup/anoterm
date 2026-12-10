<template>
  <div class="connection-view">
    <!-- SSH 子视图：终端 + 右侧历史命令面板（面板可收起，终端宽度变化由 ResizeObserver 自适应） -->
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
      <CommandHistoryPanel
        v-if="panelOpen && activeSub === 'ssh'"
        :style="{ width: `${PANEL_WIDTH}px` }"
        :connection-id="connection.id"
        @insert="insertCommand($event, false)"
        @execute="insertCommand($event, true)"
        @close="panelOpen = false"
      />
      <button
        type="button"
        class="absolute top-1/2 z-20 flex h-11 w-5 -translate-y-1/2 items-center justify-center rounded border border-border bg-muted/40 text-muted-foreground transition-colors hover:bg-muted/60 hover:text-foreground"
        :style="{ right: panelOpen ? `${PANEL_WIDTH}px` : '0px' }"
        :title="panelOpen ? '收起历史命令（Ctrl+Shift+H）' : '展开历史命令（Ctrl+Shift+H）'"
        @click="panelOpen = !panelOpen"
      >
        <ChevronRight v-if="panelOpen" class="size-3.5" />
        <History v-else class="size-3.5" />
      </button>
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
import { ChevronRight, History } from "@lucide/vue";
import type { Connection, SubKind } from "../types";
import { useCommandHistory } from "../composables/useCommandHistory";
import TerminalView from "./TerminalView.vue";
import SftpView from "./SftpView.vue";
import CommandHistoryPanel from "./CommandHistoryPanel.vue";

const props = defineProps<{
  connection: Connection;
  tabId: string;
  active?: boolean;
  activeSub: SubKind;
}>();
const emit = defineEmits<{
  close: [tabId: string];
  connected: [tabId: string];
  error: [message: string];
}>();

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

/** 历史命令面板（全局开合状态，持久化到 localStorage） */
const { panelOpen, record } = useCommandHistory();

/** 历史面板宽度（px），面板与开合按钮共用，保证按钮始终紧贴面板左缘 */
const PANEL_WIDTH = 280;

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
