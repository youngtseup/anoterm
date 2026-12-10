/**
 * 命令历史的纯函数工具：相邻合并、续行判定、提示符识别与展示格式化。
 *
 * 命令捕获（useCommandCapture）与历史面板依赖这些判定，抽成纯函数便于单测。
 */

import type { CommandHistoryEntry } from "../types";

/** 面板中展示的一组命令：相邻且内容相同的记录合并为一组 */
export interface HistoryGroup {
  command: string;
  /** 组内全部记录 id（删除时整组删除） */
  ids: number[];
  /** 连续执行次数 */
  count: number;
  /** 最近一次执行时间（Unix 毫秒） */
  lastTs: number;
}

/**
 * 合并相邻的相同命令；非相邻的重复保留为独立分组，以保留执行顺序。
 * 输入需按执行时间正序排列。
 */
export function collapseAdjacent(entries: CommandHistoryEntry[]): HistoryGroup[] {
  const groups: HistoryGroup[] = [];
  for (const entry of entries) {
    const last = groups[groups.length - 1];
    if (last && last.command === entry.command) {
      last.ids.push(entry.id);
      last.count += 1;
      last.lastTs = entry.ts;
    } else {
      groups.push({
        command: entry.command,
        ids: [entry.id],
        count: 1,
        lastTs: entry.ts,
      });
    }
  }
  return groups;
}

/** 行尾反斜杠个数为奇数时视为续行（`\\` 结尾是字面反斜杠，命令已结束） */
export function isContinuationLine(line: string): boolean {
  let count = 0;
  for (let i = line.length - 1; i >= 0 && line[i] === "\\"; i -= 1) count += 1;
  return count % 2 === 1;
}

/** 续行提示符：很短且以 > ? … 结尾（bash `> `、zsh `quote>`、PowerShell `>> `） */
export function isContinuationPrompt(prompt: string): boolean {
  const text = prompt.trim();
  return text.length > 0 && text.length <= 16 && /[>?…]$/.test(text);
}

/**
 * 常见主提示符的结尾字符。
 * 不含 >：heredoc / REPL 的续行提示符也以 > 结尾，交给会话首个提示符的尾字符兜底识别。
 */
const PROMPT_END_CHARS = new Set(["$", "#", "%", "❯", "»", "〉"]);

/** 提示符尾字符（忽略末尾空白）；空提示符返回 null */
export function promptEndChar(prompt: string): string | null {
  const text = prompt.trimEnd();
  return text.length > 0 ? text.slice(-1) : null;
}

/** 像提示符的行：以常见提示符字符或会话首个提示符的尾字符结尾 */
export function isPromptLike(line: string, sessionPromptChar: string | null): boolean {
  const last = promptEndChar(line);
  if (last === null) return false;
  if (PROMPT_END_CHARS.has(last)) return true;
  return sessionPromptChar !== null && last === sessionPromptChar;
}

/** 敏感输入提示（sudo/su/ssh 密码、二次验证等），不视为命令结束 */
const SENSITIVE_PROMPT = /pass(word|phrase|code)?|密码|口令|verification|验证码|token|otp/i;

export function isSensitivePrompt(line: string): boolean {
  return SENSITIVE_PROMPT.test(line);
}

/** 拼接续行命令的各段；末尾是空续行时去掉悬挂的 `\`，保证可再次执行 */
export function joinSegments(segments: string[]): string {
  return segments.join("\n").replace(/\\\n$/, "");
}

function pad(value: number): string {
  return String(value).padStart(2, "0");
}

/** 时间展示：YYYY-MM-DD HH:mm:ss */
export function formatHistoryTime(ts: number): string {
  const date = new Date(ts);
  if (Number.isNaN(date.getTime())) return String(ts);
  return (
    `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ` +
    `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`
  );
}
