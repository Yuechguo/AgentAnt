-- Local-only starter group. No proofs, passwords, owner logins or bearer tokens.
-- Run exactly once, so a restart cannot undo a removal or a disabled binding.
INSERT INTO people (workspace_id,owner_id) VALUES
    ('local','owner-fde'), ('local','owner-teams-agent');
INSERT INTO agents (workspace_id,agent_id,owner_id) VALUES
    ('local','fde','owner-fde'), ('local','teams-agent','owner-teams-agent');
INSERT INTO collaboration_groups (workspace_id,group_id) VALUES ('local','fde-demo');
INSERT INTO group_members (workspace_id,group_id,owner_id,owner_epoch,role) VALUES
    ('local','fde-demo','owner-fde',1,'owner'),
    ('local','fde-demo','owner-teams-agent',1,'member');
INSERT INTO group_agents (workspace_id,group_id,agent_id,membership_epoch,owner_id) VALUES
    ('local','fde-demo','fde',1,'owner-fde'),
    ('local','fde-demo','teams-agent',1,'owner-teams-agent');
