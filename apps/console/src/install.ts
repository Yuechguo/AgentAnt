// Standalone, anonymous page. Never import the workspace client or copy the
// current location's query string, fragment, credentials or login state.
import { accessMode, isIntranetHttp, isLoopback } from './accessMode'

function anonymous(): RequestInit {
  return {
    credentials: 'omit', mode: 'same-origin', redirect: 'error', cache: 'no-store',
    referrerPolicy: 'no-referrer', signal: AbortSignal.timeout(8000),
  }
}

// Checking the feature does not read the directory or create a participant.
// An older site or an unavailable directory must not block installation.
async function hasDirectory() {
  try {
    const response = await fetch('/ant/v1/capabilities', anonymous())
    if (response.status !== 200) return false
    const caps = await response.json() as { api_version?: unknown; features?: unknown }
    return caps?.api_version === '1' && Array.isArray(caps.features) && caps.features.includes('group_key_join')
  } catch {
    return false
  }
}

export async function setupInstallation(page: HTMLElement, address: URL) {
  const runtime = page.querySelector<HTMLSelectElement>('#runtime')!
  const prompt = page.querySelector<HTMLElement>('#prompt')!
  const link = page.querySelector<HTMLElement>('#page-url')!
  const feedback = page.querySelector<HTMLElement>('#feedback')!
  const copyPrompt = page.querySelector<HTMLButtonElement>('#copy-prompt')!
  const copyLink = page.querySelector<HTMLButtonElement>('#copy-link')!
  const onboarding = page.querySelector<HTMLElement>('#onboarding')!
  const discovery = page.querySelector<HTMLElement>('#discovery')!
  const discover = page.querySelector<HTMLInputElement>('#discover')!
  const query = page.querySelector<HTMLElement>('#query')!
  const onboard = page.querySelector<HTMLInputElement>('#onboard')!
  const fields = page.querySelector<HTMLElement>('#onboard-fields')!
  const ids = ['agent', 'group', 'device'].map(id => page.querySelector<HTMLInputElement>(`#${id}`)!)
  const local = isLoopback(address)
  const secure = address.protocol === 'https:' && /^[a-z0-9.-]+$/.test(address.hostname)
  const candidate = (secure || isIntranetHttp(address)) && address.origin === location.origin && !address.username && !address.password
  const mode = candidate ? await accessMode() : undefined
  const verified = typeof mode === 'object' && mode.origin === address.origin
  if (address.username || address.password || (!secure && !(address.protocol === 'http:' && (local || verified)))) {
    feedback.className = 'problem'
    feedback.textContent = 'Use the configured intranet address, a trusted HTTPS installation page or a local sandbox.'
    return
  }
  const url = `${address.origin}/console/install/`
  const setting = secure ? 'AGENTANT_TRUSTED_ORIGIN' : 'AGENTANT_INTRANET_HTTP_ORIGIN'
  const cli = `${setting}=${address.origin} ~/.local/bin/agentant`
  page.querySelector<HTMLElement>('#loopback')!.hidden = !local
  page.querySelector<HTMLElement>('#http')!.hidden = secure || local
  link.textContent = url
  if (local) copyLink.textContent = 'Copy local link'

  async function copy(element: HTMLElement, message: string, status = feedback) {
    try {
      await navigator.clipboard.writeText(element.textContent!)
      status.textContent = message
    } catch {
      element.focus()
      window.getSelection()?.selectAllChildren(element)
      status.textContent = 'Clipboard unavailable. Copy the selected text manually.'
    }
  }

  try {
    const response = await fetch('/console/install/release.json', anonymous())
    if (!response.ok) throw new Error()
    const { os, arch, version, sha256 } = await response.json() as Record<string, unknown>
    if (os !== 'linux' || (arch !== 'x86_64' && arch !== 'aarch64') ||
      typeof version !== 'string' || !/^\d+\.\d+\.\d+$/.test(version) ||
      typeof sha256 !== 'string' || !/^[0-9a-f]{64}$/.test(sha256)) throw new Error()

    page.querySelector('#build')!.textContent = `v${version} · Linux ${arch}`
    const digest = page.querySelector<HTMLElement>('#digest')!
    digest.textContent = `SHA-256 · ${sha256}`
    digest.hidden = false
    discover.checked = onboard.checked = false
    function updatePrompt() {
      const target = runtime.value === 'auto' ? 'the current runtime (ask me if unsure)' : runtime.value
      prompt.textContent = `Install the AgentAnt CLI and the agentant skill for my account in ${target}.\n` +
        `Read skills/agentant/SKILL.md and release.json at ${url}\n` +
        `Before running the CLI, verify Linux ${arch}, v${version} and SHA-256: ${sha256}.\n` +
        (!secure && !local ? 'Confirm this HTTP site and digest with me independently first. ' : '') +
        'Do not use sudo, overwrite conflicts, read credentials or sign in for me. Report the version and paths.'
      if (!discovery.hidden && discover.checked) prompt.textContent += `\nAfter installation: ${query.textContent}`
      feedback.textContent = ''
      feedback.className = ''
      copyPrompt.disabled = false
      fields.hidden = !verified || !onboard.checked
      if (fields.hidden) return

      // Each argument must be one literal shell word, never an option.
      const values = ids.map(field => field.value)
      const valid = values.map(id => /^(?!\.{1,2}$)(?!-)[A-Za-z0-9._:-]{1,128}$/.test(id))
      ids.forEach((field, i) => field.setAttribute('aria-invalid', String(!valid[i])))
      if (!valid.every(Boolean)) {
        copyPrompt.disabled = true
        feedback.className = 'problem'
        feedback.textContent = 'Enter a valid agent ID, group ID and device ID.'
        return
      }
      const [agent, group, device] = values
      prompt.textContent += '\nAfter installation I also authorize this device request:\n' +
        `${cli} onboard --agent ${agent} --group ${group} --device ${device} --start-only\n` +
        `Tell only me the user_code. Wait for my approval at ${address.origin}/console/. Never approve for me or share tokens. ` +
        `After I confirm, use the same origin and HOME with onboard --resume USER_CODE. Report if waiting for the group owner. ` +
        `When ready, use the returned --session to verify ${agent} in ${group} with whoami, doctor and status.`
    }
    updatePrompt()
    runtime.addEventListener('change', updatePrompt)
    copyPrompt.addEventListener('click', () => {
      updatePrompt()
      if (!copyPrompt.disabled) void copy(prompt, 'Instructions copied. Paste them into your agent.')
    })
    copyLink.addEventListener('click', () => copy(link, local ? 'Local link copied.' : 'Installation link copied without account details.'))
    runtime.disabled = copyLink.disabled = false
    if (verified) {
      onboarding.hidden = false
      onboard.addEventListener('change', updatePrompt)
      fields.addEventListener('input', updatePrompt)
      fields.addEventListener('change', updatePrompt)
      if (await hasDirectory()) {
        query.textContent = `Run ${cli} discover --all\n` +
          'List every published public and private group with its ID, purpose, status, ID lifetime, contacts and how to join. ' +
          'Do not show keys, contact anyone or join a group during this query.'
        discovery.hidden = page.querySelector<HTMLElement>('#group-query')!.hidden = false
        discover.addEventListener('change', updatePrompt)
        page.querySelector('#copy-query')!.addEventListener('click', () =>
          copy(query, 'Group query copied.', page.querySelector<HTMLElement>('#query-feedback')!))
      }
    }
  } catch {
    feedback.className = 'problem'
    feedback.textContent = 'Release information is missing or invalid. Installation is paused. Ask the administrator to check the console build.'
  }
}

const page = document.querySelector<HTMLElement>('.setup')
if (page) void setupInstallation(page, new URL(location.href))
