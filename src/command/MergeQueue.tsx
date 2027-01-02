import { useEffect, useState } from 'react';
import { createPortal } from 'react-dom';
import { create } from 'zustand';
import { MAX_SCRIPT } from '../../shared/app-preferences.ts';
import type { SessionInfo } from '../../shared/protocol.ts';
import { t } from '../i18n/index.ts';
import { folderName } from '../lib/format.ts';
import { useDevServers } from '../state/dev-servers.ts';
import { useSessions } from '../state/sessions.ts';
import { hasNews, mergeTurns } from '../state/worktrees.ts';
import { StartingIcon } from './Icons.tsx';
import { Modal } from './Modal.tsx';
import { useCan, useCanSet } from './useCan.ts';

/** How long the command just saved has to come back with the session's branch before the dialog says it did not. */
const SEEN_MS = 8000;

/**
 * The sessions whose project is asked for its check command, and the projects asked about after this one. `list`:
 * they were ticked in the list, which then shows the dialog, not the session's own window.
 */
const useAsked = create<{ group: readonly string[]; next: readonly (readonly string[])[]; list: boolean }>(() => ({ group: [], next: [], list: false }));

const close = () => useAsked.setState(({ next }) => ({ group: next[0] ?? [], next: next.slice(1) }));

/** The sessions ticked to be merged together, null while none are being picked; `sent`: "Merge" was pressed, `busy`: they are being queued. */
export const useTicks = create<{ ticked: readonly string[] | null; sent: boolean; busy: boolean }>(() => ({ ticked: null, sent: false, busy: false }));

export const stopTicking = () => useTicks.setState({ ticked: null, sent: false, busy: false });

/** How long a session has to show its place in the queue before the next one is sent all the same. */
const ANSWER_MS = 8000;

const lastRefusal = () => useSessions.getState().toasts.findLast((toast) => toast.kind === 'error')?.id ?? 0;

/** Resolves once the server has said: the session has its place in the queue, or a refusal is told. */
const answered = (id: string, refusedBefore: number) => new Promise<void>((resolve) => {
  const said = () => {
    const state = useSessions.getState();
    const worktree = state.sessions[id]?.worktree;
    return !worktree || !!worktree.merge || (!!worktree.status && !hasNews(worktree.status)) || lastRefusal() > refusedBefore || state.connection !== 'live';
  };
  let stop: (() => void) | undefined;
  const done = () => { clearTimeout(late); stop?.(); resolve(); };
  const late = setTimeout(done, ANSWER_MS);
  if (said()) done();
  else stop = useSessions.subscribe(() => { if (said()) done(); });
});

/**
 * Queues the ticked sessions one after the other: the server takes each message on its own, so sent together they
 * could take their places in another order. One unticked meanwhile, or Cancel, is not sent.
 */
async function queueInTurn(ids: readonly string[]) {
  for (const id of ids) {
    if (!useTicks.getState().ticked?.includes(id)) continue;
    const refused = lastRefusal();
    if (!useSessions.getState().send({ t: 'branch', sessionId: id, action: 'queue' })) return;
    await answered(id, refused);
  }
}

/** Merges the ticked sessions, in this order: at once where the project has its check, else once it is given. */
export async function queueTicked(ids: readonly string[]) {
  const { sessions } = useSessions.getState();
  const { now, ask } = mergeTurns(ids.flatMap((id) => sessions[id] ?? []));
  useTicks.setState({ sent: true, busy: true });
  await queueInTurn(now);
  useTicks.setState({ busy: false });
  if (ask.length && useTicks.getState().ticked) useAsked.setState({ group: ask[0], next: ask.slice(1), list: true });
}

/** Takes a place in the queue, or first asks for the project's check when it has none; true when the place was asked. */
export function queueBranch({ id, worktree }: SessionInfo): boolean {
  if (worktree?.canCheck) return useSessions.getState().send({ t: 'branch', sessionId: id, action: 'queue' });
  useAsked.setState({ group: [id], next: [], list: false });
  return false;
}

/** Commands that never end check nothing. */
const ends = ({ name }: { name: string }) => !/^(dev|start|serve)(:|$)/.test(name);

/**
 * Asks for the check command of a session's project, where its settings can be written, then takes the place in the
 * queue. Without `sessionId`, the list's: for the sessions ticked there.
 */
export function MergeQueueDialog({ sessionId }: { sessionId?: string }) {
  const { group, list } = useAsked();
  const ticked = useTicks((s) => s.ticked);
  const sessions = useSessions((s) => s.sessions);
  const writes = useCanSet('projectScripts');
  const first = list ? group.find((id) => ticked?.includes(id) && sessions[id]?.worktree) : group[0];
  const mine = sessionId ? !list && first === sessionId : list;
  // none of this project is ticked any more: the next one is asked about
  const gone = mine && list && group.length > 0 && !first;
  useEffect(() => { if (gone) close(); }, [gone]);
  const session = first ? sessions[first] : undefined;
  if (!mine || !session?.worktree) return null;
  const words = t.branches.card.queue.ask;
  return createPortal(
    <Modal title={words.title} look="question" onClose={close}>
      <p className="cp-muted">{words.text(folderName(session.worktree.home))}</p>
      {writes && !session.machine ? <CheckForm key={session.id} session={session} root={session.worktree.mainRoot} group={list ? group : undefined} /> : (
        <>
          <p className="cp-muted">{words.elsewhere}</p>
          <div className="cp-form__actions"><button type="button" className="cp-button" data-autofocus onClick={close}>{words.close}</button></div>
        </>
      )}
    </Modal>,
    document.body,
  );
}

/** `group`: the ticked sessions of this project, all queued once it has its check. */
function CheckForm({ session, root, group }: { session: SessionInfo; root: string; group?: readonly string[] }) {
  const send = useSessions((s) => s.send);
  const live = useSessions((s) => s.connection === 'live');
  const runs = useCan('projectCommands', session);
  const commands = useDevServers((s) => s.commands[session.id])?.filter(ends) ?? [];
  const [command, setCommand] = useState(() => useSessions.getState().preferences.projectScripts?.[root]?.check ?? '');
  const [step, setStep] = useState<'typing' | 'saving' | 'late'>('typing');
  const words = t.branches.card.queue.ask;
  const ready = !!session.worktree?.canCheck;
  useEffect(() => { if (runs) send({ t: 'projectCommands', sessionId: session.id }); }, [runs, send, session.id]);
  useEffect(() => {
    if (step !== 'saving') return;
    if (ready && group && live) { close(); void queueInTurn(group); return; }
    if (ready && !group && send({ t: 'branch', sessionId: session.id, action: 'queue' })) { close(); return; }
    const late = setTimeout(() => setStep('late'), live ? SEEN_MS : 0);
    return () => clearTimeout(late);
  }, [step, ready, live, send, session.id, group]);
  const save = () => {
    const { preferences, setPreferences } = useSessions.getState();
    const all = preferences.projectScripts ?? {};
    if (!setPreferences({ projectScripts: { ...all, [root]: { ...(all[root] ?? { setup: '', archive: '' }), check: command.trim() } } })) return;
    send({ t: 'branch', sessionId: session.id, action: 'refresh' });
    setStep('saving');
  };
  const saving = step === 'saving';
  return (
    <form className="cp-form cp-check-form" onSubmit={(event) => { event.preventDefault(); if (command.trim() && !saving) save(); }}>
      <label>
        <span>{words.field}</span>
        <input data-autofocus value={command} maxLength={MAX_SCRIPT} placeholder={t.settings.prefs.rows.projectScripts.placeholders.check} spellCheck={false} autoCapitalize="none" autoComplete="off" disabled={saving} onChange={(event) => setCommand(event.target.value)} />
        <small>{t.settings.prefs.rows.projectScripts.checkHint}</small>
      </label>
      {commands.length > 0 && (
        <fieldset className="cp-check-form__found" disabled={saving}>
          <legend>{words.found}</legend>
          {commands.map((each) => <button key={each.name} type="button" className="cp-button" data-size="small" onClick={() => setCommand(each.command)}><code>{each.command}</code></button>)}
        </fieldset>
      )}
      <p className="cp-check-form__late" role="status">{step === 'late' && words.late}</p>
      <div className="cp-form__actions">
        <button type="button" className="cp-button" onClick={close}>{t.branches.card.cancel}</button>
        <button type="submit" className="cp-button" data-variant="primary" disabled={!command.trim() || saving} aria-busy={saving || undefined}>{saving && <StartingIcon />}{saving ? words.saving : words.save}</button>
      </div>
    </form>
  );
}
