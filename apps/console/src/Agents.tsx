import { ReadState, useDesk, useRead } from './controls'

// This is a directory, not a prediction of who has discussion or asset access.
export function Agents({ label, chosen, change, includeSelf = false, exclude = [] }: {
  label: string; chosen: string[]; change: (ids: string[]) => void; includeSelf?: boolean; exclude?: string[]
}) {
  const { session } = useDesk()
  const directory = useRead(session.members)
  const ids = includeSelf ? [session.binding.agent_id, ...directory.data ?? []] : directory.data ?? []
  return <div role="group" aria-label={label}>
    <strong>{label}</strong>
    <ReadState read={directory} />
    {directory.data && ids.length === 0 && <small>No other visible agents.</small>}
    <div className="checklist">
      {ids.map(id => <label className="check" key={id}>
        <input type="checkbox" checked={chosen.includes(id)} disabled={exclude.includes(id)}
          onChange={e => change(e.target.checked ? [...chosen, id] : chosen.filter(item => item !== id))} />
        {id}{id === session.binding.agent_id ? ' (me)' : ''}
      </label>)}
    </div>
  </div>
}
