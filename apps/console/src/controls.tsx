import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from 'react'
import { explain, ProxyError, uncertain, type Action, type Session } from './api'

export type MailPage = 'Mail' | 'Conversations'
export type Page = MailPage | 'Tasks & resume' | 'Context cards' | 'Evidence' | 'Sources'
  | 'Library' | 'Private model' | 'Session' | 'FDE support' | 'Workflows' | 'Registry'
export type ResumeMail = { task: string; cursor?: string }

type Commit = <T>(title: string, action: Action<T>, applied: (value: T) => void, review?: ReactNode) => void
type Workspace = {
  session: Session
  owner: boolean
  addOwner: () => void
  task: string
  selectTask: (task: string) => void
  resumed?: ResumeMail
  open: (page: Page, resume?: ResumeMail) => void
  locked: boolean
  commit: Commit
}
export const Desk = createContext<Workspace | null>(null)
export function useDesk() {
  const context = useContext(Desk)
  if (!context) throw new Error('Missing workspace')
  return context
}

// Only a background poll may keep the current view while it checks for updates.
// Switching selectors, manual reloads and failed reads all clear private data.
export function useRead<T>(load: (signal: AbortSignal) => Promise<T>, selector: string | false = '', automatic = false) {
  const [revision, setRevision] = useState(0)
  const [poll, setPoll] = useState(0)
  const [result, setResult] = useState<{ key: string; poll: number; data?: T; error?: string }>()
  const key = selector === false ? false : `${revision}/${selector}`
  useEffect(() => {
    const controller = new AbortController()
    const { signal } = controller
    setResult(previous => previous?.key === key ? previous : undefined)
    if (key !== false) {
      void Promise.resolve().then(async () => {
        if (signal.aborted) return
        try {
          const data = await load(signal)
          if (!signal.aborted) setResult({ key, poll, data })
        } catch (error) {
          if (!signal.aborted) setResult({ key, poll, error: explain(error) })
        }
      })
    }
    return () => controller.abort()
  }, [key, poll])
  const value = result?.key === key ? result : undefined
  const busy = key !== false && value?.poll !== poll
  useEffect(() => {
    // Arm only after success; never queue requests behind a slow or denied read.
    if (!automatic || busy || !value || value.error) return
    const timer = window.setInterval(() => {
      if (!document.hidden) setPoll(n => n + 1)
    }, 25_000 + Math.random() * 5_000)
    return () => window.clearInterval(timer)
  }, [automatic, busy, value])
  return { data: value?.data, error: value?.error, busy, refresh: () => setRevision(n => n + 1) }
}

export function ReadState({ read }: { read: ReturnType<typeof useRead> }) {
  if (read.error) return <div className="problem" role="alert">{read.error}
    <button className="link" onClick={read.refresh} type="button">Try again</button>
  </div>
  return read.busy && read.data === undefined ? <p role="status">Checking the proxy…</p> : null
}

export function OwnerNote() {
  const { owner, addOwner } = useDesk()
  return owner ? null : <div className="audience-note">
    Requires your separate Owner login for this session.
    <button className="link" type="button" onClick={addOwner}>Add Owner proof</button>
  </div>
}

export function Fields({ onSave, children, disabled = false, className }: {
  onSave: (fields: Record<string, string>) => void
  children: ReactNode
  disabled?: boolean
  className?: string
}) {
  const { locked } = useDesk()
  return <form className={className} autoComplete="off" onSubmit={event => {
    event.preventDefault()
    if (!locked && !disabled) onSave(Object.fromEntries(new FormData(event.currentTarget)) as Record<string, string>)
  }}>
    <fieldset disabled={locked || disabled}>{children}</fieldset>
  </form>
}

export function IdField({ label, name, initial, optional = false, hint }: {
  label: string; name: string; initial?: string; optional?: boolean; hint?: string
}) {
  return <label>{label}
    <input type="text" name={name} defaultValue={initial} required={!optional} pattern="(?!\.{1,2}$)[A-Za-z0-9._:\-]{1,128}"
      title="1–128 letters, digits, periods, colons, underscores or hyphens" spellCheck={false} placeholder={hint} />
  </label>
}

export function dateLabel(value: number | string) {
  const time = new Date(typeof value === 'number' ? value * 1000 : value)
  return Number.isNaN(time.getTime()) ? 'Time unavailable' : time.toLocaleString()
}

type Attempt = {
  title: string
  key: string
  review?: ReactNode
  execute: () => Promise<() => void>
  check: Action<unknown>['check']
  started: number
}

// One review step per sensitive intent. Unknown outcomes stay locked to their original
// body, target, version and key, even if another window changes the object meanwhile.
export function useWrites(session: Session) {
  const [attempt, setAttempt] = useState<Attempt>()
  const [phase, setPhase] = useState<'review' | 'working' | 'unknown' | 'committed'>('review')
  const [notice, setNotice] = useState<{ text: string; error?: boolean }>()
  const [problem, setProblem] = useState('')
  const dialog = useRef<HTMLDialogElement>(null)
  const active = useRef(false)

  useEffect(() => {
    if (!attempt || !dialog.current) return
    // Native modal supplies keyboard containment, Escape and focus restoration.
    if (dialog.current.showModal) dialog.current.showModal()
    else dialog.current.open = true
  }, [attempt])

  function dismiss() {
    dialog.current?.close?.()
    active.current = false
    setAttempt(undefined)
  }

  async function check(operation: Attempt) {
    setPhase('working')
    try {
      const status = await operation.check()
      setProblem('')
      setPhase(status)
    } catch (error) {
      setProblem(explain(error))
      setPhase('unknown')
    }
  }

  async function send(operation: Attempt, retry = false) {
    if (retry && Date.now() - operation.started >= 86_400_000) {
      setProblem('The retry window has closed. Verify the result manually.')
      return
    }
    setPhase('working')
    let apply: () => void
    try {
      apply = await operation.execute()
    } catch (error) {
      if (session.lifetime.aborted) return
      if (uncertain(error)) return check(operation)
      if (retry) {
        setProblem(explain(error))
        setPhase('unknown')
        return
      }
      const conflict = error instanceof ProxyError && [409, 412].includes(error.status)
      setNotice({ error: true, text: `${operation.title}: ${explain(error)}${conflict ? ' Reload before changing this version.' : ''}` })
      dismiss()
      return
    }
    if (session.lifetime.aborted) return
    dismiss()
    setNotice({ text: `${operation.title} · Receipt confirmed. Check the refreshed state for current access.` })
    apply()
  }

  const commit: Commit = (title, action, applied, review) => {
    if (active.current || session.lifetime.aborted) return
    active.current = true
    setProblem('')
    setNotice(undefined)
    const operation = {
      title, key: action.key, review, check: action.check, started: Date.now(),
      execute: async () => {
        const result = await action.execute()
        return () => applied(result)
      },
    }
    setAttempt(operation)
    if (review) setPhase('review')
    else void send(operation)
  }

  const feedback = <>
    {notice && <div className={`banner ${notice.error ? 'problem' : 'receipt'}`} role={notice.error ? 'alert' : 'status'}>
      {notice.text}<button className="link" onClick={() => setNotice(undefined)}>Dismiss</button>
    </div>}
    {attempt && <dialog ref={dialog} aria-labelledby="action-heading" onCancel={event => {
      event.preventDefault()
      if (phase === 'review') dismiss()
    }}>
      <h2 id="action-heading">{attempt.title}</h2>
      {phase === 'review' ? <>
        <div className="review">{attempt.review}</div>
        <p>{session.binding.agent_id} · {session.binding.group_id}</p>
        <div className="actions">
          <button className="secondary" onClick={dismiss}>Cancel</button>
          <button className="solid" onClick={() => void send(attempt)}>Confirm</button>
        </div>
      </> : phase === 'working' ? <p role="status">Waiting for the proxy…</p> : <>
        <p role="alert">{phase === 'committed'
          ? 'The proxy confirms the original commit. Recover the receipt or reload the current state.'
          : 'Result unknown. Do not repeat external work or start a new operation.'}</p>
        <p>Operation key <code>{attempt.key}</code></p>
        {problem && <p role="alert">{problem}</p>}
        <div className="actions">
          {session.has('resolve') && <button className="secondary" onClick={() => void check(attempt)}>Check result</button>}
          <button className="solid" onClick={() => void send(attempt, true)}>
            {phase === 'committed' ? 'Recover receipt' : 'Retry original key'}
          </button>
          <button className="link" onClick={() => {
            setNotice({ error: true, text: `${attempt.title} · Verify manually before resubmitting. Key: ${attempt.key}` })
            dismiss()
          }}>Stop and verify manually</button>
        </div>
      </>}
    </dialog>}
  </>
  return { commit, locked: !!attempt, feedback, reset: () => setNotice(undefined) }
}
