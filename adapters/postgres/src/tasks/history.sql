-- Never expose a document, review or even the ID of a consultation without
-- rechecking every pinned evidence dependency for this reader.
WITH materials AS MATERIALIZED (
    SELECT packet_id,refs FROM readable_task_packets WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3
      AND agent_id=$4 AND membership_epoch=$5
)
SELECT jsonb_build_object(
    'handshakes',ARRAY(
        SELECT profile || jsonb_build_object('agent_id',agent_id) FROM task_handshakes
         WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 ORDER BY agent_id
    ),
    'acknowledgments',ARRAY(
        SELECT jsonb_build_object('agent_id',agent_id,'peer',peer,'difference',difference,'constraints',constraints)
          FROM task_acknowledgments WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 ORDER BY agent_id,peer
    ),
    'rounds',ARRAY(
        SELECT jsonb_build_object('topic_id',topic_id,'round_no',round_no,'agent_id',agent_id,'proposal',proposal,
                   'evidence',refs,'objection',objection,'restart',restart)
          FROM task_rounds JOIN materials USING (packet_id)
         WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 ORDER BY topic_id,round_no
    ),
    'objections',ARRAY(
        SELECT jsonb_build_object('topic_id',o.topic_id,'objection_id',o.objection_id,'raised_by',o.raised_by,
                   'resolved',o.resolved,'last_round',o.last_round)
          FROM task_objections o JOIN task_rounds r USING (workspace_id,group_id,task_id,topic_id)
          JOIN materials m ON m.packet_id=r.packet_id
         WHERE o.workspace_id=$1 AND o.group_id=$2 AND o.task_id=$3 AND r.round_no=o.last_round
         ORDER BY o.topic_id,o.objection_id
    ),
    'plan_history',ARRAY(
        SELECT document FROM task_plan_documents WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3
         ORDER BY topic_id,created_at,plan_rev
    ),
    'results',ARRAY(
        SELECT jsonb_build_object('result_id',r.result_id,'item_id',r.item_id,'agent_id',r.agent_id,
                   'executor_id',r.executor_id,'item_version',r.item_version,'assignment_epoch',r.assignment_epoch,
                   'original_version',r.original_version,'plan_rev',r.plan_rev,'finding',r.finding,
                   'conditions',r.conditions,'evidence',m.refs,'review',
                   CASE WHEN v.agent_id IS NOT NULL THEN jsonb_build_object('agent_id',v.agent_id,
                        'accept',v.accept,'reason',v.reason,'verification',v.verification,
                        'skip_reason',v.skip_reason,'review_mode','ordinary') END)
          FROM task_results r JOIN materials m ON m.packet_id=r.result_id
          LEFT JOIN task_result_reviews v USING (workspace_id,group_id,task_id,result_id)
         WHERE r.workspace_id=$1 AND r.group_id=$2 AND r.task_id=$3 ORDER BY r.submitted_at,r.result_id
    ),
    'handoffs',ARRAY(
        SELECT jsonb_build_object('handoff_id',h.request_id,'item_id',h.item_id,'agent_id',h.agent_id,
                   'item_version',h.item_version,'assignment_epoch',h.assignment_epoch,'previous_agent',h.previous_agent,
                   'pause_reason',h.pause_reason,'reason',h.reason,'checked_work',h.checked_work,'external_ids',h.external_ids,
                   'outcome',h.outcome,'evidence',m.refs,'reviewer',h.reviewer,'decision',h.decision)
          FROM task_reassignments h JOIN materials m ON m.packet_id=h.request_id
         WHERE h.workspace_id=$1 AND h.group_id=$2 AND h.task_id=$3
           AND (h.result_id IS NULL OR EXISTS (SELECT FROM materials WHERE packet_id=h.result_id))
         ORDER BY h.item_id,h.item_version
    ),
    'consultations',ARRAY(
        SELECT consultation_id FROM task_consultation_phase c JOIN materials USING (packet_id)
         WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 AND ($4=ANY(c.reviewers) OR c.agent_id=$4)
         ORDER BY consultation_id
    )
)
