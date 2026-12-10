<template>
  <aside class="flex shrink-0 flex-col border-l border-border bg-background">
    <header class="flex h-10 shrink-0 items-center gap-1.5 border-b border-border px-2">
      <History class="size-4 shrink-0 text-muted-foreground" />
      <span class="text-[12.5px] font-medium">历史命令</span>
      <span
        v-if="groups.length > 0"
        class="rounded bg-muted px-1 text-[10px] leading-4 text-muted-foreground"
      >
        {{ groups.length }}
      </span>
      <span class="min-w-0 flex-1"></span>
      <Button
        variant="ghost"
        size="icon-xs"
        title="清空当前连接的历史命令"
        :disabled="groups.length === 0"
        @click="clearOpen = true"
      >
        <Trash2 class="size-3" />
      </Button>
      <Button variant="ghost" size="icon-xs" title="收起（Ctrl+Shift+H）" @click="emit('close')">
        <ChevronRight class="size-3" />
      </Button>
    </header>

    <div class="shrink-0 px-2 py-1.5">
      <div class="relative">
        <Search
          class="pointer-events-none absolute top-1/2 left-2 size-3 -translate-y-1/2 text-muted-foreground"
        />
        <Input
          v-model="query"
          class="h-7 pr-7 pl-7 text-xs"
          placeholder="搜索历史命令"
          spellcheck="false"
          @keydown.esc="query = ''"
        />
        <button
          v-if="query"
          type="button"
          class="absolute top-1/2 right-1.5 flex size-4 -translate-y-1/2 cursor-pointer items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
          title="清除搜索"
          @click="query = ''"
        >
          <X class="size-3" />
        </button>
      </div>
    </div>

    <div class="min-h-0 flex-1 overflow-y-auto py-0.5">
      <p v-if="groups.length === 0" class="px-3 py-6 text-center text-xs text-muted-foreground">
        {{ loaded ? "暂无历史命令" : "加载中…" }}
      </p>
      <div
        v-for="group in groups"
        :key="group.ids[0]"
        class="group relative flex items-start px-2 py-0.5 hover:bg-muted/60"
        @contextmenu.prevent="openMenu($event, group)"
      >
        <button
          type="button"
          class="min-w-0 flex-1 cursor-pointer text-left font-mono text-xs leading-5 wrap-anywhere whitespace-pre-wrap"
          :title="groupTitle(group)"
          @click="copy(group.command)"
        >
          {{ group.command
          }}<span
            v-if="group.count > 1"
            class="ml-1 inline-block rounded bg-muted px-1 align-middle text-[10px] leading-4 text-muted-foreground"
            >×{{ group.count }}</span
          >
        </button>
        <div
          class="pointer-events-none absolute top-0.5 right-1 flex items-center gap-0.5 rounded bg-background/95 px-0.5 opacity-0 shadow-sm transition-opacity group-focus-within:pointer-events-auto group-focus-within:opacity-100 group-hover:pointer-events-auto group-hover:opacity-100"
        >
          <Button variant="ghost" size="icon-xs" title="复制" @click="copy(group.command)">
            <Copy class="size-3" />
          </Button>
          <Button
            variant="ghost"
            size="icon-xs"
            title="输入到终端（不执行）"
            @click="emit('insert', group.command)"
          >
            <CornerDownLeft class="size-3" />
          </Button>
          <Button
            variant="ghost"
            size="icon-xs"
            title="输入并执行"
            @click="emit('execute', group.command)"
          >
            <Play class="size-3" />
          </Button>
          <Button variant="ghost" size="icon-xs" title="删除该条" @click="removeGroup(group)">
            <X class="size-3" />
          </Button>
        </div>
      </div>
    </div>

    <!-- 右键菜单（锚定在鼠标坐标的零尺寸触发元素上） -->
    <DropdownMenu v-model:open="menuOpen">
      <DropdownMenuTrigger as-child>
        <div class="fixed size-0" :style="{ left: `${menuPos.x}px`, top: `${menuPos.y}px` }" />
      </DropdownMenuTrigger>
      <DropdownMenuContent side="right" align="start" :side-offset="4" class="min-w-40">
        <DropdownMenuItem @click="runAction('copy')">复制</DropdownMenuItem>
        <DropdownMenuItem @click="runAction('insert')">输入到终端</DropdownMenuItem>
        <DropdownMenuItem @click="runAction('execute')">输入并执行</DropdownMenuItem>
        <DropdownMenuSeparator />
        <DropdownMenuItem @click="runAction('delete')">删除该条</DropdownMenuItem>
        <DropdownMenuItem @click="runAction('clear')">清空历史</DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>

    <AlertDialog v-model:open="clearOpen">
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>清空历史命令</AlertDialogTitle>
          <AlertDialogDescription>
            确定清空当前连接的全部历史命令吗？该操作不可恢复。
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>取消</AlertDialogCancel>
          <AlertDialogAction
            class="bg-destructive text-destructive-foreground hover:bg-destructive/90"
            @click="clearAll"
          >
            清空
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  </aside>
</template>

<script setup lang="ts">
/**
 * 历史命令面板：
 * - 展示当前连接的历史命令（按连接隔离），按时间倒序排列，最新执行的命令在最上面
 * - 相邻相同命令合并显示 ×n（在时间正序上合并后整体反转，保持相邻语义）
 * - 单击命令复制；悬浮按钮 / 右键菜单可复制、输入到终端、输入并执行、删除
 * - 搜索实时过滤
 */
import { computed, onMounted, ref, watch } from "vue";
import { toast } from "vue-sonner";
import { ChevronRight, Copy, CornerDownLeft, History, Play, Search, Trash2, X } from "@lucide/vue";
import type { CommandHistoryEntry } from "../types";
import { collapseAdjacent, formatHistoryTime, type HistoryGroup } from "../lib/commandHistory";
import { useCommandHistory } from "../composables/useCommandHistory";
import { notifyError } from "../api";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "./ui/alert-dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "./ui/dropdown-menu";

const props = defineProps<{ connectionId: string }>();
const emit = defineEmits<{
  insert: [command: string];
  execute: [command: string];
  close: [];
}>();

const { entries, load, remove, clear } = useCommandHistory();

const historyEntries = computed<CommandHistoryEntry[]>(() => entries.get(props.connectionId) ?? []);
const loaded = computed(() => entries.has(props.connectionId));

/** 搜索关键词（小写子串匹配） */
const query = ref("");
const groups = computed<HistoryGroup[]>(() => {
  const keyword = query.value.trim().toLowerCase();
  const list = keyword
    ? historyEntries.value.filter((entry) => entry.command.toLowerCase().includes(keyword))
    : historyEntries.value;
  // 先按时间正序合并相邻相同命令，再整体反转为倒序展示（最新在最上面）
  return collapseAdjacent(list).reverse();
});

onMounted(() => {
  void load(props.connectionId);
});

watch(
  () => props.connectionId,
  (connectionId) => void load(connectionId),
);

/** 悬停提示：执行时间；合并组额外说明连续次数 */
function groupTitle(group: HistoryGroup): string {
  const time = formatHistoryTime(group.lastTs);
  return group.count > 1 ? `连续执行 ${group.count} 次 · 最近 ${time}` : time;
}

async function copy(command: string) {
  try {
    await navigator.clipboard.writeText(command);
    toast.success("已复制到剪贴板");
  } catch {
    toast.error("复制失败，请手动选择复制");
  }
}

function removeGroup(group: HistoryGroup) {
  remove(props.connectionId, group.ids).catch(notifyError);
}

async function clearAll() {
  try {
    await clear(props.connectionId);
    toast.success("历史命令已清空");
  } catch (err) {
    notifyError(err);
  }
}

// ---------- 右键菜单 ----------
const menuOpen = ref(false);
const menuPos = ref({ x: 0, y: 0 });
const menuTarget = ref<HistoryGroup | null>(null);

function openMenu(event: MouseEvent, group: HistoryGroup) {
  menuTarget.value = group;
  menuPos.value = { x: event.clientX, y: event.clientY };
  menuOpen.value = true;
}

function runAction(action: string) {
  const group = menuTarget.value;
  if (!group) return;
  if (action === "copy") void copy(group.command);
  else if (action === "insert") emit("insert", group.command);
  else if (action === "execute") emit("execute", group.command);
  else if (action === "delete") removeGroup(group);
  else if (action === "clear") clearOpen.value = true;
}

const clearOpen = ref(false);
</script>
