import { fromSentence } from '../../shared/activity.ts';
import type { PermissionPrompt, SessionInfo } from '../../shared/protocol.ts';
import { t } from '../i18n/index.ts';
import { plainText } from '../lib/format.ts';
import { permissionTitle, stateLabel } from './labels.ts';
import { attentionKind, type SeenSequences } from './queue.ts';
import type { Status } from './status.ts';
import { mergeStep, type MergeStep } from './worktrees.ts';

export type LineTone = 'asks' | 'error' | 'done' | 'quiet';
export interface SessionLine { tone: LineTone; lead?: string; text: string; code?: true; more?: number }

const EDITS = ['Edit', 'MultiEdit', 'Write', 'NotebookEdit'];

function askLine(prompt: PermissionPrompt): SessionLine {
  const words = t.session.list;
  if (prompt.secrets) return { tone: 'asks', text: words.wantsKeys(prompt.secrets) };
  if (prompt.questions?.length) return { tone: 'asks', text: plainText(prompt.questions[0].question), ...(prompt.questions.length > 1 && { more: prompt.questions.length - 1 }) };
  const lead = prompt.tool === 'Bash' ? words.wantsToRun : EDITS.includes(prompt.tool) ? words.wantsToEdit : permissionTitle(prompt.tool);
  return prompt.detail ? { tone: 'asks', lead, text: prompt.detail.replace(/\s+/g, ' '), code: true } : { tone: 'asks', text: lead };
}

export function sessionLine(session: SessionInfo, seen: SeenSequences): SessionLine {
  const kind = attentionKind(session, seen);
  const prompt = session.permissions[0];
  if (prompt) return askLine(prompt);
  const text = fromSentence(plainText(session.lastMessage)) || stateLabel(session, kind);
  return { tone: kind === 'error' ? 'error' : kind === 'finished' ? 'done' : 'quiet', text };
}

export const askerOf = (sessions: readonly SessionInfo[]): SessionInfo | undefined =>
  sessions.find((session) => session.permissions.length > 0 && !session.permissions[0].secrets);

export interface MergeLine { step: MergeStep['step']; tile: Status | 'waiting'; text: string }

/** What the line under a session's name says of its merge; none while it asks something or stopped on an error. */
export function mergeLine(session: SessionInfo, sessions: readonly SessionInfo[], snoozed: string | undefined, seen: SeenSequences): MergeLine | null {
  if (session.permissions.length || session.state === 'error' || attentionKind(session, seen) === 'error') return null;
  const found = mergeStep(session, sessions, snoozed);
  if (!found) return null;
  const { step, place } = found;
  const words = t.branches.card.queue.row;
  if (step === 'ready') return { step, tile: 'finished', text: words.ready };
  if (step === 'place') return { step, tile: 'waiting', text: words.place(place) };
  const tile = step === 'next' || step === 'working' ? 'waiting' : 'working';
  return { step, tile, text: words[step] };
}
