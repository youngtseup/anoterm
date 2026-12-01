<template>
  <div>
    <h2 class="text-base font-semibold">安全</h2>

    <div class="mt-5 space-y-4">
      <div class="rounded-lg border border-border/60 p-4">
        <div class="flex items-start justify-between gap-4">
          <div class="min-w-0">
            <div class="font-medium">清除所有已保存凭据</div>
            <p class="mt-1 text-sm text-muted-foreground">
              移除系统凭据库中的连接密码和私钥口令。连接记录会保留，之后连接时需要重新输入凭据。
            </p>
          </div>
          <div v-if="confirming" class="flex shrink-0 items-center gap-2">
            <Button variant="outline" size="sm" @click="confirming = false">取消</Button>
            <Button variant="destructive" size="sm" :disabled="clearing" @click="clearAll">
              <Loader2 v-if="clearing" class="size-4 animate-spin" />
              确认清除
            </Button>
          </div>
          <Button v-else variant="outline" size="sm" class="shrink-0" @click="confirming = true">
            清除
          </Button>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
/** 安全设置：清理系统凭据库与数据库中的已保存凭据 */
import { ref } from "vue";
import { toast } from "vue-sonner";
import { Loader2 } from "@lucide/vue";
import { clearAllCredentials, notifyError } from "../../api";
import { Button } from "../ui/button";

const emit = defineEmits<{
  "credentials-cleared": [];
}>();

const confirming = ref(false);
const clearing = ref(false);

async function clearAll() {
  if (clearing.value) return;
  clearing.value = true;
  try {
    const count = await clearAllCredentials();
    toast.success(`已清除 ${count} 条连接的已保存凭据`);
    confirming.value = false;
    emit("credentials-cleared");
  } catch (err) {
    notifyError(err);
  } finally {
    clearing.value = false;
  }
}
</script>
