<template>
  <Dialog v-model:open="open">
    <DialogContent class="sm:max-w-[460px]">
      <DialogHeader>
        <DialogTitle>{{ initial ? "修改连接" : "新增连接" }}</DialogTitle>
        <DialogDescription class="sr-only">
          {{ initial ? "修改连接信息" : "创建新连接" }}
        </DialogDescription>
      </DialogHeader>

      <div class="grid gap-4">
        <div class="grid grid-cols-[80px_1fr] items-center gap-3">
          <Label>名称</Label>
          <Input v-model="form.name" placeholder="连接名称" />
        </div>
        <div class="grid grid-cols-[80px_1fr] items-center gap-3">
          <Label>类型</Label>
          <Select v-model="form.type">
            <SelectTrigger class="w-full">
              <SelectValue placeholder="选择类型" />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="ssh_sftp">SSH &amp; SFTP</SelectItem>
              <SelectItem value="ssh">SSH</SelectItem>
              <SelectItem value="sftp">SFTP</SelectItem>
            </SelectContent>
          </Select>
        </div>

        <div class="grid grid-cols-[80px_1fr] items-center gap-3">
          <Label>主机</Label>
          <Input v-model="form.host" placeholder="127.0.0.1" />
        </div>
        <div class="grid grid-cols-[80px_1fr] items-center gap-3">
          <Label>端口</Label>
          <Input
            v-model="portText"
            type="number"
            min="1"
            max="65535"
            placeholder="22"
            @blur="syncPort"
          />
        </div>
        <div class="grid grid-cols-[80px_1fr] items-center gap-3">
          <Label>用户名</Label>
          <Input v-model="form.username" placeholder="请输入用户名" />
        </div>
        <div class="grid grid-cols-[80px_1fr] items-center gap-3">
          <Label>认证方式</Label>
          <RadioGroup v-model="form.authType" class="flex items-center gap-4">
            <div class="flex items-center gap-2">
              <RadioGroupItem id="auth-password" value="password" />
              <Label for="auth-password" class="font-normal">密码</Label>
            </div>
            <div class="flex items-center gap-2">
              <RadioGroupItem id="auth-key" value="key" />
              <Label for="auth-key" class="font-normal">私钥</Label>
            </div>
          </RadioGroup>
        </div>

        <div
          v-if="form.authType === 'password'"
          class="grid grid-cols-[80px_1fr] items-start gap-3"
        >
          <Label class="pt-2">密码</Label>
          <div class="space-y-1">
            <div class="relative">
              <Input
                v-model="form.password"
                :type="showPassword ? 'text' : 'password'"
                class="pr-9"
                :placeholder="passwordPlaceholder"
              />
              <button
                type="button"
                class="absolute top-1/2 right-2 -translate-y-1/2 text-muted-foreground hover:text-foreground"
                @click="showPassword = !showPassword"
              >
                <EyeOff v-if="showPassword" class="size-4" />
                <Eye v-else class="size-4" />
              </button>
            </div>
            <p
              v-if="credentialStatus?.passwordSaved && !credentialStatus.passwordAvailable"
              class="text-[12px] text-destructive"
            >
              系统凭据库中未找到已保存密码，请重新输入并保存
            </p>
          </div>
        </div>

        <template v-else>
          <div class="grid grid-cols-[80px_1fr] items-start gap-3">
            <Label class="pt-2">私钥文件</Label>
            <div class="min-w-0 space-y-2">
              <Input
                v-model="form.privateKeyPath"
                class="w-full"
                placeholder="私钥路径（OpenSSH / PEM / PPK）"
              />
              <div class="grid grid-cols-2 gap-2">
                <Button type="button" variant="outline" class="w-full" @click="pickKeyFile">
                  <FolderOpen class="size-4" />
                  选择文件
                </Button>
                <div class="min-w-0">
                  <DropdownMenu v-model:open="showKeyPicker" @update:open="handleKeyMenuOpen">
                    <DropdownMenuTrigger as-child>
                      <Button type="button" variant="outline" class="w-full">
                        从 .ssh 选择
                        <ChevronDown class="size-4" />
                      </Button>
                    </DropdownMenuTrigger>
                    <DropdownMenuContent align="start" class="w-80 max-w-[calc(100vw-4rem)]">
                      <DropdownMenuItem v-if="loadingKeys" disabled>正在扫描…</DropdownMenuItem>
                      <DropdownMenuItem
                        v-else-if="keysError"
                        disabled
                        class="whitespace-normal break-all text-destructive"
                      >
                        {{ keysError }}
                      </DropdownMenuItem>
                      <DropdownMenuItem v-else-if="keyCandidates.length === 0" disabled>
                        未发现可用的私钥文件
                      </DropdownMenuItem>
                      <template v-else>
                        <div class="px-1 pb-1">
                          <Input
                            v-model="keySearch"
                            class="h-8 text-sm"
                            placeholder="搜索私钥…"
                            @keydown.stop
                          />
                        </div>
                        <DropdownMenuItem v-if="filteredKeyCandidates.length === 0" disabled>
                          未找到匹配的私钥
                        </DropdownMenuItem>
                        <DropdownMenuItem
                          v-for="key in filteredKeyCandidates"
                          :key="key.path"
                          class="items-start py-2"
                          @select="selectKey(key)"
                        >
                          <div class="min-w-0 flex-1">
                            <div class="flex items-center gap-2">
                              <span class="truncate font-medium">{{ key.fileName }}</span>
                              <span class="text-muted-foreground">{{
                                key.keyType ?? "未知类型"
                              }}</span>
                              <span v-if="key.encrypted === true" class="text-amber-600">
                                已加密
                              </span>
                              <span v-else-if="key.encrypted === false" class="text-emerald-600">
                                未加密
                              </span>
                            </div>
                            <div class="truncate text-[12px] text-muted-foreground">
                              {{ key.path }}
                            </div>
                            <div v-if="key.permissionWarning" class="text-[12px] text-amber-600">
                              {{ key.permissionWarning }}
                            </div>
                          </div>
                          <Check
                            v-if="key.path === form.privateKeyPath"
                            class="size-4 shrink-0 text-primary"
                          />
                        </DropdownMenuItem>
                      </template>
                      <DropdownMenuSeparator />
                      <DropdownMenuItem
                        :disabled="loadingKeys"
                        class="justify-center"
                        @select.prevent="loadKeys"
                      >
                        刷新列表
                      </DropdownMenuItem>
                    </DropdownMenuContent>
                  </DropdownMenu>
                </div>
              </div>
              <p v-if="keyPickerHint" class="text-[12px] text-muted-foreground">
                {{ keyPickerHint }}
              </p>
            </div>
          </div>

          <div class="grid grid-cols-[80px_1fr] items-start gap-3">
            <Label class="pt-2">口令</Label>
            <div class="space-y-1">
              <div class="relative">
                <Input
                  ref="keyPassphraseInput"
                  v-model="form.keyPassphrase"
                  :type="showPassword ? 'text' : 'password'"
                  class="pr-9"
                  placeholder="私钥口令（无口令留空）"
                />
                <button
                  type="button"
                  class="absolute top-1/2 right-2 -translate-y-1/2 text-muted-foreground hover:text-foreground"
                  @click="showPassword = !showPassword"
                >
                  <EyeOff v-if="showPassword" class="size-4" />
                  <Eye v-else class="size-4" />
                </button>
              </div>
              <p
                v-if="credentialStatus?.passphraseSaved && !credentialStatus.passphraseAvailable"
                class="text-[12px] text-destructive"
              >
                系统凭据库中未找到已保存的私钥口令，请重新输入并保存
              </p>
            </div>
          </div>
        </template>

        <div class="grid grid-cols-[80px_1fr] items-center gap-3">
          <Label>备注</Label>
          <Textarea v-model="form.remark" :rows="2" placeholder="备注信息（可选）" />
        </div>
        <div class="grid grid-cols-[80px_1fr] items-center gap-3">
          <Label>分组</Label>
          <div class="relative">
            <Select v-model="groupValue">
              <SelectTrigger class="w-full">
                <SelectValue placeholder="请选择分组" />
              </SelectTrigger>
              <SelectContent>
                <SelectItem v-for="g in selectableGroups" :key="g.id" :value="g.id">
                  {{ g.name }}
                </SelectItem>
              </SelectContent>
            </Select>
            <button
              v-if="form.groupId"
              type="button"
              class="absolute top-1/2 right-9 z-10 -translate-y-1/2 rounded p-0.5 text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              title="清除分组"
              aria-label="清除分组"
              @click="clearGroup"
            >
              <X class="size-3.5" />
            </button>
          </div>
        </div>
      </div>

      <!-- 表单校验错误 -->
      <p v-if="errorMsg" class="text-[13px] text-destructive">{{ errorMsg }}</p>
      <p v-if="credentialStatusError" class="text-[12px] text-amber-600">
        {{ credentialStatusError }}
      </p>

      <!-- 测试连接失败详情 -->
      <div
        v-if="testErrorMsg"
        class="flex items-start gap-2 rounded-md border border-destructive/30 bg-destructive/10 p-2.5 text-[13px] text-destructive"
      >
        <CircleAlert class="mt-0.5 size-4 shrink-0" />
        <span class="break-all whitespace-pre-wrap">{{ testErrorMsg }}</span>
      </div>

      <DialogFooter>
        <div class="flex items-center gap-2 sm:mr-auto" aria-live="polite">
          <Button variant="outline" :disabled="testing || saving" @click="testConnection">
            <Loader2 v-if="testing" class="size-4 animate-spin" />
            {{ testing ? "测试中…" : "测试连接" }}
          </Button>
          <span
            v-if="testState === 'success'"
            class="flex items-center gap-1 text-[13px] text-emerald-600 dark:text-emerald-400"
          >
            <CircleCheck class="size-4" />
            连接成功
          </span>
          <span
            v-else-if="testState === 'fail'"
            class="flex items-center gap-1 text-[13px] text-destructive"
          >
            <CircleX class="size-4" />
            连接失败
          </span>
        </div>
        <Button variant="outline" :disabled="saving" @click="open = false">取消</Button>
        <Button :disabled="testing || saving" @click="confirm">
          <Loader2 v-if="saving" class="size-4 animate-spin" />
          {{ saving ? "保存中…" : "确定" }}
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>

<script setup lang="ts">
/**
 * 新增/修改连接对话框。
 * - 打开时根据 initial 回填表单（为空则按新增模式）
 * - 认证方式：密码 / 私钥（密码与口令存入系统凭据库；私钥仅存路径）
 * - 提交校验：名称必填；分组可选；私钥模式还需私钥文件路径
 */
import { computed, nextTick, ref, watch } from "vue";
import {
  Check,
  ChevronDown,
  CircleAlert,
  CircleCheck,
  CircleX,
  Eye,
  EyeOff,
  FolderOpen,
  Loader2,
  X,
} from "@lucide/vue";
import { invoke } from "@tauri-apps/api/core";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { getCredentialStatus } from "../api/connections";
import { discoverSshKeys } from "../api/sshDiscovery";
import { PASSWORD_MASK, credentialMask, toSubmitCredentials } from "../lib/connectionForm";
import { EMPTY_CONN_INPUT, isUngroupedGroup } from "../types";
import type { AddConnInput, Connection, CredentialStatus, Group, SshKeyCandidate } from "../types";
import { Button } from "./ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "./ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "./ui/dropdown-menu";
import { Input } from "./ui/input";
import { Label } from "./ui/label";
import { RadioGroup, RadioGroupItem } from "./ui/radio-group";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Textarea } from "./ui/textarea";

const props = defineProps<{
  modelValue: boolean;
  groups: Group[];
  initial?: Connection | null;
  presetGroupId?: string;
  /** 保存请求进行中：禁用操作并阻止关闭 */
  saving?: boolean;
}>();

const emit = defineEmits<{
  "update:modelValue": [value: boolean];
  submit: [input: AddConnInput];
}>();

const open = computed({
  get: () => props.modelValue,
  set: (v: boolean) => {
    if (!v && props.saving) return;
    emit("update:modelValue", v);
  },
});

const form = ref<AddConnInput>({ ...EMPTY_CONN_INPUT });
const portText = ref(String(EMPTY_CONN_INPUT.port));
/** 空字符串不是合法选项，未分组时用 undefined 让 Select 展示占位文本 */
const groupValue = computed<string | undefined>({
  get: () => form.value.groupId || undefined,
  set: (value) => {
    form.value.groupId = value ?? "";
  },
});

function clearGroup() {
  form.value.groupId = "";
}
const selectableGroups = computed(() => props.groups.filter((g) => !isUngroupedGroup(g)));
const showPassword = ref(false);
const errorMsg = ref("");
/** 测试连接进行中 */
const testing = ref(false);
/** 测试连接状态：idle / testing / success / fail */
const testState = ref<"idle" | "testing" | "success" | "fail">("idle");
/** 测试连接失败详情 */
const testErrorMsg = ref("");
/** 测试请求序号：表单变化或关闭后忽略过期响应 */
let testRequestId = 0;
/** 当前回填的私钥路径，用于检测用户换 key 后清除旧口令 */
let keyPathBaseline = "";

// `.ssh` 私钥发现（仅在用户点击时扫描）
const showKeyPicker = ref(false);
const loadingKeys = ref(false);
const keysError = ref("");
const keyCandidates = ref<SshKeyCandidate[]>([]);
const keySearch = ref("");
const keyPickerHint = ref("");
const keyPassphraseInput = ref<{ $el?: HTMLInputElement } | null>(null);
const credentialStatus = ref<CredentialStatus | null>(null);
const credentialStatusError = ref("");

const filteredKeyCandidates = computed(() => {
  const query = keySearch.value.trim().toLowerCase();
  if (!query) return keyCandidates.value;
  return keyCandidates.value.filter((key) =>
    [key.fileName, key.path, key.keyType ?? ""].some((value) =>
      value.toLowerCase().includes(query),
    ),
  );
});

const passwordPlaceholder = computed(() => {
  const saved =
    props.initial?.hasPassword &&
    (credentialStatus.value === null || credentialStatus.value.passwordAvailable);
  return saved ? "留空则不修改（已保存到系统凭据库）" : "请输入密码";
});

/** 端口输入同步：失焦/提交时将字符串解析并夹取到 [1, 65535] */
function syncPort() {
  const n = parseInt(portText.value, 10);
  if (Number.isNaN(n)) {
    portText.value = String(form.value.port);
    return;
  }
  const clamped = Math.min(65535, Math.max(1, n));
  portText.value = String(clamped);
  form.value.port = clamped;
}

/** 选择私钥文件（返回绝对路径） */
async function pickKeyFile() {
  const selected = await openDialog({ multiple: false, directory: false, title: "选择私钥文件" });
  if (typeof selected === "string") form.value.privateKeyPath = selected;
}

/** 扫描 ~/.ssh 中的私钥（仅在展开面板或点击刷新时执行） */
async function loadKeys() {
  loadingKeys.value = true;
  keysError.value = "";
  try {
    keyCandidates.value = await discoverSshKeys();
  } catch (e) {
    keysError.value = typeof e === "string" ? e : ((e as Error)?.message ?? "扫描失败");
  } finally {
    loadingKeys.value = false;
  }
}

function handleKeyMenuOpen(open: boolean) {
  if (!open) return;
  keySearch.value = "";
  keyPickerHint.value = "";
  if (keyCandidates.value.length === 0) void loadKeys();
}

function selectKey(key: SshKeyCandidate) {
  form.value.privateKeyPath = key.path;
  showKeyPicker.value = false;
  void nextTick(() => {
    keyPickerHint.value = key.encrypted === true ? "该私钥已加密，请在下方填写私钥口令" : "";
    if (key.encrypted === true) {
      keyPassphraseInput.value?.$el?.focus();
    }
  });
}

async function loadCredentialStatus(id: string) {
  credentialStatus.value = null;
  credentialStatusError.value = "";
  try {
    const status = await getCredentialStatus(id);
    if (!props.modelValue || props.initial?.id !== id) return;
    credentialStatus.value = status;
    if (!status) return;
    if (!status.passwordAvailable && form.value.password === PASSWORD_MASK) {
      form.value.password = "";
    }
    if (!status.passphraseAvailable && form.value.keyPassphrase === PASSWORD_MASK) {
      form.value.keyPassphrase = "";
    }
  } catch (e) {
    if (!props.modelValue || props.initial?.id !== id) return;
    credentialStatusError.value =
      typeof e === "string" ? e : ((e as Error)?.message ?? "读取凭据状态失败");
  }
}

// 打开时回填：编辑模式用 initial，新增模式用空模板 + 预选分组
watch(
  () => props.modelValue,
  (visible) => {
    testRequestId += 1;
    if (visible) {
      const init = props.initial;
      form.value = init
        ? {
            groupId: init.groupId,
            name: init.name,
            type: init.type,
            host: init.host,
            port: init.port,
            username: init.username,
            password: credentialMask(init.hasPassword),
            remark: init.remark,
            authType: init.authType || "password",
            privateKeyPath: init.privateKeyPath,
            keyPassphrase: credentialMask(init.hasKeyPassphrase),
          }
        : {
            ...EMPTY_CONN_INPUT,
            groupId: props.presetGroupId ?? "",
          };
      keyPathBaseline = form.value.privateKeyPath;
      portText.value = String(form.value.port);
      showPassword.value = false;
      errorMsg.value = "";
      testing.value = false;
      testState.value = "idle";
      testErrorMsg.value = "";

      showKeyPicker.value = false;
      loadingKeys.value = false;
      keysError.value = "";
      keyCandidates.value = [];
      keySearch.value = "";
      keyPickerHint.value = "";
      credentialStatus.value = null;
      credentialStatusError.value = "";
      if (init) void loadCredentialStatus(init.id);
    } else {
      // 关闭后立即清除明文凭据，避免长期滞留在渲染进程内存
      form.value.password = "";
      form.value.keyPassphrase = "";
      showPassword.value = false;
      testing.value = false;
    }
  },
);

// 用户更换私钥时清除旧口令，避免把旧口令用于新私钥
watch(
  () => form.value.privateKeyPath,
  (path) => {
    if (!props.modelValue || props.saving) return;
    if (path === keyPathBaseline) return;
    keyPathBaseline = path;
    form.value.keyPassphrase = "";
    keyPickerHint.value = "";
  },
);

// 用户修改任意字段后清除上一次测试结果与校验错误，避免陈旧状态误导
watch(
  [form, portText],
  () => {
    // 表单已变化：让进行中的测试响应失效
    testRequestId += 1;
    testing.value = false;
    testState.value = "idle";
    testErrorMsg.value = "";
    errorMsg.value = "";
  },
  { deep: true, flush: "sync" },
);

/** 测试连接：不保存配置，直接尝试建立并断开 SSH 会话 */
async function testConnection() {
  syncPort();
  testErrorMsg.value = "";
  if (!form.value.host.trim()) {
    testState.value = "idle";
    errorMsg.value = "请输入主机地址";
    return;
  }
  if (form.value.authType === "key" && !form.value.privateKeyPath.trim()) {
    testState.value = "idle";
    errorMsg.value = "请选择私钥文件";
    return;
  }
  errorMsg.value = "";
  const requestId = ++testRequestId;
  testState.value = "testing";
  testing.value = true;
  try {
    // 掩码值置空：编辑模式下由后端使用已保存的密码/口令
    const payload = toSubmitCredentials(form.value);
    await invoke("ssh_test_connection", {
      host: payload.host,
      port: payload.port,
      username: payload.username,
      password: payload.password,
      authType: payload.authType,
      privateKeyPath: payload.privateKeyPath,
      keyPassphrase: payload.keyPassphrase,
      connectionId: props.initial?.id ?? null,
    });
    if (requestId !== testRequestId) return;
    testState.value = "success";
  } catch (e) {
    if (requestId !== testRequestId) return;
    const msg = typeof e === "string" ? e : ((e as Error)?.message ?? "测试连接失败");
    testState.value = "fail";
    testErrorMsg.value = msg;
  } finally {
    if (requestId === testRequestId) testing.value = false;
  }
}

function confirm() {
  if (props.saving) return;
  syncPort();
  testErrorMsg.value = "";
  if (!form.value.name.trim()) {
    errorMsg.value = "请输入连接名称";
    return;
  }
  if (form.value.authType === "key" && !form.value.privateKeyPath.trim()) {
    errorMsg.value = "请选择私钥文件";
    return;
  }
  if (
    form.value.authType === "password" &&
    credentialStatus.value?.passwordSaved &&
    !credentialStatus.value.passwordAvailable &&
    !form.value.password.trim()
  ) {
    errorMsg.value = "系统凭据库中未找到已保存密码，请重新输入";
    return;
  }
  if (
    form.value.authType === "key" &&
    credentialStatus.value?.passphraseSaved &&
    !credentialStatus.value.passphraseAvailable &&
    !form.value.keyPassphrase.trim()
  ) {
    errorMsg.value = "系统凭据库中未找到已保存的私钥口令，请重新输入";
    return;
  }
  errorMsg.value = "";
  // 编辑模式未修改的密码/口令：置空提交，由后端保留原值
  emit("submit", toSubmitCredentials(form.value));
  // 保存成功后由父组件关闭；失败时保留表单便于重试
}
</script>
