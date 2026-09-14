// 路径规范化纯函数：与 Rust workspaces.rs 的 normalize_path 保持一致（去尾部分隔符 + 小写）。
// 用于前端判断「同一目录」是否已被工作区占用，避免与 Rust 侧按 cwd 去重的语义不一致。
//
// 分隔符两平台都要去：Windows 路径用 `\`，只去 `/` 会让 `C:\proj\` 与 `C:\proj`
// 被判成两个不同工作区。**改这里必须同步改 Rust 侧**，否则两侧去重口径分叉。

export function normPath(p: string): string {
  return p.replace(/[/\\]+$/, "").toLowerCase();
}
