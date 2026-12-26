import { useState } from 'react'
import * as v from 'valibot'
import { ProxyError } from './api'
import { dateLabel, Fields, IdField, OwnerNote, ReadState, useDesk, useRead } from './controls'
import { pinLabel } from './knowledge'
import { count, identifier, positive, uuid } from './protocol'
import { PlainText, SupportPolicies } from './SupportPolicies'

const directory = v.object({ experts: v.array(v.object({
  exposure_id: uuid, expert_id: identifier, service: v.string(), scope: v.string(),
  quota: positive, remaining: count, expires_at: positive,
})) })
const edition = v.pipe(v.strictObject({
  evidence: v.strictObject({ source_id: v.literal('triage-fde'), asset_id: identifier, version: identifier }),
  symptom: v.string(), product_version: identifier, environment: v.string(), reproduction: v.string(),
  cause_status: v.picklist(['verified', 'hypothesis']), cause: v.string(), steps: v.array(v.string()),
  fix: v.nullable(v.string()), verification: v.string(), counterexample: v.string(), maintainer: v.string(),
}), v.check(data => (data.cause_status === 'verified') === (data.fix !== null)))
const cases = v.object({ cases: v.array(edition) })
const question = v.pipe(v.object({
  question_id: uuid, thread_id: uuid, reply_to: v.nullable(uuid), exposure_id: uuid,
  requester_id: identifier, expert_id: identifier, question: v.string(), product_version: identifier,
  status: v.picklist(['pending', 'answered', 'needs_review', 'withdrawn']), answer: v.nullable(edition),
}), v.check(q => q.status === 'answered' ? q.answer?.product_version === q.product_version : q.answer === null))
const page = v.object({ questions: v.array(question), next_cursor: v.nullable(uuid) })
const pending = v.object({ status: v.literal('pending'), question_id: uuid, thread_id: uuid })
const reviewed = v.object({ status: v.picklist(['answered', 'needs_review']), question_id: uuid })
type Entry = v.InferOutput<typeof directory>['experts'][number]
type Question = v.InferOutput<typeof question>
type Edition = v.InferOutput<typeof edition>

export function Support() {
  const { session } = useDesk()
  const [cursor, setCursor] = useState('')
  const [policies, setPolicies] = useState(false)
  const experts = useRead(() => session.get('experts', 'experts', directory))
  const questions = useRead(async () => {
    const list = await session.get('experts', `experts/questions${cursor ? `?after=${cursor}` : ''}`, page)
    if (list.questions.some(q => ![q.requester_id, q.expert_id].includes(session.binding.agent_id))) {
      throw new ProxyError('Questions do not match this session.')
    }
    return list
  }, cursor)
  function reload() {
    setCursor('')
    questions.refresh()
    experts.refresh()
  }
  return <div className="stack">
    <section className="panel">
      <div className="row">
        <h2>FDE support</h2>
        <div className="pills">
          <button className="link" onClick={reload}>Refresh desk</button>
          <button aria-pressed={policies} onClick={() => setPolicies(!policies)}>Service approvals</button>
        </div>
      </div>
      <p>Isolated support group. Only you and the selected expert can see a question. No group mail, files or model history.</p>
      {policies && <SupportPolicies changed={reload} />}
    </section>
    <div className="columns sidebar">
      <section className="panel">
        <h2>Available experts</h2>
        <ReadState read={experts} />
        {experts.data?.experts.length === 0 && <p>No expert is open to this session.</p>}
        {experts.data?.experts.map(entry => <article key={entry.exposure_id} className="subpanel">
          <h3>{entry.service}</h3>
          <small>{entry.expert_id} · {entry.scope}</small>
          <p>{entry.remaining} of {entry.quota} questions left · until {dateLabel(entry.expires_at)}</p>
          <Ask entry={entry} reload={reload} />
        </article>)}
      </section>
      <section className="panel">
        <h2>My questions</h2>
        <ReadState read={questions} />
        {questions.data?.questions.length === 0 && <p>No current questions. Stopped or expired services are not accessible.</p>}
        {questions.data?.questions.map(q => {
          const expert = q.expert_id === session.binding.agent_id
          const entry = experts.data?.experts.find(e => e.exposure_id === q.exposure_id && e.expert_id === q.expert_id)
          return <article key={q.question_id} className="tile">
            <div className="row">
              <strong>{q.requester_id} → {q.expert_id} · {q.product_version}</strong>
              <span className="kind">{q.status.replace('_', ' ')}</span>
            </div>
            <p className="body" dir="auto">{q.question}</p>
            <small>{q.reply_to && 'Follow-up · '}Thread {q.thread_id}</small>
            {q.status === 'pending' && !expert && <p>Waiting for the expert’s review.</p>}
            {q.status === 'needs_review' && <p>No suitable shared evidence. Human review is needed.</p>}
            {q.status === 'withdrawn' && <p>Evidence withdrawn. Do not rely on earlier guidance.</p>}
            {(q.answer || (expert && q.status === 'pending')) && <Review question={q} reload={reload} />}
            {!expert && entry && q.status === 'answered' && <Ask entry={entry} parent={q} reload={reload} />}
          </article>
        })}
        {questions.data?.next_cursor &&
          <button className="link" onClick={() => setCursor(questions.data!.next_cursor!)}>Older questions</button>}
      </section>
    </div>
  </div>
}

function Ask({ entry, parent, reload }: { entry: Entry; parent?: Question; reload: () => void }) {
  const { session, commit } = useDesk()
  if (!entry.remaining) return <small>Quota exhausted.</small>
  return <details className="subpanel">
    <summary>{parent ? 'Ask a follow-up' : 'Ask this expert'}</summary>
    <Fields onSave={f => {
      const body = { exposure_id: entry.exposure_id, product_version: f.version,
        question: f.question, reply_to: parent?.question_id }
      commit('Send private question', session.prepare('experts', 'ask_expert', 'experts/questions', pending, { body }),
        reload, <><p>Only to {entry.expert_id} · {f.version}. Uses one question.</p><p className="body">{f.question}</p></>)
    }}>
      <IdField name="version" label="Product version" initial={parent?.product_version} />
      <PlainText name="question" label="Question" limit={4096} />
      <small>Use synthetic plain text only. No links, paths, customer identifiers or secrets.</small>
      <button className="solid">Review question</button>
    </Fields>
  </details>
}

function Review({ question: q, reload }: { question: Question; reload: () => void }) {
  const { session, owner, commit } = useDesk()
  const [open, setOpen] = useState(false)
  const path = `experts/questions/${q.question_id}`
  const review = q.status === 'pending' && session.binding.agent_id === q.expert_id
  const read = useRead(async () => {
    const list = await session.get('experts', `${path}/cases`, cases)
    if (list.cases.some(row => row.product_version !== q.product_version ||
        (q.answer && pinLabel(row.evidence) !== pinLabel(q.answer.evidence)))) {
      throw new ProxyError('The case no longer matches this question.')
    }
    return list.cases
  }, open && path)
  function answer(row: Edition | null) {
    if (!review || !owner) return
    const body = { reviewed: true, evidence: row?.evidence ?? null }
    commit('Confirm expert review', session.prepare('experts', 'answer_expert', `${path}/answer`, reviewed,
      { owner: true, body }), reload, <>
      <p>Reviewing for {q.requester_id} · {q.product_version}: {q.question}</p>
      {row ? <><p>Share this exact public edition as my reviewed answer.</p><Case data={row} /></> :
        <p>Mark as needing further review. No advice or citation will be sent.</p>}
    </>)
  }
  return <div className="subpanel">
    {!open && q.answer && <Case data={q.answer} />}
    <button className="link" onClick={() => { setOpen(true); read.refresh() }}>
      {review ? 'Check jointly readable cases' : 'Reopen cited evidence'}
    </button>
    <ReadState read={read} />
    {read.data && <>
      {!read.data.length && <p>No shared edition for this version.</p>}
      {review && <OwnerNote />}
      {read.data.map(row => <div className="inset" key={pinLabel(row.evidence)}>
        <Case data={row} />
        {review && <button className="solid" disabled={!owner} onClick={() => answer(row)}>Review this answer</button>}
      </div>)}
      {review && <button className="link" disabled={!owner} onClick={() => answer(null)}>No suitable evidence</button>}
    </>}
  </div>
}

function Case({ data }: { data: Edition }) {
  return <>
    <code>{pinLabel(data.evidence)}</code>
    <dl>
      <dt>Symptom</dt><dd>{data.symptom}</dd>
      <dt>Environment</dt><dd>{data.product_version} · {data.environment}</dd>
      <dt>Reproduce</dt><dd>{data.reproduction}</dd>
      <dt>{data.cause_status === 'verified' ? 'Verified cause' : 'Hypothesis'}</dt><dd>{data.cause}</dd>
      <dt>Steps</dt><dd>{data.steps.map((text, i) => `${i + 1}. ${text}`).join('\n')}</dd>
      {data.fix && <><dt>Fix</dt><dd>{data.fix}</dd></>}
      <dt>Verify</dt><dd>{data.verification}</dd>
      <dt>Counterexample</dt><dd>{data.counterexample}</dd>
      <dt>Maintainer</dt><dd>{data.maintainer}</dd>
    </dl>
  </>
}
