import { describe, expect, it } from "vitest";
import {
  collapseAdjacent,
  formatHistoryTime,
  isContinuationLine,
  isContinuationPrompt,
  isPromptLike,
  isSensitivePrompt,
  joinSegments,
  promptEndChar,
} from "./commandHistory";
import type { CommandHistoryEntry } from "../types";

function entry(id: number, command: string, ts = id): CommandHistoryEntry {
  return { id, command, ts };
}

describe("command history helpers", () => {
  it("merges adjacent identical commands only", () => {
    const groups = collapseAdjacent([
      entry(1, "ls"),
      entry(2, "ls"),
      entry(3, "pwd"),
      entry(4, "ls"),
      entry(5, "ls", 99),
    ]);
    expect(groups.map((g) => [g.command, g.count, g.ids, g.lastTs])).toEqual([
      ["ls", 2, [1, 2], 2],
      ["pwd", 1, [3], 3],
      ["ls", 2, [4, 5], 99],
    ]);
  });

  it("returns no groups for empty input", () => {
    expect(collapseAdjacent([])).toEqual([]);
  });

  it("treats an odd number of trailing backslashes as continuation", () => {
    expect(isContinuationLine("echo a \\")).toBe(true);
    expect(isContinuationLine("echo a \\\\")).toBe(false);
    expect(isContinuationLine("echo a \\\\\\")).toBe(true);
    expect(isContinuationLine("echo a")).toBe(false);
    expect(isContinuationLine("")).toBe(false);
  });

  it("recognizes continuation prompts", () => {
    expect(isContinuationPrompt("> ")).toBe(true);
    expect(isContinuationPrompt("quote> ")).toBe(true);
    expect(isContinuationPrompt("More? ")).toBe(true);
    expect(isContinuationPrompt("… ")).toBe(true);
    expect(isContinuationPrompt("")).toBe(false);
    expect(isContinuationPrompt("user@host:~$ ")).toBe(false);
  });

  it("recognizes prompt-like lines with the session fallback", () => {
    expect(isPromptLike("user@host:~$ ", null)).toBe(true);
    expect(isPromptLike("root@host:~# ", null)).toBe(true);
    expect(isPromptLike("❯ ", null)).toBe(true);
    expect(isPromptLike("", null)).toBe(false);
    expect(isPromptLike("total 0", null)).toBe(false);
    // > 结尾的提示符（cmd / PowerShell / fish）依赖会话首个提示符的尾字符
    expect(isPromptLike("C:\\Users\\x>", null)).toBe(false);
    expect(isPromptLike("C:\\Users\\x>", ">")).toBe(true);
    expect(isPromptLike("user@host:~> ", ">")).toBe(true);
  });

  it("detects sensitive prompts", () => {
    expect(isSensitivePrompt("[sudo] password for user: ")).toBe(true);
    expect(isSensitivePrompt("Password: ")).toBe(true);
    expect(isSensitivePrompt("Enter passphrase for key: ")).toBe(true);
    expect(isSensitivePrompt("Verification code: ")).toBe(true);
    expect(isSensitivePrompt("user@host:~$ ")).toBe(false);
  });

  it("joins continuation segments and drops a dangling backslash", () => {
    expect(joinSegments(["echo a \\", "echo b"])).toBe("echo a \\\necho b");
    expect(joinSegments(["echo a \\", ""])).toBe("echo a ");
    expect(joinSegments(["echo a \\", "b \\", "c"])).toBe("echo a \\\nb \\\nc");
  });

  it("reports the prompt end character", () => {
    expect(promptEndChar("user@host:~$ ")).toBe("$");
    expect(promptEndChar("C:\\>")).toBe(">");
    expect(promptEndChar("   ")).toBeNull();
  });

  it("formats timestamps without milliseconds", () => {
    const stamp = new Date(2026, 11, 9, 8, 5, 7).getTime();
    expect(formatHistoryTime(stamp)).toBe("2026-12-09 08:05:07");
    expect(formatHistoryTime(Number.NaN)).toBe("NaN");
  });
});
