import { useState } from 'react'
import { Fields, IdField, ReadState, useDesk, useRead } from './controls'
import { openAsset, pin, pinLabel, search, type Search } from './knowledge'
import { validIdentifier, type AssetRef } from './protocol'

export function EvidenceLink({ asset, task, expanded = false }: {
  asset: AssetRef; task?: string; expanded?: boolean
}) {
  const { session } = useDesk()
  const [show, setShow] = useState(expanded)
  const name = pinLabel(asset)
  const read = useRead(() => openAsset(session, asset, task), show && session.has('knowledge') && `${task}/${name}`)
  if (!session.has('knowledge')) return <code>{name}</code>
  return <div>
    <button type="button" className="link" aria-expanded={show} onClick={() => setShow(!show)}>
      {show ? 'Close' : 'Open'} {name}
    </button>
    <ReadState read={read} />
    {read.data && <div className="inset">
      <small>{read.data.kind} · {read.data.locator}</small>
      <code>{read.data.digest}</code>
      <p className="body" dir="auto" translate="no">{read.data.body}</p>
      <button type="button" className="link" onClick={read.refresh}>Recheck access</button>
    </div>}
  </div>
}

function Hits({ input, choose }: { input: Search; choose?: (asset: AssetRef) => void }) {
  const { session } = useDesk()
  const results = useRead(() => search(session, input), JSON.stringify(input))
  return <>
    <ReadState read={results} />
    {results.data && <>
      {results.data.degraded && <p className="audience-note" role="status">
        Degraded results. Some sources are unavailable; a missing hit is not negative evidence.
      </p>}
      <div className="row">
        <p>{results.data.hits.length === 1 ? '1 match' :
          results.data.hits.length ? `${results.data.hits.length} matches` : 'No visible matches.'}</p>
        <button type="button" className="link" onClick={results.refresh}>Refresh results</button>
      </div>
      {results.data.hits.map(hit => <article className="tile" key={pinLabel(hit)}>
        <div className="row"><h3>{hit.asset_id}</h3><span className="kind">{hit.kind}</span></div>
        <small>{hit.locator}</small>
        <p className="body" dir="auto" translate="no">{hit.snippet}</p>
        <EvidenceLink asset={hit} task={input.task_id} />
        {choose && <button className="secondary" type="button" onClick={() => choose(pin(hit))}>Cite this version</button>}
      </article>)}
    </>}
  </>
}

export function Evidence() {
  const { task } = useDesk()
  const [input, setInput] = useState<Search>()
  const [exact, setExact] = useState<{ ref: AssetRef; task?: string }>()
  const [searchId, setSearchId] = useState(0)
  const [openId, setOpenId] = useState(0)
  return <div className="columns">
    <section className="panel">
      <h2>Search evidence</h2>
      <p>Find text or asset IDs in authorized sources. Add a task for restricted summaries.</p>
      <Fields onSave={f => {
        setInput({ query: f.query!.trim(), source_id: f.source || undefined, task_id: f.task || undefined })
        setSearchId(n => n + 1)
      }}>
        <label>Search terms<input type="search" name="query" required maxLength={256} placeholder="Window, baseline, ev-12…" /></label>
        <div className="split">
          <IdField label="Source ID (optional)" name="source" optional />
          <IdField label="Task ID (optional)" name="task" optional initial={task} />
        </div>
        <button className="solid">Search</button>
      </Fields>
      {input && <Hits key={searchId} input={input} />}
    </section>
    <section className="panel">
      <h2>Open an exact version</h2>
      <p>Recheck access without relying on an old link or a “latest” version.</p>
      <Fields onSave={f => {
        setExact({ ref: { source_id: f.source!, asset_id: f.asset!, version: f.version! }, task: f.task })
        setOpenId(n => n + 1)
      }}>
        <IdField label="Source" name="source" hint="svc-results" />
        <IdField label="Asset ID" name="asset" hint="steady" />
        <IdField label="Version" name="version" hint="ev-12:r5" />
        <IdField label="Task scope (optional)" name="task" optional initial={task} />
        <button className="secondary">Open version</button>
      </Fields>
      {exact && <EvidenceLink key={openId} asset={exact.ref} task={exact.task} expanded />}
    </section>
  </div>
}

// Keep only the version IDs in the outgoing operation, never the preview or result snippet.
export function AssetPicker({ task, assets, change }: {
  task?: string; assets: AssetRef[]; change: (assets: AssetRef[]) => void
}) {
  const { session } = useDesk()
  const [terms, setTerms] = useState('')
  const [query, setQuery] = useState('')
  const [searchId, setSearchId] = useState(0)
  const [manual, setManual] = useState(false)
  const [draft, setDraft] = useState({ source_id: '', asset_id: '', version: '' })
  function find() {
    setQuery(terms.trim())
    setSearchId(n => n + 1)
  }
  function add(ref: AssetRef) {
    if (!assets.some(existing => pinLabel(existing) === pinLabel(ref))) change([...assets, ref])
    setManual(false)
    setTerms('')
    setQuery('')
    setDraft({ source_id: '', asset_id: '', version: '' })
  }
  return <div className="stack">
    {assets.map(asset => <div className="row" key={pinLabel(asset)}>
      <code>{pinLabel(asset)}</code>
      <button type="button" className="link" onClick={() => change(assets.filter(item => item !== asset))}>Remove citation</button>
    </div>)}
    {session.has('knowledge') && <>
      <label>Find evidence
        <input type="search" maxLength={256} value={terms} autoComplete="off" placeholder="Search by term or ID"
          onChange={e => setTerms(e.target.value)} onKeyDown={e => {
            if (e.key === 'Enter' && !e.nativeEvent.isComposing) { e.preventDefault(); find() }
          }} />
      </label>
      <button type="button" className="secondary" disabled={!terms.trim()} onClick={find}>Find versions</button>
      {query && <Hits key={searchId} input={{ query, task_id: task || undefined }} choose={add} />}
    </>}
    <button type="button" className="link" aria-expanded={manual} onClick={() => setManual(!manual)}>
      {manual ? 'Close manual entry' : 'Enter a citation by ID'}
    </button>
    {manual && <>
      {(['source_id', 'asset_id', 'version'] as const).map((key, i) =>
        <label key={key}>{['Source ID', 'Asset ID', 'Version'][i]}
          <input type="text" value={draft[key]} autoComplete="off" onChange={e => setDraft({ ...draft, [key]: e.target.value })} />
        </label>)}
      <button className="secondary" type="button" disabled={!Object.values(draft).every(validIdentifier)}
        onClick={() => add(draft)}>Add citation</button>
    </>}
  </div>
}
