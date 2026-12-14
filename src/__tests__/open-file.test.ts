import { describe, expect, it } from "vitest";
import { externalFilePath } from "../components/agentic/open-file";

describe("externalFilePath", () => {
  it("passes an absolute POSIX path through", () => {
    expect(externalFilePath("/work/braid", "/etc/hosts")).toBe("/etc/hosts");
  });

  it("passes a Windows drive path through", () => {
    expect(externalFilePath("C:\\work", "C:\\work\\index.html")).toBe(
      "C:\\work\\index.html",
    );
    expect(externalFilePath("C:\\work", "D:/work/index.html")).toBe(
      "D:/work/index.html",
    );
  });

  it("passes a UNC path through", () => {
    expect(externalFilePath("C:\\work", "\\\\server\\share\\index.html")).toBe(
      "\\\\server\\share\\index.html",
    );
  });

  it("joins a relative path onto a root without its trailing slashes", () => {
    expect(externalFilePath("/work/braid/", "src/app/App.tsx")).toBe(
      "/work/braid/src/app/App.tsx",
    );
    expect(externalFilePath("/work/braid///", "index.html")).toBe(
      "/work/braid/index.html",
    );
  });

  it("returns null for a relative path without a root", () => {
    expect(externalFilePath("", "src/app/App.tsx")).toBeNull();
    expect(externalFilePath("   ", "src/app/App.tsx")).toBeNull();
  });

  it("returns null when the path carries a parent segment", () => {
    expect(externalFilePath("/work/braid", "../secret.txt")).toBeNull();
    expect(externalFilePath("/work/braid", "src/../../secret.txt")).toBeNull();
    expect(externalFilePath("/work/braid", "/work/../secret.txt")).toBeNull();
  });

  it("returns null for an empty path", () => {
    expect(externalFilePath("/work/braid", "")).toBeNull();
    expect(externalFilePath("/work/braid", "   ")).toBeNull();
  });
});
