// 安装进度尾迹（P46）：安装卡片下方滚动显示的最近若干行。
//
// 为什么要**打时间戳**：安装卡住时界面会静止，用户无法分辨「正在下载」与
// 「已经死了」。真机事故：桥装静默 15 分钟直到超时，界面全程无任何线索。
// 有了时间戳，最后一条停在几点一眼可见 —— 「3 分钟没动了」是用户能直接读出的信号。
//
// 为什么**可注入 stamp**：便于单测断言，不必依赖当前时间。

/** 尾迹保留行数。够看出「进度在推进」，又不至于把卡片撑得太高。 */
export const INSTALL_TAIL_LINES = 8;

/** 把一行追加进尾迹：打时间戳、只保留最近 N 行。 */
export function appendInstallTail(
  prev: string | undefined,
  line: string,
  stamp: string,
): string {
  const entry = `${stamp} ${line}`;
  const body = prev ? `${prev}\n${entry}` : entry;
  return body.split("\n").slice(-INSTALL_TAIL_LINES).join("\n");
}

/** 当前时刻的 HH:MM:SS（供调用方每行取一次，保证戳的是真实到达时间）。 */
export function nowStamp(d: Date = new Date()): string {
  return [d.getHours(), d.getMinutes(), d.getSeconds()]
    .map((n) => String(n).padStart(2, "0"))
    .join(":");
}
