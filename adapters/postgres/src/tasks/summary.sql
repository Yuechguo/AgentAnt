-- Bootstrap projection: no history, consultation, mailbox or evidence body.
WITH me AS (
    SELECT * FROM task_cards WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3
      AND agent_id=$4 AND membership_epoch=$5
)
SELECT me.card || CASE WHEN NOT me.participant THEN '{}'::jsonb ELSE jsonb_build_object(
    'lead_id',t.lead_id,
    'participants',ARRAY(SELECT agent_id FROM task_parties WHERE workspace_id=$1 AND group_id=$2
                         AND task_id=$3 AND participant ORDER BY agent_id),
    'observers',ARRAY(SELECT agent_id FROM task_parties WHERE workspace_id=$1 AND group_id=$2
                      AND task_id=$3 AND NOT participant ORDER BY agent_id),
    'topics',ARRAY(
        SELECT jsonb_build_object('topic_id',topic_id,'round_no',round_no,'converged',converged,
                   'status',status,'plan_rev',plan_rev)
          FROM task_topics WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 ORDER BY topic_id
    ),
    'plans',ARRAY(
        SELECT d.document || jsonb_build_object('status',h.status,'agreed_by',ARRAY(
            SELECT owner_id FROM agreements a WHERE a.workspace_id=$1 AND a.group_id=$2 AND a.task_id=$3
              AND h.status<>'draft' AND a.topic_id=h.topic_id AND a.plan_rev=h.plan_rev ORDER BY owner_id
        ))
          FROM task_topics h JOIN task_plan_documents d USING (workspace_id,group_id,task_id,topic_id,plan_rev)
         WHERE h.workspace_id=$1 AND h.group_id=$2 AND h.task_id=$3 ORDER BY h.topic_id
    ),
    'items',ARRAY(
        SELECT jsonb_build_object('item_id',i.item_id,'brief',i.brief,'topic_id',i.topic_id,'plan_rev',i.plan_rev,
                   'item_version',i.item_version,'assignment_epoch',i.assignment_epoch,'state',i.state,
                   'assignee_id',i.assignee_id,'eligible',i.eligible,'reviewers',i.reviewers,
                   'depends_on',i.depends_on,'plans_ready',i.plans_ready,'dependencies_met',i.dependencies_visible,
                   'pause_reason',CASE WHEN i.suspended_at IS NOT NULL THEN coalesce(i.pause_reason,'membership_revoked') END,
                   'result_id',r.packet_id,
                   'handoff_id',CASE WHEN i.result_id IS NULL OR r.packet_id IS NOT NULL THEN p.packet_id END)
          FROM task_work_for_reader i
          LEFT JOIN readable_task_packets r ON r.workspace_id=$1 AND r.group_id=$2 AND r.task_id=$3
            AND r.agent_id=$4 AND r.membership_epoch=$5 AND r.packet_id=i.result_id
          LEFT JOIN readable_task_packets p ON p.workspace_id=$1 AND p.group_id=$2 AND p.task_id=$3
            AND p.agent_id=$4 AND p.membership_epoch=$5 AND p.packet_id=i.pending_id
         WHERE i.workspace_id=$1 AND i.group_id=$2 AND i.task_id=$3
           AND i.agent_id=$4 AND i.membership_epoch=$5 ORDER BY i.item_id
    )
) END FROM me JOIN tasks t USING (workspace_id,group_id,task_id)
