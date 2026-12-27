-- Synthetic, disposable identities. Never provisioned by the persistent migrator.
INSERT INTO people VALUES ('lab','user-a'), ('lab','user-b'), ('lab','user-c'), ('other','user-b');
INSERT INTO agents VALUES
    ('lab','route-a','user-a'), ('lab','cache-b','user-b'), ('lab','review-c','user-c'),
    ('other','cache-b','user-b');
INSERT INTO collaboration_groups VALUES ('lab','pd-routing'), ('lab','isolated-lab'), ('other','pd-routing');
INSERT INTO group_members (workspace_id,group_id,owner_id,owner_epoch,role) VALUES
    ('lab','pd-routing','user-a',1,'owner'), ('lab','pd-routing','user-b',1,'member'),
    ('lab','pd-routing','user-c',1,'member'), ('lab','isolated-lab','user-a',1,'owner'),
    ('other','pd-routing','user-b',1,'owner');

INSERT INTO group_agents (workspace_id, group_id, agent_id, membership_epoch, owner_id) VALUES
    ('lab', 'pd-routing', 'route-a', 1, 'user-a'),
    ('lab', 'pd-routing', 'cache-b', 1, 'user-b'),
    ('lab', 'pd-routing', 'review-c', 1, 'user-c'),
    ('lab', 'isolated-lab', 'route-a', 1, 'user-a'),
    ('other', 'pd-routing', 'cache-b', 1, 'user-b');

-- The reviewer sees task status only. Discussion and execution grants are independent.
INSERT INTO task_agents (workspace_id, group_id, task_id, agent_id, membership_epoch, can_claim, agreed_plan_rev, mail_grant_id)
    VALUES ('lab', 'pd-routing', 't-42', 'route-a', 1, true, 'plan-4', gen_random_uuid()),
           ('lab', 'pd-routing', 't-42', 'cache-b', 1, true, 'plan-4', gen_random_uuid()),
           ('lab', 'pd-routing', 't-42', 'review-c', 1, false, NULL, NULL);
INSERT INTO items (workspace_id, group_id, task_id, item_id, plan_rev)
    VALUES ('lab', 'pd-routing', 't-42', 'item-1', 'plan-4');

INSERT INTO source_catalog (workspace_id,group_id,source_id,owner_id,mode,granted_agents)
VALUES ('lab','pd-routing','git-methods','user-a','snapshot',ARRAY['route-a','cache-b','review-c']),
       ('lab','pd-routing','svc-results','user-b','summary',ARRAY['route-a','cache-b']);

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

-- Separate people and bindings. No new token, login, group or agent is
-- attached to the original user-a/b/c. Nothing is open by default.
INSERT INTO people (workspace_id,owner_id) VALUES
    ('lab','support-admin'), ('lab','support-expert'), ('lab','fde-d'), ('lab','fde-e'),
    ('lab','case-owner');
INSERT INTO agents (workspace_id,agent_id,owner_id) VALUES
    ('lab','support-admin','support-admin'), ('lab','support-expert','support-expert'),
    ('lab','fde-d','fde-d'), ('lab','fde-e','fde-e'), ('lab','case-owner','case-owner');
INSERT INTO collaboration_groups (workspace_id,group_id)
    VALUES ('lab','fde-support'), ('lab','triage-core');
INSERT INTO support_groups VALUES ('lab','fde-support');
INSERT INTO group_members (workspace_id,group_id,owner_id,owner_epoch,role) VALUES
    ('lab','fde-support','support-admin',1,'owner'), ('lab','fde-support','support-expert',1,'member'),
    ('lab','fde-support','fde-d',1,'member'), ('lab','fde-support','fde-e',1,'member'),
    ('lab','triage-core','case-owner',1,'owner');
INSERT INTO group_agents (workspace_id,group_id,agent_id,membership_epoch,owner_id)
    SELECT workspace_id,group_id,owner_id,1,owner_id FROM group_members
     WHERE workspace_id='lab' AND group_id IN ('fde-support','triage-core');
INSERT INTO source_catalog (workspace_id,group_id,source_id,owner_id,mode,granted_agents)
    VALUES ('lab','triage-core','triage-internal','case-owner','snapshot',ARRAY['case-owner']);
INSERT INTO triage_publishers
    (workspace_id,group_id,origin_group_id,source_id,agent_id,membership_epoch)
    VALUES ('lab','fde-support','triage-core','triage-internal','case-owner',1);
