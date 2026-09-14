// P47 折叠头（薄原语）：把 PlanBar 手写的「chevron 旋转 + aria-expanded」折叠头
// 抽成一处，供提问卡 / 权限卡 / 批注卡等「弹出后遮挡聊天内容」的面板复用。
//
// 形态与 PlanBar（P9 F-9-1）逐行同构，沿用其视觉与无障碍约定：
//   - 整头是一颗 <button aria-expanded>，键盘可达
//   - ChevronRightIcon 展开时 rotate(90deg)
// 刻意不引入 radix ui/collapsible：仓库现有 4 处折叠（PlanBar、ActivityGroupCard、
// DiffCommentsBar、QueueDock）全是手写 useState + aria-expanded + chevron，
// 且不需要高度动画；引一层间接只增依赖（ui/collapsible.tsx 至今零引用即是佐证）。
//
// 受控组件：open / onToggle 由宿主持有——宿主需要「新请求到达时复位为展开」的语义，
// 与 DiffCommentsBar 的既有约定一致。
//
// 折叠 ≠ 放弃：调用方必须在 title/badge 里保留「有待处理项」的信息量，
// 否则用户折起后漏答（elicitation 无超时，agent 会一直悬挂）。

import type { ReactNode } from "react";
import { ChevronRightIcon } from "@/components/ui/icons";

interface Props {
  open: boolean;
  onToggle: () => void;
  /** 折叠头主文案（折叠态唯一的上下文来源，须自足） */
  title: ReactNode;
  /** 右侧徽标（计数等） */
  badge?: ReactNode;
  /** 有待用户处理的事实时加脉冲点（如「待回答 N 题」） */
  attention?: boolean;
  testId?: string;
  children: ReactNode;
}

export function CollapseHeader({
  open,
  onToggle,
  title,
  badge,
  attention = false,
  testId,
  children,
}: Props) {
  return (
    <div className="collapse-section" data-testid={testId} data-open={open ? "true" : "false"}>
      <button
        type="button"
        role="button"
        aria-expanded={open}
        className="collapse-head"
        onClick={onToggle}
      >
        <span
          className="inline-flex transition-transform"
          style={{
            transform: open ? "rotate(90deg)" : "none",
            transitionDuration: "var(--motion-fast)",
          }}
        >
          <ChevronRightIcon style={{ width: 13, height: 13, strokeWidth: 1.75 }} />
        </span>
        {attention && <span className="collapse-pulse" aria-hidden="true" />}
        <span className="collapse-title">{title}</span>
        {badge != null && <span className="collapse-badge">{badge}</span>}
      </button>
      {open && (
        <div className="collapse-body" data-testid={testId ? `${testId}-body` : undefined}>
          {children}
        </div>
      )}
    </div>
  );
}
