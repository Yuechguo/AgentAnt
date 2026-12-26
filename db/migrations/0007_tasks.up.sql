-- A task freezes the exact bindings selected at creation. A new epoch, or
-- even a new discussion grant in the same epoch, cannot inherit its history.
CREATE TABLE tasks (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL,
    lead_id text NOT NULL, lead_epoch bigint NOT NULL,
    participant_views uuid[] NOT NULL CHECK (cardinality(participant_views) BETWEEN 2 AND 16),
    observer_views uuid[] NOT NULL CHECK (cardinality(observer_views) <= 16),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (workspace_id,group_id,task_id),
    FOREIGN KEY (workspace_id,group_id,lead_id,lead_epoch) REFERENCES group_agents,
    CHECK (NOT participant_views && observer_views)
);
ALTER TABLE task_agents ADD COLUMN task_grant_id uuid;
CREATE INDEX task_discovery ON task_agents (workspace_id,group_id,agent_id,membership_epoch,task_id);
CREATE VIEW task_parties WITH (security_invoker=true) AS
    SELECT a.workspace_id,a.group_id,a.task_id,a.agent_id,a.membership_epoch,b.owner_id,
           a.can_claim,a.agreed_plan_rev,a.mail_grant_id, a.task_grant_id IS NOT NULL AS participant
      FROM task_agents a JOIN tasks t USING (workspace_id,group_id,task_id)
      JOIN current_bindings b USING (workspace_id,group_id,agent_id,membership_epoch)
     WHERE (b.view_id=ANY(t.participant_views) AND a.mail_grant_id=a.task_grant_id)
        OR (b.view_id=ANY(t.observer_views) AND a.task_grant_id IS NULL AND a.mail_grant_id IS NULL);

CREATE TABLE task_handshakes (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL,
    agent_id text NOT NULL, membership_epoch bigint NOT NULL,
    profile jsonb NOT NULL CHECK (jsonb_typeof(profile)='object'),
    PRIMARY KEY (workspace_id,group_id,task_id,agent_id),
    FOREIGN KEY (workspace_id,group_id,task_id) REFERENCES tasks,
    FOREIGN KEY (workspace_id,group_id,task_id,agent_id,membership_epoch) REFERENCES task_agents
);
CREATE TABLE task_acknowledgments (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL,
    agent_id text NOT NULL, peer text NOT NULL,
    difference text NOT NULL CHECK (difference IN ('pending','resolved','incomparable')),
    constraints text NOT NULL,
    PRIMARY KEY (workspace_id,group_id,task_id,agent_id,peer),
    FOREIGN KEY (workspace_id,group_id,task_id,agent_id) REFERENCES task_handshakes,
    FOREIGN KEY (workspace_id,group_id,task_id,peer) REFERENCES task_handshakes,
    CHECK (agent_id <> peer)
);

-- Packet ACLs include the binding and publication run, not just a reusable
-- asset name. No content or reference list is put in the audit or outbox.
CREATE TABLE task_packets (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL,
    packet_id uuid NOT NULL, agent_id text NOT NULL, membership_epoch bigint NOT NULL,
    refs jsonb NOT NULL, pins jsonb NOT NULL,
    PRIMARY KEY (workspace_id,group_id,task_id,packet_id,agent_id,membership_epoch),
    FOREIGN KEY (workspace_id,group_id,task_id) REFERENCES tasks,
    FOREIGN KEY (workspace_id,group_id,task_id,agent_id,membership_epoch) REFERENCES task_agents,
    CHECK (jsonb_array_length(refs)=jsonb_array_length(pins) AND jsonb_array_length(refs)<=16)
);
-- The shared exact-pin projection (0013) also covers approved library
-- versions. Resolve it at use time; an incomplete upgrade must fail closed.
CREATE FUNCTION task_pins_visible(p task_packets) RETURNS boolean
    LANGUAGE plpgsql STABLE SET search_path=pg_catalog,public AS $$
BEGIN
    IF jsonb_array_length(p.pins)=0 THEN RETURN true; END IF;
    RETURN NOT EXISTS (
        SELECT FROM jsonb_to_recordset(p.pins) r(source_id text,asset_id text,version text,binding_id uuid,run_id uuid)
         WHERE NOT EXISTS (
            SELECT FROM visible_assets v WHERE v.workspace_id=p.workspace_id AND v.group_id=p.group_id
              AND v.agent_id=p.agent_id AND v.membership_epoch=p.membership_epoch
              AND (v.task_id IS NULL OR v.task_id=p.task_id)
              AND (v.source_id,v.asset_id,v.version)=(r.source_id,r.asset_id,r.version)
              AND (v.binding_id,v.run_id)=(r.binding_id,r.run_id)
         )
    );
END $$;
REVOKE EXECUTE ON FUNCTION task_pins_visible(task_packets) FROM PUBLIC;
CREATE VIEW readable_task_packets WITH (security_invoker=true) AS
    SELECT p.workspace_id,p.group_id,p.task_id,p.packet_id,p.agent_id,p.membership_epoch,p.refs
      FROM task_packets p JOIN task_parties a USING (workspace_id,group_id,task_id,agent_id,membership_epoch)
     WHERE a.participant AND task_pins_visible(p);

CREATE TABLE task_topics (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL, topic_id text NOT NULL,
    round_no integer NOT NULL DEFAULT 0, converged boolean NOT NULL DEFAULT false,
    plan_rev text, status text NOT NULL DEFAULT 'draft' CHECK (status IN ('draft','pending','agreed')),
    PRIMARY KEY (workspace_id,group_id,task_id,topic_id),
    FOREIGN KEY (workspace_id,group_id,task_id) REFERENCES tasks,
    CHECK (status='draft' OR plan_rev IS NOT NULL)
);
CREATE TABLE task_rounds (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL, topic_id text NOT NULL,
    round_no integer NOT NULL, agent_id text NOT NULL, membership_epoch bigint NOT NULL,
    proposal text NOT NULL, packet_id uuid NOT NULL, objection jsonb, restart boolean NOT NULL,
    PRIMARY KEY (workspace_id,group_id,task_id,topic_id,round_no),
    FOREIGN KEY (workspace_id,group_id,task_id,topic_id) REFERENCES task_topics,
    FOREIGN KEY (workspace_id,group_id,task_id,agent_id,membership_epoch) REFERENCES task_agents,
    FOREIGN KEY (workspace_id,group_id,task_id,packet_id,agent_id,membership_epoch) REFERENCES task_packets
);
CREATE TABLE task_objections (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL, topic_id text NOT NULL,
    objection_id text NOT NULL, raised_by text NOT NULL, last_round integer NOT NULL, resolved boolean NOT NULL,
    PRIMARY KEY (workspace_id,group_id,task_id,topic_id,objection_id),
    FOREIGN KEY (workspace_id,group_id,task_id,topic_id,last_round) REFERENCES task_rounds
);
CREATE TABLE plan_revisions (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL, topic_id text NOT NULL,
    plan_rev text NOT NULL, previous_rev text, author text NOT NULL, author_epoch bigint NOT NULL,
    round_no integer NOT NULL, body text NOT NULL, digest text NOT NULL, legacy_md5 text,
    criteria jsonb NOT NULL, responsible text[] NOT NULL, reviewers text[] NOT NULL, deputies text[] NOT NULL,
    provisioned boolean NOT NULL DEFAULT false, created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (workspace_id,group_id,task_id,topic_id,plan_rev),
    UNIQUE (workspace_id,group_id,task_id,topic_id,plan_rev,digest),
    FOREIGN KEY (workspace_id,group_id,task_id,topic_id) REFERENCES task_topics,
    FOREIGN KEY (workspace_id,group_id,task_id,topic_id,previous_rev) REFERENCES plan_revisions,
    FOREIGN KEY (workspace_id,group_id,task_id,author,author_epoch) REFERENCES task_agents,
    CHECK (digest=encode(sha256(convert_to(body,'UTF8')),'hex')),
    CHECK (legacy_md5 IS NULL OR legacy_md5 ~ '^[0-9a-fA-F]{32}$')
);
ALTER TABLE task_topics ADD CONSTRAINT current_revision
    FOREIGN KEY (workspace_id,group_id,task_id,topic_id,plan_rev) REFERENCES plan_revisions;
CREATE TABLE agreements (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL, topic_id text NOT NULL,
    plan_rev text NOT NULL, digest text NOT NULL, owner_id text NOT NULL,
    agent_id text NOT NULL, membership_epoch bigint NOT NULL,
    confirmed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (workspace_id,group_id,task_id,topic_id,plan_rev,owner_id),
    FOREIGN KEY (workspace_id,group_id,task_id,topic_id,plan_rev,digest) REFERENCES plan_revisions
        (workspace_id,group_id,task_id,topic_id,plan_rev,digest),
    FOREIGN KEY (workspace_id,group_id,task_id,agent_id,membership_epoch) REFERENCES task_agents,
    FOREIGN KEY (workspace_id,agent_id,owner_id) REFERENCES agents (workspace_id,agent_id,owner_id)
);

-- Keep the old atomic claim and membership fence as the sole writers of
-- those transitions. Derive the public state from their existing columns.
ALTER TABLE items
    ADD COLUMN topic_id text,
    ADD COLUMN brief text,
    ADD COLUMN candidates text[],
    ADD COLUMN pause_reason text,
    ADD COLUMN plan_hold boolean NOT NULL DEFAULT false,
    ADD COLUMN pending_id uuid,
    ADD COLUMN result_id uuid,
    ADD COLUMN accepted boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT item_plan FOREIGN KEY (workspace_id,group_id,task_id,topic_id,plan_rev) REFERENCES plan_revisions,
    ADD CONSTRAINT pending_suspended CHECK (pending_id IS NULL OR suspended_at IS NOT NULL),
    ADD CONSTRAINT finished_result CHECK (NOT accepted OR (result_id IS NOT NULL AND assignee_id IS NULL));
CREATE INDEX task_assignments ON items (workspace_id,group_id,assignee_id,assignee_epoch) WHERE NOT accepted;
-- Insert once with the work item. Ancestors are materialized as well so a
-- reopened topic fences every dependent, including across completed items.
CREATE TABLE task_dependencies (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL,
    item_id text NOT NULL, requires_id text NOT NULL, direct boolean NOT NULL,
    PRIMARY KEY (workspace_id,group_id,task_id,item_id,requires_id),
    FOREIGN KEY (workspace_id,group_id,task_id,item_id) REFERENCES items,
    FOREIGN KEY (workspace_id,group_id,task_id,requires_id) REFERENCES items,
    CHECK (item_id <> requires_id)
);
CREATE VIEW task_work WITH (security_invoker=true) AS
    SELECT i.*,t.lead_id,p.reviewers,p.deputies,p.provisioned,
           ARRAY(SELECT a.agent_id FROM task_parties a
                  WHERE (a.workspace_id,a.group_id,a.task_id)=(i.workspace_id,i.group_id,i.task_id)
                    AND a.participant AND a.can_claim AND a.agent_id=ANY(p.responsible)
                    AND (i.candidates IS NULL OR a.agent_id=ANY(i.candidates)) ORDER BY a.agent_id) AS eligible,
           h.status='agreed' AND h.plan_rev=i.plan_rev AND d.plans_ready AS plans_ready,
           d.dependencies_met,d.depends_on,
           CASE WHEN i.accepted THEN 'accepted'
                WHEN i.pending_id IS NOT NULL THEN 'reassignment_pending'
                WHEN i.suspended_at IS NOT NULL THEN 'suspended'
                WHEN i.result_id IS NOT NULL THEN 'submitted'
                WHEN i.assignee_id IS NOT NULL THEN 'claimed' ELSE 'available' END AS state
      FROM items i JOIN tasks t USING (workspace_id,group_id,task_id)
      JOIN plan_revisions p USING (workspace_id,group_id,task_id,topic_id,plan_rev)
      JOIN task_topics h USING (workspace_id,group_id,task_id,topic_id)
      CROSS JOIN LATERAL (
        SELECT coalesce(bool_and(k.status='agreed'),true) AS plans_ready,
               coalesce(bool_and(j.accepted),true) AS dependencies_met,
               coalesce(array_agg(j.item_id ORDER BY j.item_id) FILTER (WHERE e.direct),'{}') AS depends_on
          FROM task_dependencies e JOIN items j ON (j.workspace_id,j.group_id,j.task_id,j.item_id)
                                                =(e.workspace_id,e.group_id,e.task_id,e.requires_id)
          JOIN task_topics k ON (k.workspace_id,k.group_id,k.task_id,k.topic_id)
                              =(j.workspace_id,j.group_id,j.task_id,j.topic_id)
         WHERE (e.workspace_id,e.group_id,e.task_id,e.item_id)=(i.workspace_id,i.group_id,i.task_id,i.item_id)
      ) d;
CREATE VIEW task_work_for_reader WITH (security_invoker=true) AS
    SELECT w.*,m.agent_id,m.membership_epoch,m.owner_id,m.can_claim,m.agreed_plan_rev,
           w.dependencies_met AND NOT EXISTS (
               SELECT FROM task_dependencies d JOIN items i ON (i.workspace_id,i.group_id,i.task_id,i.item_id)
                       =(d.workspace_id,d.group_id,d.task_id,d.requires_id)
                WHERE (d.workspace_id,d.group_id,d.task_id,d.item_id)=(w.workspace_id,w.group_id,w.task_id,w.item_id)
                  AND NOT EXISTS (SELECT FROM readable_task_packets r WHERE r.workspace_id=w.workspace_id
                    AND r.group_id=w.group_id AND r.task_id=w.task_id AND r.packet_id=i.result_id
                    AND r.agent_id=m.agent_id AND r.membership_epoch=m.membership_epoch)
           ) AS dependencies_visible
      FROM task_work w JOIN task_parties m USING (workspace_id,group_id,task_id)
     WHERE m.participant;
CREATE VIEW task_cards WITH (security_invoker=true) AS
    SELECT m.workspace_id,m.group_id,m.task_id,m.agent_id,m.membership_epoch,m.participant,
           jsonb_build_object('task_id',m.task_id,'role',CASE WHEN m.participant THEN 'participant' ELSE 'observer' END,
               'updated_at',floor(extract(epoch FROM t.updated_at))::bigint,
               'status',CASE WHEN s.paused THEN 'paused' WHEN s.complete THEN 'completed'
                             WHEN s.started THEN 'active' ELSE 'planning' END)
           || CASE WHEN m.participant THEN jsonb_build_object('my_items',s.my_items) ELSE '{}' END AS card
      FROM task_parties m JOIN tasks t USING (workspace_id,group_id,task_id)
      CROSS JOIN LATERAL (
        SELECT bool_or(i.suspended_at IS NOT NULL) AS paused, bool_and(i.accepted) AS complete,
               count(*)>0 AS started,coalesce(array_agg(i.item_id ORDER BY i.item_id) FILTER (
                   WHERE i.assignee_id=m.agent_id AND i.assignee_epoch=m.membership_epoch
                     AND i.suspended_at IS NULL AND NOT i.accepted),'{}') AS my_items
          FROM items i WHERE (i.workspace_id,i.group_id,i.task_id)=(m.workspace_id,m.group_id,m.task_id)
      ) s;
CREATE VIEW task_plan_documents WITH (security_invoker=true) AS
    SELECT workspace_id,group_id,task_id,topic_id,plan_rev,created_at,
           jsonb_build_object('topic_id',topic_id,'plan_rev',plan_rev,'previous_rev',previous_rev,
               'body',body,'digest',digest,'legacy_md5',legacy_md5,'criteria',criteria,
               'responsible',responsible,'reviewers',reviewers,'deputies',deputies,
               'author',author,'provisioned',provisioned,'round_no',round_no) AS document
      FROM plan_revisions;
CREATE TABLE task_results (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL, item_id text NOT NULL,
    result_id uuid NOT NULL, plan_rev text NOT NULL, item_version bigint NOT NULL, assignment_epoch bigint NOT NULL,
    agent_id text NOT NULL, membership_epoch bigint NOT NULL, executor_id text NOT NULL,
    original_version text NOT NULL, finding text NOT NULL, conditions text NOT NULL,
    submitted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (workspace_id,group_id,task_id,result_id),
    UNIQUE (workspace_id,group_id,task_id,item_id,result_id),
    FOREIGN KEY (workspace_id,group_id,task_id,item_id) REFERENCES items,
    FOREIGN KEY (workspace_id,group_id,task_id,result_id,agent_id,membership_epoch) REFERENCES task_packets
);
CREATE TABLE task_result_reviews (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL, result_id uuid NOT NULL,
    agent_id text NOT NULL, membership_epoch bigint NOT NULL, accept boolean NOT NULL,
    verification text NOT NULL CHECK (verification IN ('referenced','inspected','reproduced')),
    reason text NOT NULL, skip_reason text, reviewed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (workspace_id,group_id,task_id,result_id),
    FOREIGN KEY (workspace_id,group_id,task_id,result_id) REFERENCES task_results,
    FOREIGN KEY (workspace_id,group_id,task_id,agent_id,membership_epoch) REFERENCES task_agents,
    CHECK (NOT accept OR (verification <> 'referenced' AND skip_reason IS NOT NULL))
);
CREATE TABLE task_reassignments (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL, item_id text NOT NULL,
    request_id uuid NOT NULL, item_version bigint NOT NULL, assignment_epoch bigint NOT NULL,
    agent_id text NOT NULL, membership_epoch bigint NOT NULL, previous_agent text,
    pause_reason text NOT NULL, reason text NOT NULL, checked_work text NOT NULL, external_ids text[] NOT NULL,
    outcome text NOT NULL CHECK (outcome IN ('unknown','safe_to_resume','completed')),
    result_id uuid, reviewer text, decision text,
    PRIMARY KEY (workspace_id,group_id,task_id,item_id,request_id),
    FOREIGN KEY (workspace_id,group_id,task_id,item_id) REFERENCES items,
    FOREIGN KEY (workspace_id,group_id,task_id,request_id,agent_id,membership_epoch) REFERENCES task_packets,
    FOREIGN KEY (workspace_id,group_id,task_id,item_id,result_id) REFERENCES task_results
        (workspace_id,group_id,task_id,item_id,result_id)
);
ALTER TABLE items
    ADD CONSTRAINT item_result FOREIGN KEY (workspace_id,group_id,task_id,item_id,result_id)
        REFERENCES task_results (workspace_id,group_id,task_id,item_id,result_id),
    ADD CONSTRAINT item_handoff FOREIGN KEY (workspace_id,group_id,task_id,item_id,pending_id)
        REFERENCES task_reassignments;

-- The application may insert a sealed opinion but may not SELECT the base
-- table. Only these two security-barrier views can reveal anything; the
-- first exposes the phase, never a count, author list or previews.
CREATE TABLE task_consultations (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL,
    consultation_id text NOT NULL, agent_id text NOT NULL, membership_epoch bigint NOT NULL,
    packet_id uuid NOT NULL, question text NOT NULL, criteria text NOT NULL, reviewers text[] NOT NULL,
    deadline timestamptz NOT NULL, decision text,
    PRIMARY KEY (workspace_id,group_id,task_id,consultation_id),
    FOREIGN KEY (workspace_id,group_id,task_id,packet_id,agent_id,membership_epoch) REFERENCES task_packets,
    CHECK (cardinality(reviewers) BETWEEN 2 AND 16)
);
CREATE TABLE task_opinions (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL, consultation_id text NOT NULL,
    agent_id text NOT NULL, membership_epoch bigint NOT NULL, opinion jsonb NOT NULL,
    PRIMARY KEY (workspace_id,group_id,task_id,consultation_id,agent_id),
    FOREIGN KEY (workspace_id,group_id,task_id,consultation_id) REFERENCES task_consultations,
    FOREIGN KEY (workspace_id,group_id,task_id,agent_id,membership_epoch) REFERENCES task_agents
);
CREATE VIEW task_consultation_phase WITH (security_barrier=true) AS
    SELECT c.*, (c.deadline<=statement_timestamp() OR NOT EXISTS (
        SELECT FROM unnest(c.reviewers) r WHERE NOT EXISTS (
            SELECT FROM task_opinions o WHERE (o.workspace_id,o.group_id,o.task_id,o.consultation_id)
                                            =(c.workspace_id,c.group_id,c.task_id,c.consultation_id)
              AND o.agent_id=r
        ))) AS revealed
      FROM task_consultations c;
CREATE VIEW revealed_task_opinions WITH (security_barrier=true) AS
    SELECT o.* FROM task_opinions o
      JOIN task_consultation_phase c USING (workspace_id,group_id,task_id,consultation_id)
     WHERE c.revealed;
CREATE TABLE task_critiques (
    workspace_id text NOT NULL, group_id text NOT NULL, task_id text NOT NULL, consultation_id text NOT NULL,
    agent_id text NOT NULL, membership_epoch bigint NOT NULL, target text NOT NULL, critique text NOT NULL,
    PRIMARY KEY (workspace_id,group_id,task_id,consultation_id,agent_id,target),
    FOREIGN KEY (workspace_id,group_id,task_id,consultation_id,target) REFERENCES task_opinions,
    FOREIGN KEY (workspace_id,group_id,task_id,agent_id,membership_epoch) REFERENCES task_agents,
    CHECK (target <> agent_id)
);
