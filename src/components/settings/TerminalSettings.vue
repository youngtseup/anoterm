<template>
  <div>
    <h2 class="text-base font-semibold">终端</h2>
    <p class="mt-1 text-sm text-muted-foreground">终端命令历史的记录与保留策略。</p>

    <div class="mt-5 space-y-4">
      <div class="rounded-lg border border-border/60 p-4">
        <div class="flex items-start justify-between gap-4">
          <div class="min-w-0">
            <div class="font-medium">记录命令历史</div>
            <p class="mt-1 text-sm text-muted-foreground">
              记录 SSH 终端中执行的命令，可在终端右侧的历史命令面板（Ctrl+Shift+H）中查看。
              命令会明文保存在本地数据库，可能包含密码等敏感信息，可随时关闭或清空。
            </p>
          </div>
          <Switch v-model="enabled" class="mt-0.5" />
        </div>

        <div class="mt-4 flex items-center justify-between gap-4 border-t border-border/60 pt-4">
          <div class="min-w-0">
            <div class="text-sm font-medium">每个连接保留条数</div>
            <p class="mt-0.5 text-xs text-muted-foreground">超出上限后自动删除最早的记录。</p>
          </div>
          <Select v-model="maxEntries">
            <SelectTrigger class="w-28">
              <SelectValue placeholder="选择条数" />
            </SelectTrigger>
            <SelectContent>
              <SelectItem v-for="option in maxOptions" :key="option" :value="String(option)">
                {{ option }} 条
              </SelectItem>
            </SelectContent>
          </Select>
        </div>
      </div>

      <div class="rounded-lg border border-border/60 p-4">
        <div class="flex items-start justify-between gap-4">
          <div class="min-w-0">
            <div class="font-medium">清空全部命令历史</div>
            <p class="mt-1 text-sm text-muted-foreground">
              删除所有连接的命令历史记录，该操作不可恢复。
            </p>
          </div>
          <div v-if="confirming" class="flex shrink-0 items-center gap-2">
            <Button variant="outline" size="sm" @click="confirming = false">取消</Button>
            <Button variant="destructive" size="sm" :disabled="clearing" @click="clearAll">
              <Loader2 v-if="clearing" class="size-4 animate-spin" />
              确认清空
            </Button>
          </div>
          <Button v-else variant="outline" size="sm" class="shrink-0" @click="confirming = true">
            清空
          </Button>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
/**
 * 终端设置：命令历史的记录开关、保留上限与清空入口。
 * 与安全设置一样即时生效，无需"应用"。
 */
import { computed, ref } from "vue";
import { toast } from "vue-sonner";
import { Loader2 } from "@lucide/vue";
import { notifyError } from "../../api";
import { useCommandHistory } from "../../composables/useCommandHistory";
import { Button } from "../ui/button";
import { Switch } from "../ui/switch";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "../ui/select";

const { settings, saveSettings, clearAll: clearAllHistory } = useCommandHistory();

const MAX_OPTIONS = [200, 500, 1000, 2000];

const enabled = computed({
  get: () => settings.value.enabled,
  set: (value: boolean) => void saveSettings({ enabled: value }),
});

const maxEntries = computed({
  get: () => String(settings.value.maxEntries),
  set: (value: unknown) => {
    const next = Number(value);
    if (Number.isFinite(next)) void saveSettings({ maxEntries: next });
  },
});

/** 选项里补上当前值（避免历史遗留的自定义值在 Select 中显示为空） */
const maxOptions = computed(() => {
  const options = new Set<number>([...MAX_OPTIONS, settings.value.maxEntries]);
  return [...options].sort((a, b) => a - b);
});

const confirming = ref(false);
const clearing = ref(false);

async function clearAll() {
  if (clearing.value) return;
  clearing.value = true;
  try {
    const removed = await clearAllHistory();
    toast.success(removed > 0 ? `已清空 ${removed} 条命令历史` : "没有可清空的命令历史");
    confirming.value = false;
  } catch (err) {
    notifyError(err);
  } finally {
    clearing.value = false;
  }
}
</script>
