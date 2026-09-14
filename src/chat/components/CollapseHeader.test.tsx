// @vitest-environment jsdom
// P47 折叠头原语测试：受控语义（宿主说了算）+ 无障碍展开位 + 待处理脉冲点。
// 这是「弹出面板可收起」的公共契约——各面板（提问卡/权限卡/批注卡）都靠它。
import { describe, it, expect, vi, afterEach } from "vitest";
import { render, screen, cleanup } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { CollapseHeader } from "./CollapseHeader";

afterEach(cleanup);

describe("CollapseHeader（P47）", () => {
  it("open=false → body 不挂载；aria-expanded 反映折叠态", () => {
    render(
      <CollapseHeader open={false} onToggle={vi.fn()} title="待回答 1 题" testId="x">
        <div>内容</div>
      </CollapseHeader>,
    );
    expect(screen.getByRole("button", { expanded: false })).toBeInTheDocument();
    expect(screen.queryByText("内容")).not.toBeInTheDocument();
  });

  it("open=true → body 挂载且内容可见", () => {
    render(
      <CollapseHeader open onToggle={vi.fn()} title="t" testId="x">
        <div>内容</div>
      </CollapseHeader>,
    );
    expect(screen.getByRole("button", { expanded: true })).toBeInTheDocument();
    expect(screen.getByText("内容")).toBeInTheDocument();
  });

  it("点击头 → onToggle 被调一次（受控：自身不改状态）", async () => {
    const onToggle = vi.fn();
    render(
      <CollapseHeader open onToggle={onToggle} title="t" testId="x">
        <div>内容</div>
      </CollapseHeader>,
    );
    await userEvent.setup().click(screen.getByRole("button"));
    expect(onToggle).toHaveBeenCalledTimes(1);
    // 宿主没翻 open → body 仍在（证明组件不自持状态）
    expect(screen.getByText("内容")).toBeInTheDocument();
  });

  it("折叠态仍显示 title 与 badge——折起不能丢掉「有待处理项」", () => {
    render(
      <CollapseHeader open={false} onToggle={vi.fn()} title="Agent 在提问" badge="待答 2 题" attention>
        <div>内容</div>
      </CollapseHeader>,
    );
    expect(screen.getByText("Agent 在提问")).toBeInTheDocument();
    expect(screen.getByText("待答 2 题")).toBeInTheDocument();
  });

  it("attention → 有脉冲点；关闭时无", () => {
    const { container, unmount } = render(
      <CollapseHeader open={false} onToggle={vi.fn()} title="t" attention testId="x">
        <div>内容</div>
      </CollapseHeader>,
    );
    expect(container.querySelector(".collapse-pulse")).not.toBeNull();
    unmount();
    const { container: c2 } = render(
      <CollapseHeader open={false} onToggle={vi.fn()} title="t" testId="x">
        <div>内容</div>
      </CollapseHeader>,
    );
    expect(c2.querySelector(".collapse-pulse")).toBeNull();
  });
});
