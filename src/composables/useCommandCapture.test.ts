import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  IDLE_CHECK_MS,
  useCommandCapture,
  type CaptureTerminal,
  type CommandCapture,
} from "./useCommandCapture";

const PROMPT = "user@host:~$ ";

/** 模拟 xterm 缓冲区：按字符覆盖写入，支持硬换行、软折行与光标移动 */
function createFakeTerm(cols = 40) {
  const rows: { text: string; wrapped: boolean }[] = [{ text: "", wrapped: false }];
  const buffer = {
    type: "normal",
    baseY: 0,
    cursorX: 0,
    cursorY: 0,
    getLine(y: number) {
      const row = rows[y];
      if (!row) return undefined;
      return {
        isWrapped: row.wrapped,
        translateToString(trimRight = false, startColumn = 0, endColumn?: number) {
          const end = endColumn ?? cols;
          const out = row.text.padEnd(cols, " ").slice(startColumn, end);
          return trimRight ? out.replace(/\s+$/, "") : out;
        },
      };
    },
  };

  function ensureRow(y: number) {
    while (rows.length <= y) rows.push({ text: "", wrapped: false });
  }

  /** 在光标处写入文本（\n 换行、\r 回到行首），模拟终端回显与输出 */
  function print(text: string) {
    for (const ch of text) {
      if (ch === "\r") {
        buffer.cursorX = 0;
        continue;
      }
      if (ch === "\n") {
        buffer.cursorY += 1;
        buffer.cursorX = 0;
        ensureRow(buffer.cursorY);
        continue;
      }
      if (buffer.cursorX >= cols) {
        buffer.cursorY += 1;
        buffer.cursorX = 0;
        ensureRow(buffer.cursorY);
        rows[buffer.cursorY].wrapped = true;
      }
      const row = rows[buffer.cursorY];
      const head = row.text.slice(0, buffer.cursorX).padEnd(buffer.cursorX, " ");
      row.text = head + ch + row.text.slice(buffer.cursorX + 1);
      buffer.cursorX += 1;
    }
  }

  return {
    term: { cols, buffer: { active: buffer } } as unknown as CaptureTerminal,
    buffer,
    print,
  };
}

interface Harness {
  fake: ReturnType<typeof createFakeTerm>;
  capture: CommandCapture;
  commands: string[];
}

function setup(cols?: number): Harness {
  const fake = createFakeTerm(cols);
  const commands: string[] = [];
  const capture = useCommandCapture(fake.term, (command) => commands.push(command));
  return { fake, capture, commands };
}

/** 用户输入并回车（回显先于 Enter 到达终端缓冲区） */
function typeAndEnter(harness: Harness, text: string) {
  harness.capture.handleInput(text);
  harness.fake.print(text);
  harness.capture.handleInput("\r");
}

/** 命令输出与下一个提示符到达，并走完静息计时器 */
function emitOutput(harness: Harness, output: string, prompt = PROMPT) {
  harness.fake.print(`\r\n${output ? `${output}\r\n` : ""}${prompt}`);
  harness.capture.handleOutput();
  vi.advanceTimersByTime(IDLE_CHECK_MS);
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("useCommandCapture", () => {
  it("captures a typed command and strips the prompt", () => {
    const harness = setup();
    harness.fake.print(PROMPT);
    typeAndEnter(harness, "ls -la");
    expect(harness.commands).toEqual(["ls -la"]);
    expect(harness.capture.isAtPrompt()).toBe(false);
  });

  it("ignores enter on an empty prompt line", () => {
    const harness = setup();
    harness.fake.print(PROMPT);
    harness.capture.handleInput("\r");
    expect(harness.commands).toEqual([]);
    expect(harness.capture.isAtPrompt()).toBe(true);
  });

  it("returns to the prompt after output and captures the next command", () => {
    const harness = setup();
    harness.fake.print(PROMPT);
    typeAndEnter(harness, "pwd");
    emitOutput(harness, "/home/user");
    expect(harness.capture.isAtPrompt()).toBe(true);
    typeAndEnter(harness, "ls");
    expect(harness.commands).toEqual(["pwd", "ls"]);
  });

  it("ignores input while a command runs (no password capture)", () => {
    const harness = setup();
    harness.fake.print(PROMPT);
    typeAndEnter(harness, "sudo ls");
    harness.fake.print("\r\n[sudo] password for user: ");
    harness.capture.handleOutput();
    vi.advanceTimersByTime(IDLE_CHECK_MS);
    expect(harness.capture.isAtPrompt()).toBe(false);

    harness.capture.handleInput("hunter2");
    harness.capture.handleInput("\r");
    emitOutput(harness, "file.txt");
    expect(harness.commands).toEqual(["sudo ls"]);
    expect(harness.capture.isAtPrompt()).toBe(true);
  });

  it("recognizes > prompts with the session fallback (cmd / PowerShell)", () => {
    const harness = setup();
    harness.fake.print("C:\\Users\\x>");
    typeAndEnter(harness, "dir");
    emitOutput(harness, "file.txt", "C:\\Users\\x>");
    expect(harness.capture.isAtPrompt()).toBe(true);
    typeAndEnter(harness, "cd ..");
    expect(harness.commands).toEqual(["dir", "cd .."]);
  });

  it("does not record a reverse-search line that does not match the prompt", () => {
    const harness = setup();
    harness.fake.print(PROMPT);
    harness.capture.handleInput("\x12"); // Ctrl+R
    harness.capture.handleInput("ls");
    harness.fake.print("\r(reverse-i-search)`ls': ls -la");
    harness.capture.handleInput("\r");
    expect(harness.commands).toEqual([]);
  });

  it("joins soft-wrapped long lines", () => {
    const harness = setup(20);
    harness.fake.print(PROMPT);
    typeAndEnter(harness, "echo 1234567890123456789");
    expect(harness.commands).toEqual(["echo 1234567890123456789"]);
  });

  it("joins backslash continuation lines", () => {
    const harness = setup();
    harness.fake.print(PROMPT);
    typeAndEnter(harness, "echo a \\");
    harness.fake.print("\r\n> ");
    typeAndEnter(harness, "echo b");
    expect(harness.commands).toEqual(["echo a \\\necho b"]);
    expect(harness.capture.isAtPrompt()).toBe(false);
  });

  it("supports three continuation segments", () => {
    const harness = setup();
    harness.fake.print(PROMPT);
    typeAndEnter(harness, "echo a \\");
    harness.fake.print("\r\n> ");
    typeAndEnter(harness, "b \\");
    harness.fake.print("\r\n> ");
    typeAndEnter(harness, "c");
    expect(harness.commands).toEqual(["echo a \\\nb \\\nc"]);
  });

  it("does not treat an even number of backslashes as continuation", () => {
    const harness = setup();
    harness.fake.print(PROMPT);
    typeAndEnter(harness, "echo a \\\\");
    expect(harness.commands).toEqual(["echo a \\\\"]);
  });

  it("normalizes an empty continuation line", () => {
    const harness = setup();
    harness.fake.print(PROMPT);
    typeAndEnter(harness, "echo a \\");
    harness.fake.print("\r\n> ");
    harness.capture.handleInput("\r");
    expect(harness.commands).toEqual(["echo a "]);
  });

  it("keeps the pending line when the next prompt is not a continuation prompt", () => {
    const harness = setup();
    harness.fake.print("C:\\>");
    // cmd 不支持 \ 续行：按续行等待后，下一次按键时按提示符校验补记
    typeAndEnter(harness, "dir \\");
    expect(harness.commands).toEqual([]);
    harness.fake.print("\r\nfile.txt\r\nC:\\>");
    harness.capture.handleInput("c");
    expect(harness.commands).toEqual(["dir \\"]);
  });

  it("drops the pending line on Ctrl+C", () => {
    const harness = setup();
    harness.fake.print(PROMPT);
    typeAndEnter(harness, "echo a \\");
    harness.fake.print("\r\n> ");
    harness.capture.handleInput("\x03");
    harness.fake.print("^C\r\n" + PROMPT);
    expect(harness.commands).toEqual([]);
    typeAndEnter(harness, "ls");
    expect(harness.commands).toEqual(["ls"]);
  });

  it("does not return to idle on alt-screen programs", () => {
    const harness = setup();
    harness.fake.print(PROMPT);
    typeAndEnter(harness, "vim");
    harness.fake.buffer.type = "alternate";
    harness.fake.print("\r\n~");
    harness.capture.handleOutput();
    vi.advanceTimersByTime(IDLE_CHECK_MS);
    expect(harness.capture.isAtPrompt()).toBe(false);

    harness.fake.buffer.type = "normal";
    emitOutput(harness, "");
    expect(harness.capture.isAtPrompt()).toBe(true);
  });

  it("captures text inserted externally after anchoring the prompt", () => {
    const harness = setup();
    harness.fake.print(PROMPT);
    harness.capture.anchorPrompt();
    // 远端回显历史面板填入的命令（不经过按键）
    harness.fake.print("ls -la");
    harness.capture.handleInput("\r");
    expect(harness.commands).toEqual(["ls -la"]);
  });

  it("captures a multi-line command inserted externally as one command", () => {
    const harness = setup();
    harness.fake.print(PROMPT);
    harness.capture.anchorPrompt();
    harness.fake.print("echo a \\\necho b");
    harness.capture.handleInput("\r");
    expect(harness.commands).toEqual(["echo a \\\necho b"]);
  });

  it("ignores keys after markRunning until the prompt returns", () => {
    const harness = setup();
    harness.fake.print(PROMPT);
    harness.capture.anchorPrompt();
    harness.capture.markRunning();
    harness.capture.handleInput("x\r");
    expect(harness.commands).toEqual([]);
    emitOutput(harness, "ok");
    expect(harness.capture.isAtPrompt()).toBe(true);
  });

  it("captures a command longer than the terminal width with wrap", () => {
    const harness = setup(16);
    harness.fake.print(PROMPT);
    typeAndEnter(harness, "echo abcdefghij");
    expect(harness.commands).toEqual(["echo abcdefghij"]);
  });
});
