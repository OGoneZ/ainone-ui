// @vitest-environment jsdom
// AskCard 提问卡测试（F-12-2，AC-P12-6/7/8 + P47）：
// 渲染单选/多选/自由填写 → 未全答提交禁用 → 作答提交 → 已回答态 + 答案回传；拒绝走 decline。
// P47 增量：自由填写常显（不必先点「其他」）、纯自由题直出输入框、整卡可折叠。
import { describe, expect, it, vi, afterEach } from "vitest";
import { render, screen, cleanup } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AskCard } from "./AskCard";
import { OTHER_PREFIX, type AskCardQuestion } from "@/chat/logic/askCard";

afterEach(cleanup);

const qs: AskCardQuestion[] = [
  { question: "用哪个方案？", options: ["方案 A", "方案 B"], multi: false, key: "q0", customKey: "q0_custom" },
  { question: "要哪些功能？", options: ["日志", "通知"], multi: true, key: "q1", customKey: "q1_custom" },
];

describe("AskCard（F-12-2）", () => {
  it("渲染问题与选项（单选/多选各有自由填写行）", () => {
    render(<AskCard questions={qs} onAnswer={vi.fn()} onDecline={vi.fn()} />);
    expect(screen.getByText("用哪个方案？")).toBeInTheDocument();
    expect(screen.getByText("方案 A")).toBeInTheDocument();
    expect(screen.getByText("要哪些功能？")).toBeInTheDocument();
    expect(screen.getAllByLabelText("其他（自行填写）").length).toBe(2);
  });

  it("未全部作答 → 提交禁用；全答后可提交并回传答案", async () => {
    const onAnswer = vi.fn();
    render(<AskCard questions={qs} onAnswer={onAnswer} onDecline={vi.fn()} />);
    const user = userEvent.setup();
    const submitBtn = screen.getByRole("button", { name: "提交回答" });
    expect(submitBtn).toBeDisabled();

    // 答第 1 题（单选）
    await user.click(screen.getByText("方案 B"));
    expect(submitBtn).toBeDisabled(); // 第 2 题未答
    // 答第 2 题（多选）
    await user.click(screen.getByText("日志"));
    expect(submitBtn).toBeEnabled();

    await user.click(submitBtn);
    expect(onAnswer).toHaveBeenCalledWith({
      "用哪个方案？": "方案 B",
      "要哪些功能？": ["日志"],
    });
    expect(await screen.findByTestId("ask-answered")).toBeInTheDocument();
  });

  it("拒绝回答 → onDecline 被调，卡片进入已回答态", async () => {
    const onDecline = vi.fn();
    render(<AskCard questions={qs} onAnswer={vi.fn()} onDecline={onDecline} />);
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "拒绝回答" }));
    expect(onDecline).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("ask-answered")).toBeInTheDocument();
  });

  it("已回答态下操作按钮消失（防重复提交）", async () => {
    render(<AskCard questions={qs} onAnswer={vi.fn()} onDecline={vi.fn()} />);
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "拒绝回答" }));
    expect(screen.queryByRole("button", { name: "提交回答" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "拒绝回答" })).not.toBeInTheDocument();
  });
});

// —— P47 回归：自由输入常显 + 折叠 ——

describe("AskCard · P47 自由输入与折叠", () => {
  it("自由填写行常显：不点任何选项就能直接打字（旧实现须先点「其他」圆点）", () => {
    render(<AskCard questions={qs} onAnswer={vi.fn()} onDecline={vi.fn()} />);
    const inputs = screen.getAllByLabelText("其他（自行填写）");
    expect(inputs).toHaveLength(2);
    // 常显 = 立刻可编辑，不需要前置点击
    expect(inputs[0]).toBeEnabled();
  });

  it("直接打字即作答：内容以「其他：」前缀编码回传（桥按此剥离）", async () => {
    const onAnswer = vi.fn();
    render(<AskCard questions={qs} onAnswer={onAnswer} onDecline={vi.fn()} />);
    const user = userEvent.setup();
    const [single, multi] = screen.getAllByLabelText("其他（自行填写）");
    await user.type(single, "用 OAuth");
    await user.type(multi, "要埋点");
    const submitBtn = screen.getByRole("button", { name: "提交回答" });
    expect(submitBtn).toBeEnabled(); // 两题仅靠自由文本即算答完
    await user.click(submitBtn);
    expect(onAnswer).toHaveBeenCalledWith({
      "用哪个方案？": OTHER_PREFIX + "用 OAuth",
      "要哪些功能？": [OTHER_PREFIX + "要埋点"],
    });
  });

  it("单选已选枚举后打字 → 自由文本取代枚举选择（对齐桥的回读优先级）", async () => {
    const onAnswer = vi.fn();
    render(<AskCard questions={qs} onAnswer={onAnswer} onDecline={vi.fn()} />);
    const user = userEvent.setup();
    await user.click(screen.getByText("方案 A"));
    await user.type(screen.getAllByLabelText("其他（自行填写）")[0], "都不合适");
    await user.type(screen.getAllByLabelText("其他（自行填写）")[1], "随便");
    await user.click(screen.getByRole("button", { name: "提交回答" }));
    expect(onAnswer).toHaveBeenCalledWith({
      "用哪个方案？": OTHER_PREFIX + "都不合适",
      "要哪些功能？": [OTHER_PREFIX + "随便"],
    });
  });

  it("纯自由文本题（无枚举）→ 只出输入行，不渲染空选项组", () => {
    const bare: AskCardQuestion[] = [
      { question: "项目叫什么？", options: [], multi: false, key: "name" },
    ];
    render(<AskCard questions={bare} onAnswer={vi.fn()} onDecline={vi.fn()} />);
    expect(screen.getByLabelText("填写回答")).toBeInTheDocument();
    expect(screen.queryByRole("radio")).not.toBeInTheDocument();
  });

  it("枚举题但 harness 没给自由填写字段 → 不渲染输入行（打出的字无从送达）", () => {
    const noCustom: AskCardQuestion[] = [
      { question: "颜色？", options: ["红", "绿"], multi: false, key: "color" },
    ];
    render(<AskCard questions={noCustom} onAnswer={vi.fn()} onDecline={vi.fn()} />);
    expect(screen.queryByLabelText("其他（自行填写）")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("填写回答")).not.toBeInTheDocument();
    expect(screen.getByText("红")).toBeInTheDocument(); // 选项照常
  });

  it("默认展开，可折起；折起后仍显示「待答 N 题」+ 脉冲点（不能漏答）", async () => {
    render(<AskCard questions={qs} onAnswer={vi.fn()} onDecline={vi.fn()} />);
    const user = userEvent.setup();
    expect(screen.getByRole("button", { expanded: true })).toBeInTheDocument();
    expect(screen.getByText("用哪个方案？")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { expanded: true }));
    // 折起：题目不可见
    expect(screen.queryByText("用哪个方案？")).not.toBeInTheDocument();
    // 但「还有 2 题没答」必须仍然可见
    expect(screen.getByText("待答 2 题")).toBeInTheDocument();
    expect(document.querySelector(".collapse-pulse")).not.toBeNull();
  });

  it("折叠态随作答进度更新计数；答完提示可提交", async () => {
    render(<AskCard questions={qs} onAnswer={vi.fn()} onDecline={vi.fn()} />);
    const user = userEvent.setup();
    await user.click(screen.getByText("方案 A"));
    await user.click(screen.getByText("日志"));
    expect(screen.getByText("已答完，可提交")).toBeInTheDocument();
    expect(document.querySelector(".collapse-pulse")).toBeNull();
  });

  it("折起不妨碍提交：展开后答案仍在，可正常提交", async () => {
    const onAnswer = vi.fn();
    render(<AskCard questions={qs} onAnswer={onAnswer} onDecline={vi.fn()} />);
    const user = userEvent.setup();
    await user.click(screen.getByText("方案 A"));
    await user.click(screen.getByText("日志"));
    await user.click(screen.getByRole("button", { expanded: true })); // 折起
    await user.click(screen.getByRole("button", { expanded: false })); // 再展开
    await user.click(screen.getByRole("button", { name: "提交回答" }));
    expect(onAnswer).toHaveBeenCalledWith({ "用哪个方案？": "方案 A", "要哪些功能？": ["日志"] });
  });
});
