import type { ReactNode } from 'react'
import { Icon } from './Icon'

export function ConsoleHeader({ intranet, landing, children }: {
  intranet?: boolean; landing?: boolean; children?: ReactNode
}) {
  return <header>
    <div className={landing && intranet ? 'wrap row directory-width' : 'wrap row'}>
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
        AgentAnt {intranet ? <span className="kind">Intranet</span> : <span className="sandbox">Sandbox</span>}
      </div>
      <div className="row">
        {!landing && <a className="install-link" href="/console/install/" target="_blank" rel="noopener noreferrer">
          <Icon name="download" />Install CLI &amp; skills
        </a>}
        {children}
      </div>
    </div>
  </header>
}
