import { createContext, useContext, useEffect, useEffectEvent, useRef, useState, type ReactNode } from 'react'
import type { Binding, GroupSite, Owner } from './access'
import { explain, ProxyError, uncertain } from './api'
import type { MailPage } from './controls'
import { supportGroup } from './groupProtocol'
import { Icon } from './Icon'

export const tabs = ['Connect', 'Directory', 'Groups', 'Agents & grants', 'Devices'] as const
export type Tab = typeof tabs[number]
type Intent = { title: string; detail: ReactNode; send: () => Promise<string | void>; danger?: boolean }
type Notice = { text: string; error?: boolean }
type Account = {
  owner: Owner
  site?: GroupSite
  revision: number
  go: (page: Tab) => void
  historyAvailable: boolean
  openMail: (binding: Binding, page?: MailPage) => void
  ask: (intent: Intent) => void
  checkCode: (read: () => Promise<void>) => void
}
export const AccountDesk = createContext<Account | null>(null)

export function useAccount() {
  const context = useContext(AccountDesk)
  if (!context) throw new Error('Missing owner login')
  return context
}

export function MailButtons({ binding }: { binding: Binding }) {
  const { historyAvailable, openMail } = useAccount()
  return <>
    {historyAvailable && !supportGroup(binding.group_id) &&
      <button className="secondary history-link" aria-label={`History for ${binding.agent_id} in ${binding.group_id}`}
        onClick={() => openMail(binding, 'Conversations')}><Icon name="chat" />History</button>}
    <button className="secondary" onClick={() => openMail(binding)}>Open Mail</button>
  </>
}

export function useExpiry(deadline: number | undefined, expire: () => void) {
  const onExpiry = useEffectEvent(expire)
  useEffect(() => {
    if (!deadline) return
    let timer: number
    const check = () => {
      window.clearTimeout(timer)
      const remaining = deadline * 1000 - Date.now()
      if (remaining <= 0) onExpiry()
      else timer = window.setTimeout(check, Math.min(remaining, 2_147_000_000))
    }
    check()
    window.addEventListener('focus', check)
    return () => {
      window.clearTimeout(timer)
      window.removeEventListener('focus', check)
    }
  }, [deadline])
}

// Owner writes have no general receipt lookup. Capture a single intent before
// opening the dialog; never replay it, even if a response is lost.
export function useOwnerActions(lifetime: AbortSignal, refresh: () => void) {
  const [intent, setIntent] = useState<Intent>()
  const [notice, notify] = useState<Notice>()
  const [working, setWorking] = useState(false)
  const dialog = useRef<HTMLDialogElement>(null)
  const sending = useRef(false)
  const locked = working || !!intent

  useEffect(() => {
    if (!intent || !dialog.current) return
    if (dialog.current.showModal) dialog.current.showModal()
    else dialog.current.open = true
  }, [intent])

  function cancel() {
    if (sending.current) return
    dialog.current?.close?.()
    setIntent(undefined)
  }

  async function run(send: Intent['send'], write: boolean) {
    if (sending.current || lifetime.aborted) return
    sending.current = true
    setWorking(true)
    notify(undefined)
    try {
      const text = await send()
      if (text && !lifetime.aborted) {
        notify({ text })
        refresh()
      }
    } catch (error) {
      if (lifetime.aborted) return
      const text = write && uncertain(error)
        ? `Result not confirmed. ${error instanceof ProxyError ? error.message : 'Check the current state before submitting another request.'}`
        : explain(error)
      notify({ text, error: true })
      if (write) refresh()
    } finally {
      sending.current = false
      setWorking(false)
      cancel()
    }
  }

  const feedback = <>
    {notice && <div className={`banner ${notice.error ? 'problem' : 'receipt'}`} role={notice.error ? 'alert' : 'status'}>
      {notice.text}<button type="button" className="link" onClick={() => notify(undefined)}>Dismiss</button>
    </div>}
    {working && !intent && <p role="status">Checking the code…</p>}
    {intent && <dialog ref={dialog} aria-labelledby="confirm-owner" onCancel={event => {
      event.preventDefault()
      cancel()
    }}>
      <h2 id="confirm-owner">{intent.title}</h2>
      <div className="review">{intent.detail}</div>
      {working ? <p role="status">Waiting for confirmation…</p> : <div className="actions">
        <button className="secondary" onClick={cancel}>Cancel</button>
        <button className={intent.danger ? 'danger' : 'solid'} onClick={() => void run(intent.send, true)}>Confirm</button>
      </div>}
    </dialog>}
  </>

  return {
    locked, working, feedback, notify,
    ask: (next: Intent) => { if (!locked && !lifetime.aborted) setIntent(next) },
    checkCode: (read: () => Promise<void>) => { if (!locked) void run(read, false) },
  }
}

export function OwnerForm({ label, children, save }: {
  label: string; children: ReactNode; save: (fields: Record<string, string>) => void
}) {
  return <form aria-label={label} autoComplete="off" onSubmit={event => {
    event.preventDefault()
    save(Object.fromEntries(new FormData(event.currentTarget)) as Record<string, string>)
  }}>
    <fieldset>{children}</fieldset>
  </form>
}

export function AgentChoice({ agents, label = 'Agent' }: { agents: string[]; label?: string }) {
  return <label>{label}
    <select name="agent" defaultValue="" required>
      <option value="" disabled>Choose a registered agent</option>
      {agents.map(id => <option key={id}>{id}</option>)}
    </select>
  </label>
}
