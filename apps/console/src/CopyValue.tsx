import { useEffect, useRef, useState, type ReactNode } from 'react'

export function CopyValue({ text, label, summary, children }: {
  text: string; label: string; summary?: string; children?: ReactNode
}) {
  const preview = useRef<HTMLDetailsElement>(null)
  const value = useRef<HTMLPreElement>(null)
  const [feedback, setFeedback] = useState('')
  useEffect(() => setFeedback(''), [text])

  async function copy() {
    try {
      await navigator.clipboard.writeText(text)
      setFeedback('Copied.')
    } catch {
      if (!value.current) return
      // Cross-host HTTP usually has no clipboard API. Reveal before selecting.
      if (preview.current) preview.current.open = true
      value.current.focus()
      window.getSelection()?.selectAllChildren(value.current)
      setFeedback('Select and copy the text manually.')
    }
  }

  const content = text && <pre ref={value} tabIndex={0} dir="ltr" translate="no">{text}</pre>
  return <div className="copy-value">
    {summary ? <details ref={preview}>
      <summary>{summary}</summary>
      {children}
      {content}
    </details> : content}
    <div className="row">
      <button type="button" className="secondary" disabled={!text} onClick={copy}>Copy {label}</button>
      {feedback && <small role="status">{feedback}</small>}
    </div>
  </div>
}
