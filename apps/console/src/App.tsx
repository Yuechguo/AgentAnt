import { useCallback, useEffect, useRef, useState } from 'react'
import { accessMode, type AccessMode } from './accessMode'
import { connect, explain, type Session } from './api'
import { ConsoleHeader } from './ConsoleHeader'
import { Icon } from './Icon'
import { Intranet } from './Intranet'
import { Workbench } from './Workbench'

export function App() {
  const [mode, setMode] = useState<AccessMode | undefined>(location.protocol === 'https:' ? undefined : 'legacy')
  useEffect(() => {
    if (location.protocol !== 'https:') return
    const controller = new AbortController()
    void accessMode(controller.signal).then(result => {
      if (!controller.signal.aborted) setMode(result)
    })
    return () => controller.abort()
  }, [])

  if (!mode) return <main className="login"><p role="status">Checking console access…</p></main>
  if (mode === 'mismatch') return <main className="login"><section className="panel">
    <h1>Check the console address</h1>
    <p role="alert">This is not the configured HTTPS origin. Ask your team for the trusted console link.</p>
  </section></main>
  return mode === 'legacy' ? <Sandbox /> : <Intranet origin={mode.origin} />
}

function Sandbox() {
  const input = useRef<HTMLInputElement>(null)
  const support = useRef<HTMLInputElement>(null)
  const active = useRef<AbortController | null>(null)
  const [session, setSession] = useState<Session | 'connecting'>()
  const [error, setError] = useState('')
  const busy = session === 'connecting'

  const end = useCallback((reason = '') => {
    active.current?.abort()
    active.current = null
    if (input.current) input.current.value = ''
    setSession(undefined)
    setError(reason)
  }, [])

  useEffect(() => {
    const clear = () => end()
    window.addEventListener('pagehide', clear)
    return () => {
      window.removeEventListener('pagehide', clear)
      active.current?.abort()
    }
  }, [end])

  async function start() {
    if (!input.current || active.current) return
    const token = input.current.value.trim()
    input.current.value = ''
    if (!/^[\x21-\x7e]+$/.test(token)) return setError('Enter just the token, without the “Bearer” prefix.')
    if (location.protocol !== 'https:' && !['localhost', '127.0.0.1', '[::1]'].includes(location.hostname)) {
      return setError('Use HTTPS or a loopback address to connect.')
    }
    const controller = new AbortController()
    active.current = controller
    setSession('connecting')
    setError('')
    try {
      const connected = await connect(token, controller.signal, () => end('Access denied. Check your test session.'),
        fetch, support.current?.checked)
      if (!controller.signal.aborted) setSession(connected)
    } catch (error) {
      if (!controller.signal.aborted) end(explain(error))
    }
  }

  return <>
    <ConsoleHeader>
      {session && <button className="secondary" onClick={() => end()}>{busy ? 'Cancel' : 'Switch session'}</button>}
    </ConsoleHeader>
    {session && !busy ? <Workbench session={session} /> :
      <main className="login">
        <section className="panel">
          <div className="stamp"><Icon name="mail" /></div>
          <h1>Open your workspace</h1>
          <p>Use a temporary Agent session to check mail, resume work or enter FDE support. This sandbox is for synthetic data only.</p>
          <label htmlFor="token">Temporary bearer token</label>
          <input ref={input} id="token" type="password" autoComplete="off" spellCheck={false}
            disabled={busy} placeholder="Token only, without “Bearer”"
            onKeyDown={event => { if (event.key === 'Enter') void start() }} />
          <label className="check">
            <input ref={support} type="checkbox" disabled={busy} /> Open an isolated FDE support desk
          </label>
          {error && <p role="alert">{error}</p>}
          <button className="primary" disabled={busy} onClick={start}>{busy ? 'Connecting…' : 'Connect'}</button>
          <div className="privacy"><Icon name="lock" />This tab keeps your token in memory only. Reload or switch sessions to clear it and your drafts.</div>
          <div className="subpanel onboarding">
            Setting up an agent? <a href="/console/install/" target="_blank" rel="noopener noreferrer">Share the installation guide</a>.
            No token needed.
          </div>
        </section>
      </main>}
  </>
}
