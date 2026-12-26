-- The seed's lock_only policy still prohibits every UPDATE on task_agents.
-- A task can issue a grant once, only for an exact binding frozen at creation.
-- In particular it cannot provision an agreement or turn an observer into an
-- executor. New execution decisions use per-topic, per-owner agreements.
GRANT SELECT, INSERT (workspace_id,group_id,task_id,lead_id,lead_epoch,participant_views,observer_views),
      UPDATE (updated_at) ON tasks TO ant_proxy;
GRANT INSERT (workspace_id,group_id,task_id,agent_id,membership_epoch,can_claim,mail_grant_id,task_grant_id)
      ON task_agents TO ant_proxy;
CREATE POLICY create_task_party ON task_agents FOR INSERT TO ant_proxy WITH CHECK (
    agreed_plan_rev IS NULL AND EXISTS (
        SELECT FROM tasks t JOIN current_bindings b USING (workspace_id,group_id)
         WHERE (t.workspace_id,t.group_id,t.task_id)=(task_agents.workspace_id,task_agents.group_id,task_agents.task_id)
           AND (b.agent_id,b.membership_epoch)=(task_agents.agent_id,task_agents.membership_epoch)
           AND ((b.view_id=ANY(t.participant_views) AND task_agents.can_claim
                AND task_agents.mail_grant_id=task_agents.task_grant_id)
             OR (b.view_id=ANY(t.observer_views) AND NOT task_agents.can_claim
                AND task_agents.mail_grant_id IS NULL AND task_agents.task_grant_id IS NULL))
    )
);
GRANT EXECUTE ON FUNCTION task_pins_visible(task_packets) TO ant_proxy;
GRANT SELECT ON task_parties,readable_task_packets,task_work,task_work_for_reader,task_cards,task_plan_documents,
                task_consultation_phase,revealed_task_opinions TO ant_proxy;
GRANT SELECT,INSERT ON task_handshakes,task_packets,task_rounds,agreements,task_dependencies,
                       task_results,task_result_reviews,task_critiques TO ant_proxy;
GRANT SELECT,INSERT,UPDATE (constraints,difference) ON task_acknowledgments TO ant_proxy;
GRANT SELECT,INSERT,UPDATE (round_no,converged,plan_rev,status) ON task_topics TO ant_proxy;
GRANT SELECT,INSERT,UPDATE (last_round,resolved) ON task_objections TO ant_proxy;
GRANT SELECT,INSERT (workspace_id,group_id,task_id,topic_id,plan_rev,previous_rev,author,author_epoch,
                     round_no,body,digest,legacy_md5,criteria,responsible,reviewers,deputies)
      ON plan_revisions TO ant_proxy;
GRANT INSERT (workspace_id,group_id,task_id,item_id,topic_id,plan_rev,brief,candidates),
      UPDATE (plan_rev,pause_reason,plan_hold,pending_id,result_id,accepted) ON items TO ant_proxy;
GRANT SELECT,INSERT,UPDATE (reviewer,decision) ON task_reassignments TO ant_proxy;
GRANT INSERT ON task_opinions TO ant_proxy;
GRANT SELECT,INSERT,UPDATE (decision) ON task_consultations TO ant_proxy;

-- The G0 fixture really has the pre-provisioned plan-4 grant. Do not
-- manufacture a human confirmation, a handshake or any extra work items.
INSERT INTO tasks (workspace_id,group_id,task_id,lead_id,lead_epoch,participant_views,observer_views)
    SELECT 'lab','pd-routing','t-42','route-a',1,
           array_agg(view_id) FILTER (WHERE agent_id IN ('route-a','cache-b')),
           array_agg(view_id) FILTER (WHERE agent_id='review-c')
      FROM current_bindings WHERE workspace_id='lab' AND group_id='pd-routing';
UPDATE task_agents SET task_grant_id=mail_grant_id
 WHERE workspace_id='lab' AND group_id='pd-routing' AND task_id='t-42';
INSERT INTO task_topics (workspace_id,group_id,task_id,topic_id) VALUES ('lab','pd-routing','t-42','window');
INSERT INTO plan_revisions
    (workspace_id,group_id,task_id,topic_id,plan_rev,author,author_epoch,round_no,body,digest,
     criteria,responsible,reviewers,deputies,provisioned)
    SELECT 'lab','pd-routing','t-42','window','plan-4','route-a',1,0,body,
           encode(sha256(convert_to(body,'UTF8')),'hex'),
           '{"metric":"命中率","baseline":"原始报告","verify":"对照窗口","success":"请求集合相同","failure":"分母不同","invalid":"缺少原始记录"}',
           ARRAY['route-a','cache-b'],ARRAY['route-a','cache-b'],'{}',true
      FROM (VALUES ('对齐统计窗口和请求集合后才能比较')) AS seed(body);
UPDATE task_topics SET plan_rev='plan-4',status='agreed'
 WHERE workspace_id='lab' AND group_id='pd-routing' AND task_id='t-42';
UPDATE items SET topic_id='window',brief='核对统计窗口与请求集合'
 WHERE workspace_id='lab' AND group_id='pd-routing' AND task_id='t-42' AND item_id='item-1';
