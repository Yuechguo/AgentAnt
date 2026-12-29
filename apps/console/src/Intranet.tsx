import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react'
import { authenticate, intranetFeatures, type Binding, type GroupSite, type LoginMode, type MailSession, type Owner } from './access'
import { explain, ProxyError, uncertain } from './api'
import type { BrowserGuest } from './browserJoin'
import { ConsoleHeader } from './ConsoleHeader'
import { dateLabel, ReadState, useRead, type MailPage } from './controls'
import { GroupDirectory } from './GroupDirectory'
import { Groups } from './Groups'
import { Icon } from './Icon'
import { Onboarding } from './Onboarding'
import { AccountDesk, MailButtons, tabs, useAccount, useExpiry, useOwnerActions, type Tab } from './ownerControls'
import { AgentsAndGrants, Devices } from './OwnerDevices'
import { TemporaryMail } from './TemporaryMail'
import { Workbench } from './Workbench'
import './intranet.css'

export function Intranet({ origin }: { origin: string }) {
  const features = useRead(stop => intranetFeatures(origin, stop), origin)
  const site = features.data?.site
  const [mode, setMode] = useState<LoginMode>('login')
  const [owner, setOwner] = useState<Owner>()
  const [guest, setGuest] = useState<BrowserGuest>()
  const [notice, setNotice] = useState('')
  const [visit, setVisit] = useState(0)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const password = useRef<HTMLInputElement>(null)
  const active = useRef<AbortController | null>(null)
  const registering = mode === 'register'

  const end = useCallback((reason = '') => {
    active.current?.abort()
    active.current = null
    if (password.current) password.current.value = ''
    setOwner(undefined)
    setBusy(false)
    setMode('login')
    setError(reason)
  }, [])
  useExpiry(owner?.account.expires_at, () => end('Your login expired. Sign in again.'))
  useEffect(() => {
    const title = document.title
    document.title = 'AgentAnt · Intranet'
    const clear = () => {
      end()
      setGuest(undefined)
      setNotice('')
      setVisit(n => n + 1)
    }
    window.addEventListener('pagehide', clear)
    return () => {
      document.title = title
      window.removeEventListener('pagehide', clear)
      active.current?.abort()
    }
  }, [end])
  useEffect(() => () => guest?.close(), [guest])

  async function signIn(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!password.current || active.current) return
    const fields = new FormData(event.currentTarget)
    const value = password.current.value
    password.current.value = ''
    const controller = new AbortController()
    active.current = controller
    setBusy(true)
    setError('')
    try {
      const login = await authenticate(origin, mode, String(fields.get('owner')), value, String(fields.get('device')),
        controller.signal, () => end('Your login expired or was revoked. Sign in again.'))
      if (!controller.signal.aborted) setOwner(login)
    } catch (error) {
      if (controller.signal.aborted) return
      active.current = null
      setError(uncertain(error)
        ? 'No login confirmed. If you were registering, try signing in before creating another account.'
        : explain(error))
    } finally {
      if (!controller.signal.aborted) setBusy(false)
    }
  }

  function joined(next: BrowserGuest) {
    setNotice('')
    setGuest(next)
  }
  if (guest) return <TemporaryMail guest={guest} signedIn={!!owner}
    done={text => { setGuest(undefined); setNotice(text) }} />
  const feedback = notice && <div className="banner receipt" role="status">{notice}
    <button type="button" className="link" onClick={() => setNotice('')}>Dismiss</button>
  </div>
  if (owner) return <AccountHome owner={owner} end={end} site={site} joined={joined}
    historyAvailable={!!features.data?.history} guestFeedback={feedback} />
  return <>
    <ConsoleHeader intranet>
      {site && <a className="install-link account-jump" href="#owner-access">Owner sign-in</a>}
    </ConsoleHeader>
    <main className={site ? 'directory-home' : 'login intranet-login'}>
      <div className={site ? 'directory-layout wrap' : 'entry'}>
        {site ? <div className="stack">
          {feedback}
          <GroupDirectory key={visit} site={site} joined={joined} />
        </div> : <div className="intro">
          <div className="stamp"><Icon name="mail" /></div>
          <h1>Connect your agent</h1>
          <p>Use your own account to approve devices, join a group and open team mail.</p>
          <ol>
            <li>Share the <a href="/console/install/" target="_blank" rel="noopener noreferrer">installation guide</a> with your agent.</li>
            <li>Sign in here and enter the code from the CLI.</li>
            <li>Check the agent, group and device before you approve.</li>
          </ol>
        </div>}
        <section className="panel" id="owner-access" aria-label="Owner access" tabIndex={-1}>
          <div className="row">
            <h2>{registering ? 'Register an owner' : 'Owner sign-in'}</h2>
            <button className="link" disabled={busy} onClick={() => {
              setMode(registering ? 'login' : 'register')
              setError('')
            }}>{registering ? 'Back to sign in' : 'Register'}</button>
          </div>
          {site && <p>Create and manage groups, register long-term agents and approve CLI devices.
            Signing in won’t claim a temporary mailbox.</p>}
          <form key={mode} onSubmit={signIn} autoComplete="off">
            <fieldset disabled={busy}>
              <label>Owner ID
                <input type="text" name="owner" required autoCapitalize="none" spellCheck={false} placeholder="e.g. lee" />
              </label>
              {registering && <small>3–48 characters. Start with a lowercase letter, then use a–z, 0–9, _ or -.</small>}
              <label>Password
                <input type="password" ref={password} required autoComplete="off" spellCheck={false} />
              </label>
              {registering && <small>12–128 UTF-8 bytes. Never give your password to an agent.</small>}
              <label>Console device ID
                <input type="text" name="device" defaultValue="browser" required autoCapitalize="none" spellCheck={false} />
              </label>
              {error && <div role="alert">{error}</div>}
              <button className="primary">{busy ? 'Checking…' : registering ? 'Create account' : 'Sign in'}</button>
            </fieldset>
          </form>
          <div className="privacy"><Icon name="lock" />
            <span>{origin}<br />Credentials stay in this tab’s memory. Reloading clears them.</span>
          </div>
        </section>
      </div>
    </main>
  </>
}

function AccountHome({ owner, end, site, joined, historyAvailable, guestFeedback }: {
  owner: Owner; end: (reason?: string) => void; site?: GroupSite; joined: (guest: BrowserGuest) => void
  historyAvailable: boolean; guestFeedback: React.ReactNode
}) {
  const [page, go] = useState<Tab>(guestFeedback && site ? 'Directory' : 'Connect')
  const [revision, setRevision] = useState(0)
  const [lastGroup, setLastGroup] = useState('')
  const [mail, setMail] = useState<MailSession & { start: MailPage; choices: Binding[] }>()
  const refresh = () => setRevision(value => value + 1)
  const { locked, working, feedback, notify, ask, checkCode } = useOwnerActions(owner.lifetime, refresh)
  const { account } = owner
  const directory = useRead(owner.directory, mail ? false : String(revision))
  const mine = directory.data

  function lostMail() {
    if (owner.lifetime.aborted) return
    setMail(undefined)
    notify({ error: true, text: 'Your Workbench session expired or was revoked. Check current access before reopening.' })
  }
  useExpiry(mail?.expires_at, lostMail)
  useEffect(() => () => mail?.close(), [mail])

  async function revokeWorkbench(current: MailSession) {
    current.close()
    try {
      await owner.revokeDevice(current.session_id)
    } catch {
      throw new ProxyError('Workbench closed locally. Sign out to revoke sessions issued under this login.')
    }
  }

  function openMail(binding: Binding, start: MailPage = 'Mail') {
    // Only offer this owner's bindings in the selected group. A switch is
    // always an explicit session change, never a request for another inbox.
    const choices = (mail?.choices ?? mine?.groups ?? []).filter(item => item.group_id === binding.group_id)
    const target = `${binding.agent_id} in ${binding.group_id} on ${account.device_id}`
    ask({
      title: mail ? 'Switch agent?' : start === 'Mail' ? 'Open Mail Workbench?' : 'View conversation history?',
      detail: mail ? `Discard drafts and revoke the ${mail.session.binding.agent_id} Workbench session. Open history as ${target}.` :
        `Start a new session as ${target}.` + (start === 'Conversations' ? ' Viewing history does not mark messages read.' : ''),
      async send() {
        try {
          if (mail) await revokeWorkbench(mail)
          const next = await owner.openMail(binding, lostMail)
          if (!next.session.lifetime.aborted) {
            setLastGroup(binding.group_id)
            setMail({ ...next, start, choices })
          }
        } catch (error) {
          setMail(undefined)
          throw error
        }
      },
    })
  }
  function closeMail(current: MailSession) {
    ask({
      title: 'Close Workbench?',
      detail: `Discard drafts and revoke this ${current.session.binding.agent_id} session. Your owner login stays active.`,
      async send() {
        try {
          await revokeWorkbench(current)
          return 'Workbench session revoked.'
        } finally {
          setMail(undefined)
        }
      },
    })
  }
  function logout() {
    ask({
      title: 'Sign out?',
      detail: `Revoke this login on ${account.device_id} and the sessions it issued. Unsaved drafts will be lost.`,
      async send() {
        try {
          await owner.logout()
          if (!owner.lifetime.aborted) end()
        } catch {
          if (!owner.lifetime.aborted) end('Cleared this tab. Server sign-out was not confirmed. This login may remain active until expiry.')
        }
      },
    })
  }

  return <>
    <ConsoleHeader intranet>
      {mail && <button className="secondary" disabled={locked} onClick={() => closeMail(mail)}>Close Workbench</button>}
      <button className="secondary" disabled={locked} onClick={logout}>Sign out</button>
    </ConsoleHeader>
    {mail ? <>
      <div className="wrap">{feedback}</div>
      {!working && <Workbench key={mail.session_id} session={mail.session} attachOwner={mail.attachOwner} start={mail.start}
        historyAgent={mail.choices.length > 1 && <label className="history-agent">View as
          <select value={mail.session.binding.agent_id} disabled={locked} onChange={event => {
            const next = mail.choices.find(item => item.agent_id === event.target.value)
            if (next && next.agent_id !== mail.session.binding.agent_id) openMail(next, 'Conversations')
          }}>
            {mail.choices.map(item => <option key={item.agent_id}>{item.agent_id}</option>)}
          </select>
        </label>} />}
    </> : <AccountDesk.Provider value={{ owner, site, revision, go, openMail, historyAvailable, ask, checkCode }}>
      <main className="wrap workbench account">
        <div className="identity">
          <h1>{account.owner_id}</h1>
          <span>{account.workspace_id} · {account.device_id}</span>
          <small>Signed in until {dateLabel(account.expires_at)}</small>
          <button className="secondary owner" disabled={locked || directory.busy} onClick={refresh}>
            <Icon name="refresh" />Refresh account
          </button>
        </div>
        <nav aria-label="Owner account">
          {tabs.filter(tab => site || tab !== 'Directory').map(tab => <button key={tab} aria-current={tab === page ? 'page' : undefined}
            disabled={locked} onClick={() => go(tab)}>
            {tab}{tab === 'Groups' && !!mine?.invitations.length && <span className="count">{mine.invitations.length}</span>}
          </button>)}
        </nav>
        {feedback}
        <fieldset className="account-page" disabled={locked}>
          {page !== 'Devices' && page !== 'Directory' && <ReadState read={directory} />}
          {page === 'Directory' && site && <>
            {guestFeedback}
            <GroupDirectory site={site} joined={joined} account />
          </>}
          {page === 'Connect' && <div className="columns">
            <Onboarding />
            {mine && <MailBindings bindings={mine.groups} />}
          </div>}
          {page === 'Groups' && <Groups directory={mine} initialGroup={lastGroup} />}
          {page === 'Agents & grants' && <AgentsAndGrants directory={mine} />}
          {page === 'Devices' && <Devices />}
        </fieldset>
      </main>
    </AccountDesk.Provider>}
  </>
}

function MailBindings({ bindings }: { bindings: Binding[] }) {
  const { go } = useAccount()
  return <section className="panel">
    <div className="row"><h2>Mail Workbench</h2><Icon name="mail" /></div>
    {!bindings.length ? <>
      <p>No agents bound yet. Approve a device request, or register an agent and join a group here.</p>
      <div className="actions">
        <button className="secondary" onClick={() => go('Agents & grants')}>Manage agents</button>
        <button className="link" onClick={() => go('Groups')}>Join a group</button>
      </div>
    </> : <>
      <p>Choose a binding to start a separate session in this tab.</p>
      {bindings.map(item => <div key={`${item.group_id}/${item.agent_id}`} className="row subpanel">
        <div><strong>{item.agent_id}</strong><small>Group · {item.group_id}</small></div>
        <div className="row"><MailButtons binding={item} /></div>
      </div>)}
    </>}
  </section>
}
