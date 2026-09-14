// F-12-2 结构化提问交互卡（AskCard）：
// agent 的结构化提问渲染为可交互卡片（单选/多选/自由填写/拒绝），
// 全部作答才可提交，提交后显示「已回答」态；拒绝走 reject 语义。
//
// 视觉遵循 F-12-6b 灵动规范（悬浮卡 + 入场动画，CSS 类在 Chat.css）。
// 交互经 radix-ui（RadioGroup/Checkbox，ui/radio-group、ui/checkbox 薄封装）。
//
// P47 两处改造（2026-09-15）：
//   1. 自由填写改为**常显输入行**——旧实现要先点中「其他」圆点输入框才出现，
//      用户第一眼看到的只有一排选项，与 CLI 的「Other 栏可直接打字」不符。
//      顺带消掉旧实现的圆点失配（RadioGroupItem 值域是「其他」而作答值域是
//      「其他：x」，选中后圆点永不亮）。
//   2. 折叠（CollapseHeader）：本卡挂在 .composer-dock（absolute 浮岛，
//      max-height:72%）里，题目一多就遮住 Agent 刚输出的内容。折起后仍以
//      「待答 N 题」+ 脉冲点提示——**elicitation 在本客户端没有超时**，
//      漏答会让 agent 一直悬挂到 turn 收口。

import { useMemo, useState } from "react";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Checkbox } from "@/components/ui/checkbox";
import { Button } from "@/components/ui/button";
import { CollapseHeader } from "./CollapseHeader";
import {
  askComplete,
  askProgress,
  canFreeText,
  composeAskAnswers,
  OTHER_PREFIX,
  type AskAnswer,
  type AskCardQuestion,
} from "@/chat/logic/askCard";

export function AskCard({
  questions,
  onAnswer,
  onDecline,
}: {
  questions: AskCardQuestion[];
  /** 提交：answers 以 question 文本为键 */
  onAnswer: (answers: Record<string, AskAnswer>) => void;
  /** 拒绝回答（整体 decline） */
  onDecline: () => void;
}) {
  const [draft, setDraft] = useState<Record<string, AskAnswer | undefined>>({});
  const [answered, setAnswered] = useState(false);
  // 默认展开（用户要一眼看到问题）；折起只能由用户发起，流式重渲染不强开
  //——与 ActivityGroupCard 的折叠纪律一致（MessageLine.tsx:276）
  const [open, setOpen] = useState(true);

  const complete = useMemo(() => askComplete(questions, draft), [questions, draft]);
  const { answered: done, total } = useMemo(() => askProgress(questions, draft), [questions, draft]);
  const pending = total - done;

  function submit() {
    if (!complete || answered) return;
    onAnswer(draft as Record<string, AskAnswer>);
    setAnswered(true);
  }

  function decline() {
    if (answered) return;
    onDecline();
    setAnswered(true);
  }

  return (
    <div className="ask-card" data-testid="ask-card" data-answered={answered ? "true" : "false"}>
      <CollapseHeader
        open={open}
        onToggle={() => setOpen((v) => !v)}
        title="Agent 在提问"
        badge={answered ? "已回答" : pending > 0 ? `待答 ${pending} 题` : "已答完，可提交"}
        attention={!answered && pending > 0}
        testId="ask"
      >
        <div className="ask-questions">
          {questions.map((q) => (
            <div key={q.question} className="ask-question">
              <div className="ask-question-text">{q.question}</div>
              {q.multi ? (
                <MultiOptions
                  q={q}
                  value={(draft[q.question] as string[] | undefined) ?? []}
                  onChange={(v) => setDraft((d) => ({ ...d, [q.question]: v }))}
                  disabled={answered}
                />
              ) : (
                <SingleOptions
                  q={q}
                  value={(draft[q.question] as string | undefined) ?? ""}
                  onChange={(v) => setDraft((d) => ({ ...d, [q.question]: v }))}
                  disabled={answered}
                />
              )}
            </div>
          ))}
        </div>
        {answered ? (
          <div className="ask-answered" data-testid="ask-answered">
            已回答
          </div>
        ) : (
          <div className="ask-actions">
            <Button variant="outline" size="sm" onClick={decline} aria-label="拒绝回答">
              拒绝回答
            </Button>
            <Button size="sm" disabled={!complete} onClick={submit} aria-label="提交回答">
              提交
            </Button>
          </div>
        )}
      </CollapseHeader>
    </div>
  );
}

/** 自由填写行的文案：有枚举时是「其他」语义，裸自由题则直接是本题的答案输入 */
function freeTextLabel(q: AskCardQuestion): { aria: string; placeholder: string } {
  return q.options.length > 0
    ? { aria: "其他（自行填写）", placeholder: "其他：直接输入你的想法…" }
    : { aria: "填写回答", placeholder: "输入你的回答…" };
}

function SingleOptions({
  q,
  value,
  onChange,
  disabled,
}: {
  q: AskCardQuestion;
  value: string;
  onChange: (v: string) => void;
  disabled: boolean;
}) {
  const hasEnum = q.options.length > 0;
  const customText = value.startsWith(OTHER_PREFIX) ? value.slice(OTHER_PREFIX.length) : "";
  const { aria, placeholder } = freeTextLabel(q);
  return (
    <>
      {hasEnum && (
        // 自定义文本一旦非空即取代枚举（对齐桥的回读优先级），故此时圆点全部熄灭
        <RadioGroup value={customText ? "" : value} onValueChange={onChange} disabled={disabled}>
          {q.options.map((opt) => (
            <label key={opt} className="ask-option">
              <RadioGroupItem value={opt} />
              <span>{opt}</span>
            </label>
          ))}
        </RadioGroup>
      )}
      {canFreeText(q) && (
        <input
          className="ask-other-input"
          aria-label={aria}
          placeholder={placeholder}
          value={customText}
          onChange={(e) => onChange(e.target.value ? OTHER_PREFIX + e.target.value : "")}
          disabled={disabled}
        />
      )}
    </>
  );
}

function MultiOptions({
  q,
  value,
  onChange,
  disabled,
}: {
  q: AskCardQuestion;
  value: string[];
  onChange: (v: string[]) => void;
  disabled: boolean;
}) {
  const hasEnum = q.options.length > 0;
  const picks = value.filter((v) => !v.startsWith(OTHER_PREFIX));
  const customText = value.find((v) => v.startsWith(OTHER_PREFIX))?.slice(OTHER_PREFIX.length) ?? "";
  const { aria, placeholder } = freeTextLabel(q);

  function toggle(opt: string) {
    onChange(picks.includes(opt) ? picks.filter((v) => v !== opt) : [...picks, opt]);
  }
  // 自由文本与勾选项共存（多选语义：可以既选枚举又补充自己的）
  function setCustom(text: string) {
    onChange(text ? [...picks, OTHER_PREFIX + text] : picks);
  }

  return (
    <>
      {hasEnum && (
        <div className="ask-multi">
          {q.options.map((opt) => (
            <label key={opt} className="ask-option">
              <Checkbox checked={picks.includes(opt)} onCheckedChange={() => toggle(opt)} disabled={disabled} />
              <span>{opt}</span>
            </label>
          ))}
        </div>
      )}
      {canFreeText(q) && (
        <input
          className="ask-other-input"
          aria-label={aria}
          placeholder={placeholder}
          value={customText}
          onChange={(e) => setCustom(e.target.value)}
          disabled={disabled}
        />
      )}
    </>
  );
}

/** 供上层把答案组装为 prompt 注入文本 */
export { composeAskAnswers };
