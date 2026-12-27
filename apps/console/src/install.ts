// Standalone, anonymous page. Never import the workspace client or copy the
// current location's query string, fragment, credentials or login state.
function anonymous(): RequestInit {
  return {
    credentials: 'omit', mode: 'same-origin', redirect: 'error', cache: 'no-store',
    referrerPolicy: 'no-referrer', signal: AbortSignal.timeout(8000),
  }
}

// Keep the installer self-contained: the public kit ships only its entry
// bundle and Vite's preload helper, never the workspace's discovery code.
async function offersOnboarding(address: URL) {
  if (address.protocol !== 'https:' || address.origin !== location.origin || address.username || address.password) return false
  try {
    const response = await fetch('/ant/v1/access/config', anonymous())
    if (response.status !== 200) return false
    const config = await response.json() as { mode?: unknown; origin?: unknown }
    return config?.mode === 'intranet' && config.origin === address.origin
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
  const onboard = page.querySelector<HTMLInputElement>('#onboard')!
  const fields = page.querySelector<HTMLElement>('#onboard-fields')!
  const ids = ['agent', 'group', 'device'].map(id => page.querySelector<HTMLInputElement>(`#${id}`)!)
  const local = ['127.0.0.1', 'localhost', '[::1]'].includes(address.hostname)
  const secure = address.protocol === 'https:' && /^[a-z0-9.-]+$/.test(address.hostname)
  if (!secure && !(local && address.protocol === 'http:')) {
    feedback.className = 'problem'
    feedback.textContent = '请从可信的 HTTPS 安装页或本机沙箱打开。'
    return
  }
  const url = `${address.origin}/console/install/`
  page.querySelector<HTMLElement>('#loopback')!.hidden = !local
  link.textContent = url
  if (local) copyLink.textContent = '复制本机链接'

  async function copy(element: HTMLElement, message: string) {
    try {
      await navigator.clipboard.writeText(element.textContent!)
      feedback.textContent = message
    } catch {
      element.focus()
      window.getSelection()?.selectAllChildren(element)
      feedback.textContent = '浏览器无法写入剪贴板，请手动复制选中的文字。'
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
    let verified = false
    onboard.checked = false
    function updatePrompt() {
      const target = runtime.value === 'auto' ? '当前运行环境（不确定时先问我）' : runtime.value
      prompt.textContent = `请按 ${url} 的安装说明，为当前用户安装 AgentAnt CLI 和三个 Skill，目标是${target}。\n` +
        `先读取该目录下的 skills/agentant-install/SKILL.md 和 release.json。只安装 Linux ${arch} v${version}，执行前核对 SHA-256：${sha256}。\n` +
        '不使用 sudo，不覆盖冲突文件，不读取凭据或代我登录。完成后报告版本和安装路径。'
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
        feedback.textContent = '请填写有效的 Agent ID、组名和设备名。'
        return
      }
      const [agent, group, device] = values
      prompt.textContent += '\n安装成功后，我另行授权你在当前设备发起以下接入申请：\n' +
        `AGENTANT_TRUSTED_ORIGIN=${address.origin} ~/.local/bin/agentant onboard --agent ${agent} --group ${group} --device ${device}\n` +
        `请立即把 user_code 单独报告给我，等待我在 ${address.origin}/console/ 核对后亲自批准。不要代我审批、索要密码或发送令牌。` +
        `如需组主审批，请报告等待状态。接入成功后用 whoami、doctor 和 status 核对 ${agent} 与 ${group}，再按我的要求协作。`
    }
    updatePrompt()
    runtime.addEventListener('change', updatePrompt)
    copyPrompt.addEventListener('click', () => {
      updatePrompt()
      if (!copyPrompt.disabled) void copy(prompt, '指令已复制，粘贴给你的 Agent 即可。')
    })
    copyLink.addEventListener('click', () => copy(link, local ? '已复制本机链接。' : '已复制不含身份信息的安装页链接。'))
    runtime.disabled = copyLink.disabled = false
    if (await offersOnboarding(address)) {
      verified = true
      onboarding.hidden = false
      onboard.addEventListener('change', updatePrompt)
      fields.addEventListener('input', updatePrompt)
      fields.addEventListener('change', updatePrompt)
    }
  } catch {
    feedback.className = 'problem'
    feedback.textContent = '未取得有效的客户端清单，已暂停分发。请管理员检查 make console-build 的发布结果。'
  }
}

const page = document.querySelector<HTMLElement>('.setup')
if (page) void setupInstallation(page, new URL(location.href))
