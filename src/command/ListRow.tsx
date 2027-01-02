import type { MouseEvent, ReactNode } from 'react';
import type { PullRequestLink, SubagentInfo } from '../../shared/protocol.ts';
import { t } from '../i18n/index.ts';
import type { MergeLine, SessionLine } from '../state/session-line.ts';
import type { Status } from '../state/status.ts';
import { AgentIcon, TimerIcon } from './Icons.tsx';
import { PullRequestBrief } from './PullRequestBadge.tsx';
import { StatusTile } from './SessionFace.tsx';
import { TagChips } from './TagChips.tsx';

/** What a line of the list asks; `whole`: it is answered under it, so all of it is there to read. */
function Asks({ line, who, whole }: { line: SessionLine; who?: string; whole: boolean }) {
  const lead = line.lead && who ? line.lead.charAt(0).toLowerCase() + line.lead.slice(1) : line.lead;
  return (
    <span className="cp-listed__asks" data-whole={whole || undefined}>
      <span>{who && <i>{who}: </i>}{lead && `${lead} `}{line.code ? <code>{line.text}</code> : line.text}</span>
      {line.more ? <small>+{line.more}</small> : null}
    </span>
  );
}

interface ListRowProps {
  status: Status; state: string; name: ReactNode; age: string; after?: ReactNode;
  /** beside the name: pinned, its machine */
  marks?: ReactNode;
  tags: readonly string[]; suggested?: string;
  subagents?: readonly SubagentInfo[]; branch?: ReactNode; pullRequests: PullRequestLink[];
  line: SessionLine; who?: string; whole: boolean;
  /** ready to merge, or on its way: said under the name */
  merge?: MergeLine | null;
  /** in place of the second line */
  offline?: ReactNode;
  active: boolean; open: boolean;
  onClick: (event: MouseEvent) => void;
}

/** A session or a pipeline in the list: its state, its name and since when; under it what it asks, else its tags. */
export function ListRow({ status, state, name, age, after, marks, tags, suggested, subagents = [], branch, pullRequests, line, who, whole, merge, offline, active, open, onClick }: ListRowProps) {
  const asks = line.tone === 'asks', tagged = tags.length > 0 || !!suggested;
  const helpers = subagents.length > 0 && <span title={t.session.list.subagents(subagents.length)}><AgentIcon />{subagents.length}</span>;
  const works = (helpers || branch || pullRequests.length > 0) && <span className="cp-listed__works">{helpers}{branch}<PullRequestBrief pullRequests={pullRequests} /></span>;
  const said = !asks && !offline ? merge : null;
  // its tile says it too, unless the row has a state of its own to keep (paused, compacting…)
  const told = said && (!status || status === 'finished' || status === 'working') ? said.tile : undefined;
  const second = offline || (asks ? <Asks line={line} who={who} whole={whole} /> : (said || tagged) && (
    <span className="cp-listed__second">
      {said && <span className="cp-listed__merge" data-ready={said.step === 'ready' || undefined}>{said.text}</span>}
      {tagged && <span className="cp-listed__tags">{tags.length ? <TagChips tags={tags} short /> : <span className="cp-tag" data-hue="none">{suggested} ?</span>}</span>}
    </span>
  ));
  return (
    <button type="button" className="cp-listed" data-status={status ?? 'idle'} data-active={active} data-away={!!offline || undefined} data-asks={asks || undefined} data-merge={said?.step} aria-current={open} onClick={onClick}>
      {told === 'waiting'
        ? <span className="cp-state-tile" data-status="idle" title={said?.text}><TimerIcon /></span>
        : <StatusTile status={told ?? status} label={state} />}
      <span className="cp-listed__lines">
        <span className="cp-listed__first">{name}{marks}{works}<span className="cp-listed__time">{age}</span>{after}</span>
        {second}
      </span>
    </button>
  );
}
