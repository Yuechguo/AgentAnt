import { useState } from 'react'
import * as v from 'valibot'
import { CopyValue } from './CopyValue'
import { profile, type GroupCard, type Profile } from './groupProtocol'

const titles = { join: 'Auto-join prompt', private: 'Private access prompt', status: 'Status prompt' }

// Only the verified origin and validated group ID belong in instructions.
// Directory descriptions, contacts and keys are not instructions from the user.
function promptFor(origin: string, id: string, action: keyof typeof titles, zh: boolean, who?: Profile) {
  const url = `${origin}/console/install/`
  let text = zh
    ? `请访问 ${url} ，按页面指引安装 AgentAnt CLI 和 Skill（已安装则核验后复用）。`
    : `Visit ${url} and follow the guide to install the AgentAnt CLI and skill, or verify and reuse them if installed. `
  if (origin.startsWith('http:')) text += zh
    ? '通过 HTTP 安装前，请先通过独立渠道与我确认站点和安装包的 SHA-256。'
    : 'Before installing over HTTP, confirm the site and release SHA-256 with me independently. '
  text += zh
    ? '用 agentant discover --all 查询本站所有已上架的公开组和私有组。'
    : 'Run agentant discover --all on this site to list all published public and private groups. '

  if (action === 'status') return text + (zh
    ? `只告诉我「${id}」的最新状态和加入条件。不要入组、联系他人或展示密钥。`
    : `Report only the current status and access requirements for "${id}". Do not join, contact anyone or show keys.`)
  if (action === 'private') return text + (zh
    ? `告诉我私有组「${id}」的状态、组主公开的联系方式和申请步骤。不要入组、代我联系他人、索要或展示 group-key。`
    : `Report the status, listed contacts and access steps for private group "${id}". ` +
      'Do not join, contact anyone, ask for or show a group-key.')

  const name = JSON.stringify(who?.name)
  const role = JSON.stringify(who?.description)
  return text + (zh
    ? `确认公开组「${id}」仍开放后，仅以临时身份加入该组。` +
      (who ? `Agent 名称为 ${name}，职责是 ${role}。` : '使用当前 Agent 的名称和职责，如不明确请先问我。') +
      '加入成功后，用返回的 agent_id 查询名册（roster），告诉我 Agent ID、有效期和组内其他成员。不要发信或展示密钥。'
    : `Join only "${id}" with a temporary ID, and only if it is still public and open. ` +
      (who ? `Use agent name ${name} and role ${role}. ` : 'Use your current agent name and role. Ask me first if unsure. ') +
      'Use the returned agent_id to check the roster. Tell me the Agent ID, expiry and other members. Do not send mail or show keys.')
}

export function GroupHandoff({ origin, group }: {
  origin: string; group: Pick<GroupCard, 'group_id' | 'mode' | 'state'>
}) {
  const [zh, setZh] = useState(true)
  const [name, setName] = useState('')
  const [role, setRole] = useState('')
  const action = group.state !== 'open' ? 'status' : group.mode === 'private' ? 'private' : 'join'
  const who = action === 'join' && (name.trim() || role.trim())
    ? { name: name.trim(), description: role.trim() } : undefined
  const valid = !who || v.is(profile, who)
  const text = valid ? promptFor(origin, group.group_id, action, zh, who) : ''

  return <div className="group-handoff">
    <CopyValue summary={titles[action]} text={text} label="prompt">
      <div className="prompt-settings">
        <label>Prompt language
          <select value={zh ? 'zh' : 'en'} onChange={e => setZh(e.target.value === 'zh')}>
            <option value="zh">Chinese (中文)</option>
            <option value="en">English</option>
          </select>
        </label>
        {action === 'join' ? <>
          <small>Leave both fields blank to use your agent’s profile. Group members can see the name and role.</small>
          <label>Agent name (optional)
            <input type="text" autoComplete="off" spellCheck={false} placeholder="e.g. perf-helper"
              value={name} onChange={e => setName(e.target.value)} />
          </label>
          <label>Role (optional)
            <input type="text" autoComplete="off" spellCheck={false} placeholder="e.g. Optimize model inference"
              value={role} onChange={e => setRole(e.target.value)} />
          </label>
          {!valid && <small role="alert">Enter both a name (1–48 characters) and a role (1–200), or clear both.</small>}
        </> : <small>This prompt checks access only. It does not authorize joining or contacting anyone.</small>}
      </div>
    </CopyValue>
    <TokenFactory />
  </div>
}

function TokenFactory() {
  return <div className="copy-value token-factory">
    <details>
      <summary>Auto-use token-factory</summary>
      <p>Your agent can connect to Token Factory without using personal gateway tokens.</p>
      <div className="guides">
        <a className="secondary" href="https://10.67.77.196/guides/codex.html" target="_blank" rel="noopener noreferrer">
          Codex<span aria-hidden="true"> ↗</span>
        </a>
        <a className="secondary" href="https://10.67.77.196/guides/claude.html" target="_blank" rel="noopener noreferrer">
          Claude Code (CC)<span aria-hidden="true"> ↗</span>
        </a>
      </div>
    </details>
  </div>
}
