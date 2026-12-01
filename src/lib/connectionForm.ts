/** 连接表单中的凭据掩码与提交值处理。 */

export const PASSWORD_MASK = "********";

export interface CredentialFields {
  password: string;
  keyPassphrase: string;
}

/** 编辑模式：已保存凭据显示掩码，未保存时留空。 */
export function credentialMask(hasSaved: boolean): string {
  return hasSaved ? PASSWORD_MASK : "";
}

/** 掩码值提交前转为空字符串，交给后端保留原值。 */
export function clearCredentialMask(value: string): string {
  return value === PASSWORD_MASK ? "" : value;
}

/** 复制表单并清除密码/口令掩码。 */
export function toSubmitCredentials<T extends CredentialFields>(form: T): T {
  return {
    ...form,
    password: clearCredentialMask(form.password),
    keyPassphrase: clearCredentialMask(form.keyPassphrase),
  };
}
