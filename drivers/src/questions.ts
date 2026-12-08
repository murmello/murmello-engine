import { answerInChat, type QuestionAnswers } from '@murmello/contract';
import type { Approval, ApprovalOption, Question } from './protocol.js';

/**
 * What a runtime asks the person (Claude Code's AskUserQuestion), carried as an approval
 * so every app can answer it: an app that reads `questions` shows them and answers them all (`answers`), and one from
 * before them still has options to press. A choice of the only question is an option where that question takes one
 * answer; `in-chat` leaves the answer to the person's next message; `skip` says they won't answer.
 */

/** The option that says the person won't answer. */
export const skipQuestions = 'skip';
/** What a driver is told the person did with its questions: answered them, will answer in a message, or won't. */
export const questionsAnswered = 'answers';
const choicePrefix = 'choice-';

/** The most of a question a card shows; a runtime's longer text is cut. */
const textMost = 1_000,
  labelMost = 200,
  questionsMost = 8,
  choicesMost = 20;
const cut = (text: string, most: number) => (text.length > most ? `${text.slice(0, most - 1)}…` : text);

/** `asked` as the conversation carries it: at most eight questions of twenty choices, their words bounded. */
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

/** The approval that asks `asked` (as `bounded` leaves them), under the runtime's own id for the request. */
export function questionApproval(id: string, asked: readonly Question[]): Approval {
  const questions = bounded(asked);
  const [first] = questions;
  const secret = questions.some((question) => question.secret);
  // One question that takes one answer: each of its choices is something to press, in any app.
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
    // What is typed in the chat is the conversation's to keep: never where a question asks for a secret.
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

/**
 * What an `answer` to `approval` comes to, or null when it isn't one the approval takes: `option` for the driver (an
 * option's id; `questionsAnswered` with `answers` where its questions were answered), and for the log, what was
 * answered in words (`said`) and by question (`shown`, without any secret one's).
 *
 * An approval that asks nothing takes one of its options. One that asks questions takes that, or an answer to every
 * question: one where it takes one, labels of its choices unless it takes the person's own words, none twice.
 */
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

/** How `answeredAfterRestart` begins: a prompt of the host's own, never logged as the person's words. */
export const answeredAfterRestartStart = 'Your previous turn was interrupted while you waited for the person’s answer.';
/** What a runtime is told when the turn it asked in was cut off, and the person has answered since. */
export function answeredAfterRestart(approval: Approval, answers: QuestionAnswers): string {
  const each = (approval.questions ?? []).map(
    (question) => `"${question.text}": ${(answers[question.id] ?? []).join(', ')}`,
  );
  return `${answeredAfterRestartStart} They have answered since. ${each.join('; ')}. Continue the task with that.`;
}
