/**
 * 终端命令捕获：不依赖远端 shell 集成，从 xterm 缓冲区读取用户实际执行的命令。
 *
 * - 一行的第一次按键时，光标位于提示符末尾：记下提示符文本与缓冲区起始行
 * - 回车时同步读取起始行到光标行的内容（按 isWrapped 拼接软折行、按 \n 拼接硬换行），
 *   去掉提示符前缀即得到命令；Tab 补全、↑ 历史回溯等都以实际回显为准
 * - idle / running 两个阶段：running 期间的按键一律忽略，避免把交互式程序的输入
 *   （如 sudo 密码）记成命令；输出静息后若光标停在提示符样式的行尾则回到 idle
 * - 行尾奇数个反斜杠视为续行，各段用 \n 拼接后才记录；续行提示符与主提示符不符时，
 *   认为上一行其实已执行（如单引号内的反斜杠，或 cmd / PowerShell 等不支持 \ 续行的 shell）
 */

import {
  isContinuationLine,
  isContinuationPrompt,
  isPromptLike,
  isSensitivePrompt,
  joinSegments,
  promptEndChar,
} from "../lib/commandHistory";

/** 终端缓冲区行的最小接口（与 xterm.js IBufferLine 结构兼容） */
export interface CaptureRow {
  readonly isWrapped: boolean;
  translateToString(trimRight?: boolean, startColumn?: number, endColumn?: number): string;
}

/** 终端缓冲区的最小接口（与 xterm.js IBuffer 结构兼容） */
export interface CaptureBuffer {
  readonly type: string;
  readonly baseY: number;
  readonly cursorX: number;
  readonly cursorY: number;
  getLine(y: number): CaptureRow | undefined;
}

/** 终端的最小接口（与 xterm.js Terminal 结构兼容），便于单测注入假终端 */
export interface CaptureTerminal {
  readonly cols: number;
  readonly buffer: { readonly active: CaptureBuffer };
}

/** 输出静息多久后检查命令是否结束（毫秒） */
export const IDLE_CHECK_MS = 200;

export interface CommandCapture {
  /** 用户按键（粘贴会一次传入多个字符） */
  handleInput(data: string): void;
  /** 收到终端输出后调用，重置静息计时器 */
  handleOutput(): void;
  /**
   * 在非按键写入（如从历史面板填入命令）之前锚定当前行：
   * 记录提示符与起始行，保证随后的回车能正确刮取整行
   */
  anchorPrompt(): void;
  /** 已知有一条命令开始执行（如历史面板直接执行），忽略按键直到提示符返回 */
  markRunning(): void;
  /** 当前是否停在提示符上（没有命令正在运行） */
  isAtPrompt(): boolean;
  dispose(): void;
}

type Phase = "idle" | "running";

/**
 * @param term xterm 终端（或结构兼容的假终端）
 * @param onCommand 捕获到一条完整命令时回调（多行命令已按 \n 拼接）
 */
export function useCommandCapture(
  term: CaptureTerminal,
  onCommand: (command: string) => void,
): CommandCapture {
  let phase: Phase = "idle";
  /** 当前行的提示符文本（null 表示下次按键时重新捕获） */
  let promptText: string | null = null;
  /** 当前行在缓冲区中的起始绝对行号（null 表示下次按键时重新捕获） */
  let startRow: number | null = null;
  /** 按键累积的兜底文本（缓冲区内容对不上提示符时使用） */
  let typed = "";
  /** 期间出现过补全 / 方向键等，兜底文本不可信 */
  let typedDirty = false;
  /** 本会话首个提示符的尾字符（识别以 > 结尾的 cmd / PowerShell / fish 提示符） */
  let sessionPromptChar: string | null = null;
  /** 最近一次非续行提示符文本 */
  let mainPrompt: string | null = null;
  /** 续行中已确认的各段（非 null 表示正在续行） */
  let segments: string[] | null = null;
  let idleTimer: ReturnType<typeof setTimeout> | null = null;
  let disposed = false;

  /** 光标所在的绝对行号 */
  function cursorRow(): number {
    return term.buffer.active.baseY + term.buffer.active.cursorY;
  }

  /** 读取 from..to 的缓冲区内容：软折行直接拼接，硬换行用 \n 连接 */
  function scrapeRows(from: number, to: number): string {
    const buffer = term.buffer.active;
    let out = "";
    let started = false;
    for (let row = Math.max(from, 0); row <= to; row += 1) {
      const line = buffer.getLine(row);
      if (!line) continue;
      const trimRight = row === to || !buffer.getLine(row + 1)?.isWrapped;
      const text = trimRight
        ? line.translateToString(true)
        : line.translateToString(false, 0, term.cols);
      if (started && !line.isWrapped) out += "\n";
      out += text;
      started = true;
    }
    return out;
  }

  /** 光标之前同一行的文本（即提示符） */
  function textBeforeCursor(): string {
    const line = term.buffer.active.getLine(cursorRow());
    if (!line) return "";
    return line.translateToString(false, 0, term.buffer.active.cursorX);
  }

  /** 捕获当前行的提示符；续行中顺带校验上一行是否真的在等待续行 */
  function capturePromptText(): void {
    promptText = textBeforeCursor();
    if (sessionPromptChar === null) sessionPromptChar = promptEndChar(promptText);
    if (segments !== null && (!isContinuationPrompt(promptText) || promptText === mainPrompt)) {
      const finished = joinSegments(segments);
      segments = null;
      if (finished.trim()) onCommand(finished);
    }
    if (segments === null) mainPrompt = promptText;
  }

  /** 每行第一次按键时锚定起始行与提示符 */
  function ensureAnchor(): void {
    if (startRow === null) startRow = cursorRow();
    if (promptText === null) capturePromptText();
  }

  function resetLine(): void {
    promptText = null;
    startRow = null;
    typed = "";
    typedDirty = false;
  }

  /** 读出当前行去掉提示符后的文本 */
  function readLine(): string {
    const scraped = startRow === null ? "" : scrapeRows(startRow, cursorRow());
    if (promptText !== null && scraped.startsWith(promptText)) {
      return scraped.slice(promptText.length);
    }
    return typedDirty ? "" : typed;
  }

  function finishCommand(command: string): void {
    phase = "running";
    onCommand(command);
  }

  function submit(): void {
    const line = readLine();
    resetLine();
    if (segments !== null) {
      // 续行段：追加本段，仍以 \ 结尾则继续等待
      segments.push(line);
      if (isContinuationLine(line)) return;
      const command = joinSegments(segments);
      segments = null;
      if (command.trim()) finishCommand(command);
      return;
    }
    if (!line.trim()) return;
    if (isContinuationLine(line)) {
      segments = [line];
      return;
    }
    finishCommand(line);
  }

  /** 单个按键字符的状态处理 */
  function applyChar(ch: string): void {
    if (ch === "\r" || ch === "\n") {
      submit();
      return;
    }
    if (ch === "\x7f" || ch === "\x08") {
      typed = typed.slice(0, -1);
      return;
    }
    if (ch === "\x15") {
      // Ctrl+U：删除整行
      typed = "";
      return;
    }
    if (ch === "\x17") {
      // Ctrl+W：删除最后一个词
      typed = typed.replace(/\S+\s*$/, "");
      return;
    }
    if (ch === "\x03" || ch === "\x1a") {
      // Ctrl+C / Ctrl+Z：放弃当前行（含未完成的续行命令）
      resetLine();
      segments = null;
      return;
    }
    if (ch === "\x0c") {
      // Ctrl+L：提示符与当前行会重绘，下次按键时重新锚定行号（提示符文本不变）
      startRow = null;
      return;
    }
    if (ch < " ") {
      // 方向键（ESC 序列）、Tab 补全等：兜底文本不再可信
      typedDirty = true;
      return;
    }
    typed += ch;
  }

  function handleInput(data: string): void {
    if (disposed || phase !== "idle") return;
    // 去掉 bracketed paste 包装；粘贴的文本仍按普通字符累积
    const text = data.replace(/\x1b\[20[01]~/g, "");
    for (const ch of text) {
      if (phase !== "idle") break;
      ensureAnchor();
      applyChar(ch);
    }
  }

  /** running 阶段：输出静息后若光标停在提示符样式的行尾，认为命令已结束 */
  function checkPromptReturned(): void {
    if (disposed || phase !== "running") return;
    const buffer = term.buffer.active;
    // 全屏程序（vim / less / top）使用备用缓冲区，不视为回到提示符
    if (buffer.type === "alternate") return;
    const line = buffer.getLine(cursorRow());
    if (!line) return;
    const text = line.translateToString(true);
    // 光标之后还有内容，说明不在行尾（提示符后通常还跟着一个空格）
    if (buffer.cursorX < text.length) return;
    if (!isPromptLike(text, sessionPromptChar) || isSensitivePrompt(text)) return;
    phase = "idle";
    resetLine();
  }

  function handleOutput(): void {
    if (disposed || phase !== "running") return;
    if (idleTimer !== null) clearTimeout(idleTimer);
    idleTimer = setTimeout(() => {
      idleTimer = null;
      checkPromptReturned();
    }, IDLE_CHECK_MS);
  }

  function isAtPrompt(): boolean {
    return !disposed && phase === "idle";
  }

  function anchorPrompt(): void {
    if (disposed || phase !== "idle") return;
    ensureAnchor();
  }

  function markRunning(): void {
    if (disposed) return;
    resetLine();
    segments = null;
    phase = "running";
  }

  function dispose(): void {
    disposed = true;
    if (idleTimer !== null) {
      clearTimeout(idleTimer);
      idleTimer = null;
    }
  }

  return { handleInput, handleOutput, anchorPrompt, markRunning, isAtPrompt, dispose };
}
