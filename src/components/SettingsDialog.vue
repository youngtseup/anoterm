<template>
  <Dialog v-model:open="open">
    <DialogContent
      portal-to="#settings-host"
      class="absolute inset-0 flex max-w-none translate-x-0 translate-y-0 flex-col gap-0 overflow-hidden rounded-none border-0 p-0 sm:max-w-none"
      :show-close-button="false"
      @pointer-down-outside.prevent
    >
      <DialogTitle class="sr-only">设置</DialogTitle>
      <DialogDescription class="sr-only">应用外观设置与版本信息</DialogDescription>

      <div class="flex min-h-0 flex-1 flex-col">
        <div class="flex min-h-0 flex-1">
          <aside class="flex w-44 shrink-0 flex-col border-r border-border bg-muted/30 p-3">
            <div class="px-2 pt-1 pb-3 text-base font-semibold">设置</div>
            <nav class="flex flex-col gap-1">
              <button
                v-for="section in sections"
                :key="section.id"
                type="button"
                class="flex cursor-pointer items-center gap-2.5 rounded-md px-2.5 py-2 text-left text-sm transition-colors"
                :class="
                  activeSectionId === section.id
                    ? 'bg-accent font-medium text-accent-foreground'
                    : 'text-muted-foreground hover:bg-accent/50 hover:text-foreground'
                "
                @click="activeSectionId = section.id"
              >
                <component :is="section.icon" class="size-4" />
                {{ section.label }}
              </button>
            </nav>
          </aside>

          <section class="min-w-0 flex-1 overflow-y-auto p-6">
            <component
              :is="activeSection.component"
              :key="activeSection.id"
              @credentials-cleared="handleCredentialsCleared"
            />
          </section>
        </div>

        <footer
          class="flex items-center justify-end gap-2 border-t border-border bg-muted/20 px-4 py-3"
        >
          <Button variant="outline" :disabled="saving" @click="close">关闭</Button>
          <Button variant="outline" :disabled="saving" @click="apply">应用</Button>
          <Button :disabled="saving" @click="applyAndClose">应用并关闭</Button>
        </footer>
      </div>
    </DialogContent>
  </Dialog>
</template>

<script setup lang="ts">
/**
 * 设置弹窗：
 * - 左侧菜单与右侧内容由 sections 配置驱动，每个菜单对应独立组件
 * - 右下角操作：关闭、应用、应用并关闭
 */
import { computed, markRaw, ref, watch } from "vue";
import { toast } from "vue-sonner";
import { Info, Palette, ScrollText, ShieldCheck, SquareTerminal } from "@lucide/vue";
import { notifyError } from "../api";
import { useTheme } from "../composables/useTheme";
import { Button } from "./ui/button";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "./ui/dialog";
import AppearanceSettings from "./settings/AppearanceSettings.vue";
import AboutSettings from "./settings/AboutSettings.vue";
import LogsSettings from "./settings/LogsSettings.vue";
import SecuritySettings from "./settings/SecuritySettings.vue";
import TerminalSettings from "./settings/TerminalSettings.vue";

const sections = [
  {
    id: "appearance",
    label: "外观",
    icon: markRaw(Palette),
    component: markRaw(AppearanceSettings),
  },
  {
    id: "terminal",
    label: "终端",
    icon: markRaw(SquareTerminal),
    component: markRaw(TerminalSettings),
  },
  {
    id: "security",
    label: "安全",
    icon: markRaw(ShieldCheck),
    component: markRaw(SecuritySettings),
  },
  {
    id: "logs",
    label: "操作日志",
    icon: markRaw(ScrollText),
    component: markRaw(LogsSettings),
  },
  {
    id: "about",
    label: "关于我们",
    icon: markRaw(Info),
    component: markRaw(AboutSettings),
  },
] as const;

type SectionId = (typeof sections)[number]["id"];

const props = defineProps<{ modelValue: boolean }>();

const emit = defineEmits<{
  "update:modelValue": [value: boolean];
  "credentials-cleared": [];
}>();

function handleCredentialsCleared() {
  emit("credentials-cleared");
}

const { beginAppearanceDraft, discardAppearanceDraft, commitAppearanceDraft } = useTheme();

const open = computed({
  get: () => props.modelValue,
  set: (v: boolean) => emit("update:modelValue", v),
});

const activeSectionId = ref<SectionId>("appearance");
const activeSection = computed(
  () => sections.find((section) => section.id === activeSectionId.value) ?? sections[0],
);

const saving = ref(false);

watch(
  () => props.modelValue,
  (isOpen) => {
    if (isOpen) beginAppearanceDraft();
    else discardAppearanceDraft();
  },
  { immediate: true },
);

function close() {
  discardAppearanceDraft();
  open.value = false;
}

async function apply(): Promise<boolean> {
  if (saving.value) return false;
  saving.value = true;
  try {
    await commitAppearanceDraft();
    toast.success("设置已保存");
    return true;
  } catch (err) {
    notifyError(err);
    return false;
  } finally {
    saving.value = false;
  }
}

async function applyAndClose() {
  if (await apply()) open.value = false;
}
</script>
