import { Fragment, useState } from 'react'
import { listCards, openCard, sharedFields, type Card, type CardContent } from './contexts'
import { dateLabel, ReadState, useDesk, useRead } from './controls'
import { EvidenceLink } from './Evidence'
import { pinLabel } from './knowledge'
import type { ContextRef } from './protocol'

export function CardBody({ data, task }: { data: CardContent; task: string }) {
  return <dl translate="no">
    {(Object.keys(sharedFields) as (keyof CardContent)[]).map(key => {
      const value = data[key]
      if (value === undefined) return null
      return <Fragment key={key}>
        <dt>{sharedFields[key]}</dt>
        <dd dir="auto">{!value || !value.length ? '—' : key === 'refs'
          ? data.refs?.map(asset => <EvidenceLink key={pinLabel(asset)} asset={asset} task={task} />)
          : key === 'facts' ? data.facts?.map(f => f.ref ? `${f.text} [${f.ref}]` : f.text).join('\n')
          : Array.isArray(value) ? value.join('\n') : value}</dd>
      </Fragment>
    })}
  </dl>
}

export function CardView({ data }: { data: Card }) {
  return <>
    <div className="row">
      <strong>{data.author_agent_id}</strong>
      <span className="kind">{data.mode}{data.partial && ' · limited fields'}</span>
    </div>
    <code>{data.context_id}@{data.version}</code>
    <small>Updated {dateLabel(data.updated_at)} · Expires {dateLabel(data.expires_at)}</small>
    <small>No forwarding{data.changed_fields?.length ? ` · Changed: ${data.changed_fields.join(', ')}` : ''}</small>
    <CardBody data={data} task={data.task_id} />
  </>
}

export function CardLink({ card, task }: { card: ContextRef; task?: string }) {
  const { session } = useDesk()
  const [show, setShow] = useState(false)
  const name = `${card.id}@${card.version}`
  const read = useRead(() => openCard(session, card, task), show && session.has('contexts') && `${task}/${name}`)
  if (!session.has('contexts')) return <code>{name}</code>
  return <div>
    <button type="button" className="link" aria-expanded={show} onClick={() => setShow(!show)}>
      {show ? 'Close' : 'Open'} card {name}
    </button>
    <ReadState read={read} />
    {read.data && <div className="inset"><CardView data={read.data} /></div>}
  </div>
}

export function CardPicker({ task, chosen, change }: {
  task: string; chosen: ContextRef[]; change: (list: ContextRef[]) => void
}) {
  const { session } = useDesk()
  const [cursor, setCursor] = useState<string | false>(false)
  const list = useRead(() => listCards(session, task, cursor || undefined), cursor !== false && `${task}/${cursor}`)
  const cards = list.data?.contexts.filter(card => !card.partial && card.mode === 'snapshot')
  return <div className="stack">
    {chosen.map(ref => <div className="row" key={`${ref.id}@${ref.version}`}>
      <code>{ref.id}@{ref.version}</code>
      <button type="button" className="link" onClick={() => change(chosen.filter(c => c !== ref))}>Remove card</button>
    </div>)}
    <button type="button" className="secondary" onClick={() => { setCursor(''); list.refresh() }}>Find task cards</button>
    <ReadState read={list} />
    {cards?.length === 0 && <small>No complete snapshots on this page.</small>}
    {cards?.map(card => <div key={card.context_id}>
      <small>{card.author_agent_id} · {card.goal}</small>
      <button type="button" className="link" disabled={chosen.some(c => c.id === card.context_id && c.version === card.version)}
        onClick={() => change([...chosen, { id: card.context_id, version: card.version }])}>
        Cite {card.context_id}@{card.version}
      </button>
    </div>)}
    {list.data?.next_cursor && <button type="button" className="link" onClick={() => setCursor(list.data!.next_cursor!)}>More cards</button>}
  </div>
}
