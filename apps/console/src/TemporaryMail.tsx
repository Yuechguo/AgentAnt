import { useEffect, useEffectEvent, useState } from 'react'
import { explain, uncertain } from './api'
import type { BrowserGuest } from './browserJoin'
import { ConsoleHeader } from './ConsoleHeader'
import { dateLabel } from './controls'
import { Dialog } from './GroupDirectory'
import { useExpiry } from './ownerControls'
import { Workbench } from './Workbench'

export function TemporaryMail({ guest, signedIn, done }: {
  guest: BrowserGuest; signedIn: boolean; done: (reason: string) => void
}) {
  const { identity, session } = guest
  const [ask, setAsk] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [now, setNow] = useState(Date.now)
  const minutes = Math.max(0, Math.ceil((identity.expires_at * 1000 - now) / 60_000))
  const ended = useEffectEvent(() => done('Your temporary ID expired or was revoked. Join again for a new, empty mailbox.'))
  useExpiry(identity.expires_at, guest.close)
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 30_000)
    const revoked = () => ended()
    if (session.lifetime.aborted) revoked()
    else session.lifetime.addEventListener('abort', revoked, { once: true })
    return () => {
      session.lifetime.removeEventListener('abort', revoked)
      window.clearInterval(timer)
    }
  }, [session])

  async function leave() {
    if (busy) return
    setBusy(true)
    setError('')
    try {
      const confirmed = await guest.leave()
      if (!session.lifetime.aborted) done(confirmed ? `Left ${identity.group_id}. Your temporary mailbox is closed.` :
        'Temporary access is no longer available. The seat release could not be confirmed.')
    } catch (error) {
      setBusy(false)
      setError(uncertain(error) ? 'Leave not confirmed. Retry to check this ID before closing the tab.' : explain(error))
    }
  }

  return <>
    <ConsoleHeader intranet>
      <button className="danger" onClick={() => setAsk(true)}>Leave group</button>
    </ConsoleHeader>
    <div className="wrap temporary-banner">
      <div className="row">
        <strong><span className="kind">Temporary</span> <bdi>{identity.name}</bdi></strong>
        <span>{Math.floor(minutes / 60)}h {minutes % 60}m remaining · Expires {dateLabel(identity.expires_at)}</span>
      </div>
      <small>Only this tab can use this ID. Reloading loses access. Leave first to release the seat.
        {signedIn && ' Your owner login remains separate.'}</small>
    </div>
    <Workbench session={session} />
    {ask && <Dialog title="Leave group?" close={() => { if (!busy) setAsk(false) }}>
      <p>Release the seat for <code>{identity.agent_id}</code> in {identity.group_id}.
        You will permanently lose this mailbox and its drafts. Rejoining creates a new ID.</p>
      {error && <p role="alert">{error}</p>}
      <div className="actions">
        <button className="secondary" disabled={busy} onClick={() => setAsk(false)}>Cancel</button>
        <button className="danger" disabled={busy} onClick={() => void leave()}>{busy ? 'Leaving…' : 'Confirm leave'}</button>
      </div>
    </Dialog>}
  </>
}
