// @vitest-environment jsdom
// P50 集成：中断轮（turn 跑一半时进程被关闭）的前端可回看性。
// 意图：JSONL 只在 turn 收口时追加，流式中 agent 已做的工具调用/正文只活在内存。
// 进程被杀 → 重开只剩用户那条消息，看起来「这轮什么都没发生」（agent 侧上下文
// 其实完好，harness 自己存了 transcript）。草稿是这一轮唯一的副本，必须补回。
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { StrictMode } from "react";
import { render, screen, cleanup, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ChatPanel } from "@/chat/ChatPanel";
import { useSessionStore } from "../store/sessionStore";
import { openSession } from "../acp/session";
import type { AcpSession } from "../acp/session";
import type { AdapterWithStatus } from "../ipc/adapters";
import { rateStoreClear } from "../chat/hooks/streamRateStore";
import { serializeDraft, type BlockMsg } from "../acp/message-log";
import { logRead, logAppend, draftRead, draftWrite, draftClear } from "../ipc/sessions";

vi.mock("../acp/session", async (importOriginal) => {
  const mod = await importOriginal<typeof import("../acp/session")>();
  return { ...mod, openSession: vi.fn() };
});
vi.mock("../ipc/sessions", () => ({
  logRead: vi.fn(),
  logAppend: vi.fn().mockResolvedValue(undefined),
  logTruncate: vi.fn().mockResolvedValue(undefined),
  logCopy: vi.fn().mockResolvedValue(undefined),
  draftRead: vi.fn().mockResolvedValue(""),
  draftWrite: vi.fn().mockResolvedValue(undefined),
  draftClear: vi.fn().mockResolvedValue(undefined),
}));
vi.mock("../lib/logger", () => ({ logger: { trace: vi.fn(), debug: vi.fn(), info: vi.fn(), warn: vi.fn(), error: vi.fn() } }));
vi.mock("@tanstack/react-virtual", () => ({
  useVirtualizer: (opts: { count: number }) => {
    const items = Array.from({ length: opts.count }, (_, index) => ({ key: index, index, start: 0 }));
    return { getTotalSize: () => opts.count * 80, getVirtualItems: () => items, measureElement: () => {} };
  },
}));

const mockOpen = vi.mocked(openSession);
const mockLogRead = vi.mocked(logRead);
const mockLogAppend = vi.mocked(logAppend);
const mockDraftRead = vi.mocked(draftRead);
const mockDraftWrite = vi.mocked(draftWrite);
const mockDraftClear = vi.mocked(draftClear);

const adapter: AdapterWithStatus = {
  id: "omp", name: "Oh My Pi", program: "omp", args: [], cwd: ".", logo: "#7c3aed",
  available: true, state: "ready" as const, resolvedPath: null, source: null, bridge: null, cli: null, auth: { state: "none", detail: "" }, cliVersion: null, contextWindowUnsupported: null,
};

function fakeSession(events: Array<{ type: string; [k: string]: any }>): AcpSession {
  return {
    sessionId: "s-test", capabilities: null, agentInfo: null, sessionOrigin: "new",
    listSessions: null, configOptions: null, setConfigOption: async () => null,
    prompt: async (_t: string, onOutgoing: (e: any) => void) => {
      for (const e of events) {
        // _gate 不是事件，是「把 turn 卡在半途」的测试闸门——同步跑完的 turn 会让
        // 收口先于 rAF 帧，草稿窗口根本不存在
        if (e.type === "_gate") {
          await e.promise;
          continue;
        }
        onOutgoing(e);
      }
    },
    cancel: async () => {}, fork: async () => "s-forked", listProviders: async () => [],
    recycle: async () => {}, dispose: async () => {},
  } as unknown as AcpSession;
}

/** 中断轮草稿里的典型内容：思考 + 一次已完成的工具调用（正是用户「看不到」的东西） */
const draftBlocks: BlockMsg[] = [
  { kind: "thought", text: "先看看目录结构" },
  { kind: "tool", toolCallId: "t1", title: "bash", status: "completed", content: [{ kind: "text", text: "ok" }] },
];
const userLine = JSON.stringify({ role: "user", text: "帮我看看项目" });

beforeEach(() => {
  localStorage.clear();
  useSessionStore.setState({ runtime: {}, commands: {} });
  rateStoreClear();
  mockOpen.mockReset();
  mockLogAppend.mockClear();
  mockDraftWrite.mockClear();
  mockDraftClear.mockClear();
  mockDraftRead.mockReset();
  mockDraftRead.mockResolvedValue("");
  mockLogRead.mockReset();
  mockLogRead.mockResolvedValue("");
});
afterEach(() => cleanup());

function input(): HTMLTextAreaElement {
  return screen.getByLabelText("消息输入") as HTMLTextAreaElement;
}

describe("P50：中断轮恢复", () => {
  it("草稿条数与日志对齐（该轮确实没落过盘）→ 补回 blocks 渲染 + 打中断标记 + 写回日志后清草稿", async () => {
    mockLogRead.mockResolvedValue(userLine);
    mockDraftRead.mockResolvedValue(serializeDraft(1, draftBlocks));

    render(<ChatPanel tabKey="k1" adapter={adapter} resumeSessionId="s-resume" />);

    // 用户「看不到的那轮」回来了：那一轮的活动照常渲染（思考+工具收进活动组卡）
    expect(await screen.findByTestId("turn-interrupted")).toBeInTheDocument();
    expect(screen.getByText(/工具 1 个/)).toBeInTheDocument();
    // 补回的消息写进 JSONL（此后日志自身完整），成功后才清草稿
    await waitFor(() => expect(mockLogAppend).toHaveBeenCalled());
    const [sid, lines] = mockLogAppend.mock.calls[0];
    expect(sid).toBe("s-resume");
    expect(JSON.parse(lines[0])).toMatchObject({ role: "assistant", interrupted: true });
    await waitFor(() => expect(mockDraftClear).toHaveBeenCalledWith("s-resume"));
  });

  it("草稿条数不对齐（该轮已正常收口）→ 不补、无中断标记、不动草稿（保守：不误删唯一副本）", async () => {
    mockLogRead.mockResolvedValue(
      userLine + "\n" + JSON.stringify({ role: "assistant", blocks: [{ kind: "text", text: "正常回复" }] }),
    );
    mockDraftRead.mockResolvedValue(serializeDraft(1, draftBlocks));

    render(<ChatPanel tabKey="k1" adapter={adapter} resumeSessionId="s-resume" />);

    expect(await screen.findByText("正常回复")).toBeInTheDocument();
    expect(screen.queryByTestId("turn-interrupted")).not.toBeInTheDocument();
    expect(mockLogAppend).not.toHaveBeenCalled();
    expect(mockDraftClear).not.toHaveBeenCalled();
  });

  it("无草稿（常规恢复）→ 行为不变，历史照常回填", async () => {
    mockLogRead.mockResolvedValue(
      userLine + "\n" + JSON.stringify({ role: "assistant", blocks: [{ kind: "text", text: "历史回复" }] }),
    );

    render(<ChatPanel tabKey="k1" adapter={adapter} resumeSessionId="s-resume" />);

    expect(await screen.findByText("历史回复")).toBeInTheDocument();
    expect(screen.queryByTestId("turn-interrupted")).not.toBeInTheDocument();
  });

  // 真机实证的缺陷：dev 下 React.StrictMode 故意双挂载 effect，两条恢复链并发读到
  // 同一份「尚未落盘」的草稿，各自判定通过、各写一条 → 日志里出现内容逐字节相同的
  // 中断轮（82d261c6 行1/行2 各 16 个 block，完全一致）。恢复链必须幂等。
  it("StrictMode 双挂载：恢复链只执行一次，不重复写日志", async () => {
    mockLogRead.mockResolvedValue(userLine);
    mockDraftRead.mockResolvedValue(serializeDraft(1, draftBlocks));

    render(
      <StrictMode>
        <ChatPanel tabKey="k1" adapter={adapter} resumeSessionId="s-resume" />
      </StrictMode>,
    );

    expect(await screen.findByTestId("turn-interrupted")).toBeInTheDocument();
    await waitFor(() => expect(mockLogAppend).toHaveBeenCalled());
    // 留出第二次挂载的并发链跑完的时间
    await new Promise((r) => setTimeout(r, 50));
    expect(mockLogAppend).toHaveBeenCalledTimes(1);
    const msgs = useSessionStore.getState().runtime["k1"]?.messages ?? [];
    expect(msgs.filter((m) => m.role === "assistant")).toHaveLength(1);
  });
});

describe("P50：流式期间的草稿落盘", () => {
  it("turn 进行中把累积 blocks 写进草稿（含 baseLines），收口后清除", async () => {
    // 半途挂起：turn 卡在「内容已产生、尚未收口」——正是进程被杀的那个瞬间。
    // 同步跑完的 fakeSession 会让收口先于 rAF 帧，草稿窗口根本不存在。
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    mockOpen.mockResolvedValue(
      fakeSession([
        { type: "agent_text", text: "正在处理" },
        { type: "_gate", promise: gate },
        { type: "turn_stop", stopReason: "end_turn" },
      ]),
    );
    render(<ChatPanel tabKey="k1" adapter={adapter} />);
    const user = userEvent.setup();
    await user.type(input(), "hi");
    await user.click(screen.getByRole("button", { name: "发送" }));

    // 草稿用「累积全量 blocks」而非揭示快照：进程此刻被杀，用户该看到 agent
    // 实际做完的事，而不是被动画节奏截断的前缀
    await waitFor(() => expect(mockDraftWrite).toHaveBeenCalled());
    const [sid, content] = mockDraftWrite.mock.calls[0];
    expect(sid).toBe("s-test");
    const draft = JSON.parse(content);
    expect(draft.baseLines).toBe(1); // user 已先落盘，assistant 是第 2 条
    expect(draft.msg.blocks.some((b: BlockMsg) => b.kind === "text")).toBe(true);

    // turn 收口 → 日志追加成功后清草稿（草稿只是「还没落盘」的临时态）
    release();
    await waitFor(() => expect(mockDraftClear).toHaveBeenCalledWith("s-test"));
  });

  it("收口后迟到的揭示帧不再写草稿（否则恢复侧会把已收口轮误判成中断轮，凭空多一条回复）", async () => {
    // 收口链里 scheduler.flush 只是「排帧」；帧回调可能晚于 persistNew 才跑，
    // 届时 persistedRef 已推进——写出的草稿 baseLines 恰好等于日志条数。
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    mockOpen.mockResolvedValue(
      fakeSession([
        { type: "agent_text", text: "正在处理" },
        { type: "_gate", promise: gate },
        { type: "turn_stop", stopReason: "end_turn" },
      ]),
    );
    render(<ChatPanel tabKey="k1" adapter={adapter} />);
    const user = userEvent.setup();
    await user.type(input(), "hi");
    await user.click(screen.getByRole("button", { name: "发送" }));
    await waitFor(() => expect(mockDraftWrite).toHaveBeenCalled());
    const writesBefore = mockDraftWrite.mock.calls.length;
    const userLinesBefore = mockLogAppend.mock.calls.length;

    release();
    await waitFor(() => expect(mockDraftClear).toHaveBeenCalledWith("s-test"));
    // 收口后排一帧，给迟到的帧回调留出执行机会
    await new Promise((r) => requestAnimationFrame(() => r(null)));

    // assistant 已落盘（turnMs 收口链），此后不许再产生任何草稿写
    expect(mockLogAppend.mock.calls.length).toBeGreaterThan(userLinesBefore);
    expect(mockDraftWrite.mock.calls.length).toBe(writesBefore);
  });
});
