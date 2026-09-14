// composeFileReference 单测：多文件/绝对路径校验/空集（AC-P8-18）。

import { describe, it, expect } from "vitest";
import { isAbsolutePath, composeFileReference, filterAbsoluteFiles } from "./fileRef";

describe("isAbsolutePath", () => {
  it("以 / 开头 = 绝对路径", () => {
    expect(isAbsolutePath("/a/b/c.ts")).toBe(true);
    expect(isAbsolutePath("a/b.ts")).toBe(false);
    expect(isAbsolutePath("")).toBe(false);
  });

  // Windows 形态：此前只认 `/` 开头，导致 Windows 上拖入的文件被
  // filterAbsoluteFiles 全部静默丢弃（@file 引用整体不可用）。
  it("Windows 盘符 = 绝对路径", () => {
    expect(isAbsolutePath("C:\\Users\\me\\a.ts")).toBe(true);
    expect(isAbsolutePath("D:/proj/b.md")).toBe(true);
    expect(isAbsolutePath("c:\\lower.ts")).toBe(true);
  });

  it("Windows UNC = 绝对路径", () => {
    expect(isAbsolutePath("\\\\server\\share\\a.ts")).toBe(true);
  });

  it("相对路径与伪盘符不算绝对", () => {
    expect(isAbsolutePath(".\\rel.ts")).toBe(false);
    expect(isAbsolutePath("..\\rel.ts")).toBe(false);
    // 单字母后无分隔符不是盘符路径（避免把 `ab:\x` 一类误判）；
    // 也要挡住 URL scheme 形态 `C:foo`（相对当前盘的相对路径）
    expect(isAbsolutePath("C:foo.ts")).toBe(false);
    expect(isAbsolutePath("http://x/a.ts")).toBe(false);
  });
});

describe("composeFileReference", () => {
  it("单文件：@file:/abs/path", () => {
    expect(composeFileReference([{ path: "/a/b.md" }])).toBe("@file:/a/b.md");
  });

  it("多文件：换行拼接", () => {
    expect(composeFileReference([{ path: "/a" }, { path: "/b" }])).toBe("@file:/a\n@file:/b");
  });

  it("空集：输出空串", () => {
    expect(composeFileReference([])).toBe("");
  });
});

describe("filterAbsoluteFiles", () => {
  it("保留绝对路径、丢弃相对路径", () => {
    const out = filterAbsoluteFiles([{ path: "/a" }, { path: "b" }, { path: "/c" }]);
    expect(out).toEqual([{ path: "/a" }, { path: "/c" }]);
  });
});
