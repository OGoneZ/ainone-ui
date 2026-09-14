import { describe, it, expect } from "vitest";
import { appendInstallTail, nowStamp, INSTALL_TAIL_LINES } from "./installTail";

describe("安装进度尾迹（P46）", () => {
  it("首次追加：单行带时间戳", () => {
    expect(appendInstallTail(undefined, "开始安装", "10:00:01")).toBe("10:00:01 开始安装");
  });

  it("逐行追加：每行各自带戳（能看出最后一条停在何时）", () => {
    let tail = appendInstallTail(undefined, "第一行", "10:00:01");
    tail = appendInstallTail(tail, "第二行", "10:00:05");
    expect(tail).toBe("10:00:01 第一行\n10:00:05 第二行");
  });

  // 关键：只保留最近 N 行。安装输出可能成千上万行，全留在 state 里会拖垮渲染；
  // 但也不能太少——3 行看不出「在推进还是停了」。
  it("只保留最近 N 行", () => {
    let tail: string | undefined = undefined;
    for (let i = 1; i <= INSTALL_TAIL_LINES + 5; i++) {
      tail = appendInstallTail(tail, `行${i}`, "10:00:00");
    }
    const lines = (tail ?? "").split("\n");
    expect(lines).toHaveLength(INSTALL_TAIL_LINES);
    // 保留的是**最后** N 行，不是最前 N 行
    expect(lines[lines.length - 1]).toContain(`行${INSTALL_TAIL_LINES + 5}`);
    expect(lines[0]).toContain(`行${6}`);
  });

  it("空状态 + 空串行也不崩", () => {
    expect(appendInstallTail("", "x", "09:00:00")).toBe("09:00:00 x");
  });

  it("时间戳格式为 HH:MM:SS 且补零", () => {
    expect(nowStamp(new Date(2026, 8, 14, 9, 5, 3))).toBe("09:05:03");
    expect(nowStamp(new Date(2026, 8, 14, 23, 59, 59))).toBe("23:59:59");
    expect(nowStamp(new Date(2026, 8, 14, 0, 0, 0))).toBe("00:00:00");
  });
});
