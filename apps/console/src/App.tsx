import { useCallback, useEffect, useRef, useState } from 'react'
import { connect, explain, type Session } from './api'
import { Icon } from './Icon'
import { Workbench } from './Workbench'

export function App() {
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
    <header>
      <div className="wrap row">
        <div className="brand">
          <svg aria-hidden="true" width="34" height="34" viewBox="0 0 34 34">
            <rect width="34" height="34" rx="10" fill="currentColor" />
            <g fill="white" transform="rotate(35 17 17)">
              <path d="M15 10l-3-5m7 5 3-5m-9 11-5-3m13 3 5-3m-13 6-5 3m13-3 5 3"
                stroke="white" strokeWidth="1.6" strokeLinecap="round" />
              <circle cx="17" cy="11" r="3.6" /><circle cx="17" cy="17.5" r="2.4" />
              <ellipse cx="17" cy="24" rx="3.5" ry="4" />
            </g>
          </svg>
          AgentAnt <span className="sandbox">Sandbox</span>
        </div>
        <div className="row">
          <a className="install-link" href="/console/install/" target="_blank" rel="noopener noreferrer">
            <Icon name="download" />Install CLI &amp; skills
          </a>
          {session && <button className="secondary" onClick={() => end()}>{busy ? 'Cancel' : 'Switch session'}</button>}
        </div>
      </div>
    </header>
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
