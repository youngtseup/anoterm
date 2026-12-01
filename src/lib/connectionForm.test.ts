import { describe, expect, it } from "vitest";
import {
  PASSWORD_MASK,
  clearCredentialMask,
  credentialMask,
  toSubmitCredentials,
} from "./connectionForm";

describe("connectionForm credentials", () => {
  it("masks only saved credentials", () => {
    expect(credentialMask(true)).toBe(PASSWORD_MASK);
    expect(credentialMask(false)).toBe("");
  });

  it("clears mask values but keeps real input", () => {
    expect(clearCredentialMask(PASSWORD_MASK)).toBe("");
    expect(clearCredentialMask("secret")).toBe("secret");
    expect(clearCredentialMask("")).toBe("");
  });

  it("clears both credential fields for submission", () => {
    const input = toSubmitCredentials({
      host: "example.com",
      password: PASSWORD_MASK,
      keyPassphrase: PASSWORD_MASK,
    });
    expect(input).toEqual({
      host: "example.com",
      password: "",
      keyPassphrase: "",
    });
  });

  it("preserves newly typed credentials", () => {
    const input = toSubmitCredentials({
      password: "new-password",
      keyPassphrase: "new-passphrase",
    });
    expect(input.password).toBe("new-password");
    expect(input.keyPassphrase).toBe("new-passphrase");
  });
});
