/**
 * 操作日志展示辅助：级别、分类、操作名称与时间格式化。
 */

import type { OperationLogLevel, OperationLogResult } from "../types";

const LEVEL_LABELS: Record<string, string> = {
  info: "信息",
  warn: "警告",
  error: "错误",
};

const CATEGORY_LABELS: Record<string, string> = {
  app: "应用",
  connection: "连接",
  sftp: "远程文件",
  local_file: "本地文件",
  config: "配置",
  security: "安全",
};

const ACTION_LABELS: Record<string, string> = {
  app_start: "启动应用",
  db_open: "打开数据库",
  export_logs: "导出操作日志",
  create_group: "新建分组",
  rename_group: "重命名分组",
  delete_group: "删除分组",
  create_connection: "新建连接",
  update_connection: "更新连接",
  delete_connection: "删除连接",
  reorder_tree: "调整顺序",
  clear_recent: "清空最近连接",
  delete_command_history: "删除命令历史",
  clear_command_history: "清空命令历史",
  clear_credentials: "清除所有凭据",
  set_setting: "保存设置",
  connect: "建立连接",
  disconnect: "断开会话",
  session_closed: "会话已关闭",
  test_connection: "测试连接",
  trust_host_key: "信任主机密钥",
  reject_host_key: "拒绝主机密钥",
  sftp_mkdir: "新建远端目录",
  sftp_rename: "重命名远端文件",
  sftp_remove: "删除远端文件",
  sftp_upload: "上传文件",
  sftp_download: "下载文件",
  sftp_cancel_transfer: "取消传输",
  local_mkdir: "新建本地目录",
  local_rename: "重命名本地文件",
  local_remove: "删除本地文件",
};

const RESULT_LABELS: Record<string, string> = {
  success: "成功",
  failure: "失败",
  cancelled: "已取消",
};

export function logLevelLabel(level: OperationLogLevel | string): string {
  return LEVEL_LABELS[level] ?? level;
}

export function logCategoryLabel(category: string): string {
  return CATEGORY_LABELS[category] ?? category;
}

export function logActionLabel(action: string): string {
  return ACTION_LABELS[action] ?? action;
}

export function logResultLabel(result: OperationLogResult | string): string {
  return RESULT_LABELS[result] ?? result;
}

function pad(value: number): string {
  return String(value).padStart(2, "0");
}

/** 绝对时间：YYYY-MM-DD HH:mm:ss.SSS */
export function formatLogTime(ts: number): string {
  const date = new Date(ts);
  if (Number.isNaN(date.getTime())) return String(ts);
  return (
    `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ` +
    `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}.` +
    String(date.getMilliseconds()).padStart(3, "0")
  );
}

/** 导出文件名时间戳：YYYYMMDD-HHmmss */
export function formatLogFileStamp(date = new Date()): string {
  return (
    `${date.getFullYear()}${pad(date.getMonth() + 1)}${pad(date.getDate())}-` +
    `${pad(date.getHours())}${pad(date.getMinutes())}${pad(date.getSeconds())}`
  );
}

/** 耗时展示 */
export function formatLogDuration(ms: number | null | undefined): string {
  if (ms == null) return "";
  if (ms < 1000) return `${ms} ms`;
  return `${(ms / 1000).toFixed(ms < 10000 ? 2 : 1)} s`;
}
