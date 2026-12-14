import { answerInChat, type QuestionAnswers } from '@murmello/contract';
import type { Approval, ApprovalOption, Question } from './protocol.js';

export const skipQuestions = 'skip';
export const questionsAnswered = 'answers';
const choicePrefix = 'choice-';

const textMost = 1_000,
  labelMost = 200,
  questionsMost = 8,
  choicesMost = 20;
const cut = (text: string, most: number) => (text.length > most ? `${text.slice(0, most - 1)}…` : text);

export function bounded(asked: readonly Question[]): Question[] {
  return asked.slice(0, questionsMost).map((question) => ({
    id: question.id,
    ...(question.header ? { header: cut(question.header, labelMost) } : {}),
    text: cut(question.text, textMost),
    choices: question.choices.slice(0, choicesMost).map((choice) => ({
      label: cut(choice.label, labelMost),
      ...(choice.description ? { description: cut(choice.description, textMost) } : {}),
    })),
    multiple: question.multiple,
    typed: question.typed,
    ...(question.secret ? { secret: true as const } : {}),
  }));
}

export function questionApproval(id: string, asked: readonly Question[]): Approval {
  const questions = bounded(asked);
  const [first] = questions;
  const secret = questions.some((question) => question.secret);
  const pressed = questions.length === 1 && first && !first.multiple && !first.secret ? first.choices : [];
  const said = (question: Question) =>
    [
      ...(questions.length > 1 ? [question.text] : []),
      ...question.choices.map((choice) =>
        choice.description ? `${choice.label}: ${choice.description}` : choice.label,
      ),
    ].join('\n');
  const detail = questions.map(said).filter(Boolean).join('\n\n');
  const options: ApprovalOption[] = [
    ...pressed.map((choice, index) => ({ id: `${choicePrefix}${index}`, label: choice.label, kind: 'other' as const })),
    ...(secret ? [] : [{ id: answerInChat, label: 'Answer in the chat', kind: 'other' as const }]),
    { id: skipQuestions, label: 'Skip', kind: 'reject_once' as const },
  ];
  return {
    id,
    title: questions.length === 1 && first ? first.text : `${questions.length} questions`,
    ...(detail ? { detail } : {}),
    options,
    questions,
  };
}

export function answerOf(
  approval: Approval,
  option: string | undefined,
  answers: QuestionAnswers | undefined,
): { option: string; answers?: QuestionAnswers; said: string; shown?: QuestionAnswers } | null {
  if ((option === undefined) === (answers === undefined)) return null;
  const questions = approval.questions;
  if (option !== undefined) {
    if (!approval.options.some((offered) => offered.id === option)) return null;
    const [only] = questions ?? [];
    const pressed =
      only && option.startsWith(choicePrefix) ? only.choices[Number(option.slice(choicePrefix.length))] : undefined;
    if (!only || !pressed) return { option, said: option === answerInChat ? 'In the chat' : option };
    return answerOf(approval, undefined, { [only.id]: [pressed.label] });
  }
  if (!questions || !answers) return null;
  if (Object.keys(answers).length !== questions.length) return null;
  for (const question of questions) {
    const given = answers[question.id];
    if (!given?.length || new Set(given).size !== given.length || (!question.multiple && given.length !== 1))
      return null;
    if (!question.typed && given.some((each) => !question.choices.some((choice) => choice.label === each))) return null;
  }
  const open = questions.filter((question) => !question.secret);
  const shown = Object.fromEntries(open.map((question) => [question.id, answers[question.id]!]));
  const [only] = questions;
  const said =
    questions.length === 1 && only && !only.secret ? cut(answers[only.id]!.join(', '), labelMost) : 'Answered';
  return { option: questionsAnswered, answers, said, ...(open.length ? { shown } : {}) };
}

export const answeredAfterRestartStart = 'Your previous turn was interrupted while you waited for the person’s answer.';
export function answeredAfterRestart(approval: Approval, answers: QuestionAnswers): string {
  const each = (approval.questions ?? []).map(
    (question) => `"${question.text}": ${(answers[question.id] ?? []).join(', ')}`,
  );
  return `${answeredAfterRestartStart} They have answered since. ${each.join('; ')}. Continue the task with that.`;
}
