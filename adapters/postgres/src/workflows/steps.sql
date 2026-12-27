-- The caller has already established the initiator or exact provider scope.
-- Pin checks below are evaluated at read time for both participants.
SELECT jsonb_build_object(
    'run_id',r.run_id,'requester',r.agent_id,'step_id',s.step_id,
    'request_id',s.request_id,'service_id',s.service_id,'agent_id',s.agent_id,
    'capability',s.capability,'version',s.version,'status',s.status,'progress',s.progress,
    'attempts',s.attempts,'lease_epoch',s.lease_epoch,'usage',s.usage,
    'message_id',s.message_id,'result_id',s.response_id,
    'deadline',floor(extract(epoch FROM r.deadline))::bigint,
    'updated_at',floor(extract(epoch FROM s.updated_at))::bigint,
    'lease_until',floor(extract(epoch FROM s.lease_until))::bigint,
    'asset_refs',coalesce(p.assets,'[]'::jsonb),
    'input',q.body::jsonb->'input','output',a.body::jsonb->'output','reason',a.body::jsonb->'reason')
FROM workflow_steps s
JOIN workflow_runs r USING (workspace_id,group_id,run_id)
JOIN current_bindings b ON (b.workspace_id,b.group_id,b.agent_id,b.membership_epoch)
                          =(s.workspace_id,s.group_id,s.agent_id,s.membership_epoch)
JOIN current_bindings c ON (c.workspace_id,c.group_id,c.agent_id,c.membership_epoch)
                          =(r.workspace_id,r.group_id,r.agent_id,r.membership_epoch)
JOIN messages q ON (q.workspace_id,q.group_id,q.message_id)=(s.workspace_id,s.group_id,s.message_id)
LEFT JOIN messages a ON (a.workspace_id,a.group_id,a.message_id)=(s.workspace_id,s.group_id,s.response_id)
LEFT JOIN mail_pins p ON (p.workspace_id,p.group_id,p.message_id)
                        =(s.workspace_id,s.group_id,coalesce(s.response_id,s.message_id))
WHERE s.run_id=$1 AND ($2::uuid IS NULL OR s.request_id=$2)
  AND EXISTS (SELECT FROM permitted_deliveries d WHERE
      (d.workspace_id,d.group_id,d.agent_id,d.membership_epoch,d.message_id)
      =(s.workspace_id,s.group_id,s.agent_id,s.membership_epoch,s.message_id)
      AND d.state NOT IN ('revoked','expired'))
  AND EXISTS (SELECT FROM permitted_mail_authors m WHERE
      (m.workspace_id,m.group_id,m.agent_id,m.membership_epoch,m.message_id)
      =(r.workspace_id,r.group_id,r.agent_id,r.membership_epoch,s.message_id))
  AND (s.response_id IS NULL OR (
      EXISTS (SELECT FROM permitted_deliveries d WHERE
          (d.workspace_id,d.group_id,d.agent_id,d.membership_epoch,d.message_id)
          =(r.workspace_id,r.group_id,r.agent_id,r.membership_epoch,s.response_id)
          AND d.state NOT IN ('revoked','expired'))
      AND EXISTS (SELECT FROM permitted_mail_authors m WHERE
          (m.workspace_id,m.group_id,m.agent_id,m.membership_epoch,m.message_id)
          =(s.workspace_id,s.group_id,s.agent_id,s.membership_epoch,s.response_id))))
ORDER BY s.step_id COLLATE "C"
