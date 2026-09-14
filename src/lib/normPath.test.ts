import { describe, it, expect } from "vitest";
import { normPath } from "./normPath";

describe("路径规范化（与 Rust normalize_path 对齐）", () => {
  it("去尾部斜杠", () => {
    expect(normPath("/a/b/")).toBe("/a/b");
    expect(normPath("/a/b")).toBe("/a/b");
  });

  it("大小写不敏感", () => {
    expect(normPath("/Users/Dev")).toBe("/users/dev");
  });

  it("不同路径不同", () => {
    expect(normPath("/a/b")).not.toBe("/a/c");
  });

  // Windows 分隔符：只去 `/` 会让 `C:\proj\` 与 `C:\proj` 被判成两个不同工作区
  // （重复入库、会话归组错乱）。两侧口径必须一致。
  it("去尾部反斜杠（Windows 路径）", () => {
    expect(normPath("C:\\Users\\me\\proj\\")).toBe("c:\\users\\me\\proj");
    expect(normPath("C:\\Users\\me\\proj")).toBe("c:\\users\\me\\proj");
  });

  it("Windows 盘符大小写不敏感", () => {
    expect(normPath("D:\\Dev")).toBe(normPath("d:\\dev"));
  });

  it("混合分隔符的尾段一并去掉", () => {
    // 用户手输或拼接可能产生 `C:\a/b\`，尾部两种分隔符都要清干净
    expect(normPath("C:\\a/b\\")).toBe("c:\\a/b");
    expect(normPath("C:\\a\\b//")).toBe("c:\\a\\b");
  });

  // 核心不变量：同一路径「带尾部分隔符」与「不带」必须等价——
  // 这正是本函数存在的理由（工作区去重），比逐个举例更能守住意图。
  it("带尾分隔符与不带等价（两平台）", () => {
    const pairs: [string, string][] = [
      ["/a/b/", "/a/b"],
      ["/a/b", "/a/b"],
      ["C:\\Users\\me\\proj\\", "C:\\Users\\me\\proj"],
      ["C:\\Users\\me\\proj", "C:\\Users\\me\\proj"],
    ];
    for (const [withSep, without] of pairs) {
      expect(normPath(withSep)).toBe(normPath(without));
    }
  });
});
