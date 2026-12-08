<template>
  <div class="flex min-h-0 flex-col">
    <div class="flex items-start justify-between gap-4">
      <div>
        <h2 class="text-base font-semibold">操作日志</h2>
        <p class="mt-1 text-sm text-muted-foreground">
          记录连接、文件与配置操作，按天保存在应用数据目录的 logs 文件夹中，保留最近 7
          天，可用于排查问题。日志不会记录密码、私钥内容或终端输入。
        </p>
      </div>
    </div>

    <div class="mt-4 flex flex-wrap items-center gap-2">
      <div class="relative w-64">
        <Search
          class="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground"
        />
        <Input v-model="keyword" class="h-8 pl-8 text-sm" placeholder="搜索对象、详情或错误" />
      </div>
      <Select v-model="level">
        <SelectTrigger class="h-8 w-28" size="sm">
          <SelectValue placeholder="全部级别" />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="all">全部级别</SelectItem>
          <SelectItem value="info">信息</SelectItem>
          <SelectItem value="warn">警告</SelectItem>
          <SelectItem value="error">错误</SelectItem>
        </SelectContent>
      </Select>
      <Select v-model="category">
        <SelectTrigger class="h-8 w-32" size="sm">
          <SelectValue placeholder="全部类型" />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="all">全部类型</SelectItem>
          <SelectItem value="connection">连接</SelectItem>
          <SelectItem value="sftp">远程文件</SelectItem>
          <SelectItem value="local_file">本地文件</SelectItem>
          <SelectItem value="config">配置</SelectItem>
          <SelectItem value="security">安全</SelectItem>
          <SelectItem value="app">应用</SelectItem>
        </SelectContent>
      </Select>
      <Select v-model="range">
        <SelectTrigger class="h-8 w-28" size="sm">
          <SelectValue placeholder="时间范围" />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="7d">最近 7 天</SelectItem>
          <SelectItem value="today">今天</SelectItem>
          <SelectItem value="1h">最近 1 小时</SelectItem>
          <SelectItem value="all">全部</SelectItem>
        </SelectContent>
      </Select>

      <div class="ml-auto flex items-center gap-2">
        <Button variant="outline" size="sm" :disabled="loading" @click="load()">
          <RefreshCw class="size-4" :class="loading ? 'animate-spin' : ''" />
          刷新
        </Button>
        <Button
          variant="outline"
          size="sm"
          :disabled="exporting || total === 0"
          @click="handleExport"
        >
          <Loader2 v-if="exporting" class="size-4 animate-spin" />
          <Download v-else class="size-4" />
          导出
        </Button>
        <Button
          variant="outline"
          size="sm"
          class="text-destructive hover:text-destructive"
          @click="clearOpen = true"
        >
          <Trash2 class="size-4" />
          清空
        </Button>
      </div>
    </div>

    <div class="mt-4 overflow-hidden rounded-lg border border-border/60">
      <div class="max-h-[calc(100vh-330px)] min-h-[240px] overflow-auto">
        <Table>
          <TableHeader>
            <TableRow class="bg-muted/40 hover:bg-muted/40">
              <TableHead class="w-[190px]">时间</TableHead>
              <TableHead class="w-[80px]">级别</TableHead>
              <TableHead class="w-[90px]">类型</TableHead>
              <TableHead class="w-[130px]">操作</TableHead>
              <TableHead class="min-w-[180px]">对象</TableHead>
              <TableHead class="min-w-[220px]">详情</TableHead>
              <TableHead class="w-[80px]">结果</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            <TableRow
              v-for="(item, index) in items"
              :key="`${item.ts}-${index}`"
              class="cursor-pointer"
              @click="openDetail(item)"
            >
              <TableCell class="font-mono text-xs whitespace-nowrap">
                {{ formatLogTime(item.ts) }}
              </TableCell>
              <TableCell>
                <Badge variant="outline" :class="levelClass(item.level)">
                  {{ logLevelLabel(item.level) }}
                </Badge>
              </TableCell>
              <TableCell class="text-xs text-muted-foreground">
                {{ logCategoryLabel(item.category) }}
              </TableCell>
              <TableCell class="text-xs">{{ logActionLabel(item.action) }}</TableCell>
              <TableCell class="max-w-[260px] truncate text-xs" :title="item.target">
                {{ item.target || "—" }}
              </TableCell>
              <TableCell
                class="max-w-[360px] truncate text-xs text-muted-foreground"
                :title="item.detail"
              >
                {{ item.detail || "—" }}
              </TableCell>
              <TableCell>
                <Badge variant="outline" :class="resultClass(item.result)">
                  {{ logResultLabel(item.result) }}
                </Badge>
              </TableCell>
            </TableRow>
            <TableRow v-if="loading && items.length === 0">
              <TableCell colspan="7" class="py-10 text-center text-sm text-muted-foreground">
                <Loader2 class="mr-2 inline size-4 animate-spin" />
                正在加载日志…
              </TableCell>
            </TableRow>
            <TableRow v-else-if="!loading && items.length === 0">
              <TableCell colspan="7" class="py-10 text-center text-sm text-muted-foreground">
                暂无符合条件的操作日志
              </TableCell>
            </TableRow>
          </TableBody>
        </Table>
      </div>

      <div
        class="flex items-center justify-between border-t border-border/60 bg-muted/20 px-3 py-2 text-xs text-muted-foreground"
      >
        <span>共 {{ total }} 条 · 第 {{ page + 1 }} / {{ totalPages }} 页</span>
        <div class="flex items-center gap-2">
          <Button variant="outline" size="xs" :disabled="page === 0 || loading" @click="prevPage">
            上一页
          </Button>
          <Button
            variant="outline"
            size="xs"
            :disabled="(page + 1) * pageSize >= total || loading"
            @click="nextPage"
          >
            下一页
          </Button>
        </div>
      </div>
    </div>

    <Dialog v-model:open="detailOpen">
      <DialogContent class="sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle>操作日志详情</DialogTitle>
          <DialogDescription>
            日志仅包含操作元数据，不包含密码、私钥内容或终端输入。
          </DialogDescription>
        </DialogHeader>

        <div v-if="detailItem" class="space-y-3 text-sm">
          <div class="grid grid-cols-[84px_1fr] gap-x-3 gap-y-2">
            <span class="text-muted-foreground">时间</span>
            <span class="font-mono text-xs">{{ formatLogTime(detailItem.ts) }}</span>
            <span class="text-muted-foreground">级别</span>
            <span>{{ logLevelLabel(detailItem.level) }}</span>
            <span class="text-muted-foreground">类型</span>
            <span>{{ logCategoryLabel(detailItem.category) }}</span>
            <span class="text-muted-foreground">操作</span>
            <span>{{ logActionLabel(detailItem.action) }}</span>
            <span class="text-muted-foreground">对象</span>
            <span class="break-all">{{ detailItem.target || "—" }}</span>
            <span class="text-muted-foreground">结果</span>
            <span>{{ logResultLabel(detailItem.result) }}</span>
            <span v-if="detailItem.durationMs != null" class="text-muted-foreground">耗时</span>
            <span v-if="detailItem.durationMs != null">{{
              formatLogDuration(detailItem.durationMs)
            }}</span>
            <span class="text-muted-foreground">详情</span>
            <span class="break-all whitespace-pre-wrap">{{ detailItem.detail || "—" }}</span>
          </div>

          <div
            v-if="detailItem.error"
            class="rounded-md border border-destructive/30 bg-destructive/10 p-3"
          >
            <div class="mb-1 text-xs font-medium text-destructive">错误信息</div>
            <pre class="font-mono text-xs break-all whitespace-pre-wrap text-destructive">{{
              detailItem.error
            }}</pre>
          </div>
        </div>

        <DialogFooter>
          <Button variant="outline" @click="detailOpen = false">关闭</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>

    <AlertDialog v-model:open="clearOpen">
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>清空操作日志</AlertDialogTitle>
          <AlertDialogDescription>
            将删除最近 7 天的所有日志文件，且无法恢复。建议先导出日志再清空。
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel @click="clearOpen = false">取消</AlertDialogCancel>
          <AlertDialogAction
            class="bg-destructive text-destructive-foreground hover:bg-destructive/90"
            :disabled="clearing"
            @click="handleClear"
          >
            <Loader2 v-if="clearing" class="size-4 animate-spin" />
            确认清空
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  </div>
</template>

<script setup lang="ts">
/**
 * 操作日志设置页：
 * - 从按天保存的 `.log` 文件读取日志，支持筛选、分页与详情查看
 * - 导出时由后端按当前筛选条件生成可读的 `.log` 文件
 */
import { computed, onMounted, ref, watch } from "vue";
import { useDebounceFn } from "@vueuse/core";
import { toast } from "vue-sonner";
import { Download, Loader2, RefreshCw, Search, Trash2 } from "@lucide/vue";
import { save } from "@tauri-apps/plugin-dialog";
import { clearOperationLogs, exportOperationLogs, listOperationLogs, notifyError } from "../../api";
import {
  formatLogDuration,
  formatLogFileStamp,
  formatLogTime,
  logActionLabel,
  logCategoryLabel,
  logLevelLabel,
  logResultLabel,
} from "../../lib/operationLog";
import type { OperationLogFilter, OperationLogItem } from "../../types";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "../ui/alert-dialog";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "../ui/dialog";
import { Input } from "../ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "../ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "../ui/table";

const PAGE_SIZE = 50;

const items = ref<OperationLogItem[]>([]);
const total = ref(0);
const loading = ref(false);
const exporting = ref(false);
const clearing = ref(false);
const page = ref(0);
const keyword = ref("");
const level = ref("all");
const category = ref("all");
const range = ref("7d");
const detailOpen = ref(false);
const detailItem = ref<OperationLogItem | null>(null);
const clearOpen = ref(false);

const pageSize = PAGE_SIZE;
const totalPages = computed(() => Math.max(1, Math.ceil(total.value / pageSize)));

function buildFilter(): OperationLogFilter {
  const now = Date.now();
  let since: number | undefined;
  if (range.value === "1h") {
    since = now - 60 * 60 * 1000;
  } else if (range.value === "today") {
    const start = new Date();
    start.setHours(0, 0, 0, 0);
    since = start.getTime();
  } else if (range.value === "7d") {
    since = now - 7 * 24 * 60 * 60 * 1000;
  }
  return {
    keyword: keyword.value.trim(),
    level: level.value === "all" ? "" : level.value,
    category: category.value === "all" ? "" : category.value,
    since,
  };
}

async function load(reset = false) {
  if (reset) page.value = 0;
  loading.value = true;
  try {
    const result = await listOperationLogs(buildFilter(), pageSize, page.value * pageSize);
    if (result.items.length === 0 && result.total > 0 && page.value > 0) {
      page.value = Math.floor((result.total - 1) / pageSize);
      items.value = [];
      total.value = result.total;
      loading.value = false;
      await load();
      return;
    }
    items.value = result.items;
    total.value = result.total;
  } catch (error) {
    notifyError(error);
  } finally {
    loading.value = false;
  }
}

function prevPage() {
  if (page.value === 0) return;
  page.value -= 1;
  load();
}

function nextPage() {
  if ((page.value + 1) * pageSize >= total.value) return;
  page.value += 1;
  load();
}

function openDetail(item: OperationLogItem) {
  detailItem.value = item;
  detailOpen.value = true;
}

async function handleExport() {
  if (exporting.value || total.value === 0) return;
  try {
    const path = await save({
      title: "导出操作日志",
      defaultPath: `anoterm-logs-${formatLogFileStamp()}.log`,
      filters: [{ name: "日志文件", extensions: ["log"] }],
    });
    if (!path) return;
    exporting.value = true;
    const count = await exportOperationLogs(path, buildFilter());
    toast.success(`已导出 ${count} 条操作日志`);
    await load();
  } catch (error) {
    notifyError(error);
  } finally {
    exporting.value = false;
  }
}

async function handleClear() {
  if (clearing.value) return;
  clearing.value = true;
  try {
    const files = await clearOperationLogs();
    clearOpen.value = false;
    page.value = 0;
    toast.success(files > 0 ? `已清空 ${files} 个日志文件` : "没有可清空的日志文件");
    await load();
  } catch (error) {
    notifyError(error);
  } finally {
    clearing.value = false;
  }
}

const debouncedSearch = useDebounceFn(() => load(true), 300);

watch(keyword, debouncedSearch);
watch([level, category, range], () => load(true));

function levelClass(value: string): string {
  if (value === "error") {
    return "border-destructive/30 bg-destructive/10 text-destructive";
  }
  if (value === "warn") {
    return "border-amber-500/30 bg-amber-500/10 text-amber-700 dark:text-amber-400";
  }
  return "border-border bg-muted/50 text-muted-foreground";
}

function resultClass(value: string): string {
  if (value === "failure") {
    return "border-destructive/30 bg-destructive/10 text-destructive";
  }
  if (value === "cancelled") {
    return "border-amber-500/30 bg-amber-500/10 text-amber-700 dark:text-amber-400";
  }
  return "border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-400";
}

onMounted(() => load());
</script>
