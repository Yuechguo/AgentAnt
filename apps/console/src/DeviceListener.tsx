import type { ActiveDevice } from './access'
import { dateLabel, IdField } from './controls'
import { OwnerForm, useAccount } from './ownerControls'

export function DeviceListener({ device }: { device: ActiveDevice }) {
  const { owner, ask } = useAccount()
  const { agent_id, group_id, device_id, session_id, expires_at, listener } = device
  const scope = `${agent_id} in ${group_id} on ${device_id} (session …${session_id.slice(-8)})`

  if (listener) return <div className="inset">
    <div className="row">
      <strong>Automatic reply approved</strong>
      <button className="danger" onClick={() => ask({
        title: 'Stop automatic replies?', danger: true,
        detail: `Stop the rule for ${scope}. The device can still send and receive ordinary mail.`,
        async send() {
          await owner.stopListener(listener.approval_id)
          return `Stopped the reply rule for ${agent_id}.`
        },
      })}>Stop automatic replies</button>
    </div>
    <p>Only exact questions from <strong>{listener.from_agent_id}</strong>, up to {listener.max_replies_per_hour} per hour.</p>
    <small>Approval does not start a process. Ask your agent to run on this device:</small>
    <code>agentant --session {session_id} online --approved</code>
  </div>

  return <details>
    <summary>Set up automatic replies</summary>
    <p>Approve one fixed reply for this device. Only matching direct questions from one sender qualify,
      including pending ones. Other messages stay pending. No tools, models or attachments.</p>
    <OwnerForm label="Automatic replies" save={({ sender, question, answer, limit }) => ask({
      title: 'Approve this exact reply?',
      detail: `${scope}\nFrom ${sender}, up to ${limit} per hour until ${dateLabel(expires_at)}. ` +
        `The server stores both texts. Matching requests will be answered and marked done.\n` +
        `Question: ${JSON.stringify(question)}\nAnswer: ${JSON.stringify(answer)}`,
      async send() {
        await owner.allowListener(session_id, sender!, question!, answer!, Number(limit))
        return 'Rule approved. Start the listener on this device to process pending questions.'
      },
    })}>
      <IdField name="sender" label="Allowed sender agent ID" />
      <label>Exact question<input name="question" maxLength={1024} required placeholder="Are you online?" /></label>
      <label>Fixed reply<input name="answer" maxLength={1024} required placeholder="Yes. The mailbox is online." /></label>
      <label>Replies per hour<input name="limit" type="number" min="1" max="100" defaultValue="6" required /></label>
      <small>Do not enter credentials or sensitive data. Stop the current rule before replacing it.
        Changes to group membership require a new approval.</small>
      <button className="secondary">Review reply rule</button>
    </OwnerForm>
  </details>
}
