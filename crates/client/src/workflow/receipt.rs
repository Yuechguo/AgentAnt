//! A successful HTTP status alone cannot confirm a business operation.
//! Match the result to the requested action, including any echoed target.

use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{Change, has_secret, valid_id};

impl Change<'_> {
    pub(super) fn accepts(self, input: Option<&Value>, r: &Value) -> bool {
        use Change::*;
        if !r.is_object() || has_secret(r) || r.get("body").is_some() {
            return false;
        }
        let input = input.unwrap_or(&Value::Null);
        let status = r["status"].as_str().unwrap_or_default();
        let uuid = |k: &str| r[k].as_str().is_some_and(|id| Uuid::parse_str(id).is_ok());
        let same = |k: &str| r[k].as_str().is_some_and(valid_id) && r[k] == input[k];
        let next_revision = || {
            input["revision"]
                .as_u64()
                .and_then(|n| n.checked_add(1))
                .is_some_and(|n| r["revision"] == n)
        };
        let fenced =
            r["item_version"].as_u64().is_some_and(|v| v > 0) && r["assignment_epoch"].is_u64();
        match self {
            Receipt(id) => {
                r["delivery_id"] == id
                    && uuid("message_id")
                    // A late receipt may return an already-advanced state, never
                    // a different terminal decision or a step behind the request.
                    && matches!(
                        (input["state"].as_str(), r["state"].as_str()),
                        (Some("received"), Some("received" | "read" | "done"))
                            | (Some("read"), Some("read" | "done"))
                            | (Some("done"), Some("done"))
                            | (Some("declined"), Some("declined"))
                    )
            }
            Offset => same("view_id") && r["position"].is_u64(),
            Lease(id) => {
                r["delivery_id"] == id
                    && uuid("operation_id")
                    && r["lease_epoch"].is_u64()
                    && matches!(status, "leased" | "uncertain")
            }
            Process(id) => {
                r["delivery_id"] == id
                    && same("operation_id")
                    && matches!(status, "answered" | "uncertain")
            }
            Stop => status == "notify_only",
            CreateTask => status == "created" && same("task_id"),
            Handshake(_) => status == "introduced",
            HandshakeAck(_) => status == "acknowledged",
            Round(_) => same("topic_id") && r["round_no"].is_u64() && r["converged"].is_boolean(),
            Plan(_) => {
                status == "pending"
                    && same("topic_id")
                    && same("plan_rev")
                    && input["body"].as_str().is_some_and(|body| {
                        r["digest"] == format!("{:x}", Sha256::digest(body.as_bytes()))
                    })
            }
            Agree(_) => {
                same("topic_id") && same("plan_rev") && matches!(status, "pending" | "agreed")
            }
            CreateItem(_) => fenced && same("item_id") && status == "available",
            Release(_, id) => fenced && r["item_id"] == id && status == "available",
            Suspend(_, id) => fenced && r["item_id"] == id && status == "suspended",
            Reassign(_, id) => {
                fenced
                    && r["item_id"] == id
                    && uuid("handoff_id")
                    && status == "reassignment_pending"
            }
            ForceRelease(_, id) => {
                fenced
                    && r["item_id"] == id
                    && same("handoff_id")
                    && matches!(status, "available" | "submitted")
            }
            Result(_) => fenced && same("item_id") && uuid("result_id") && status == "submitted",
            Review(_, id) => {
                fenced
                    && r["result_id"] == id
                    && matches!(status, "accepted" | "claimed" | "suspended")
            }
            Consult(_) => same("consultation_id") && status == "sealed",
            Opinion(_, _) => status == "recorded",
            Critique(_, _) => status == "commented",
            Decide(_, _) => status == "decided",
            Publish(previous) => {
                status == "published"
                    && r["context_id"].as_str().is_some_and(valid_id)
                    && (input["context_id"].is_null() || same("context_id"))
                    && r["version"].as_u64().is_some_and(|version| {
                        previous.map_or(0, |n| n.get()).checked_add(1) == Some(version)
                    })
            }
            RevokeContext(id, version) => {
                r["context_id"] == id && r["version"] == version.get() && status == "revoked"
            }
            RequestContext => uuid("request_id") && status == "requested",
            CancelRequest(id) => r["request_id"] == id && status == "cancelled",
            Grant => {
                uuid("grant_id")
                    && same("context_id")
                    && r["version"] == input["version"]
                    && status == "granted"
            }
            RevokeGrant(id) => r["grant_id"] == id && status == "revoked",
            RegisterSource => same("source_id") && uuid("binding_id"),
            Preview | Sync(_) => uuid("preview_id"),
            Approve(id) => r["source_id"] == id && uuid("run_id"),
            Cancel(_, id) => r["run_id"] == id && r["state"] == "cancelled",
            RevokeSource(id) => r["source_id"] == id && r["state"] == "withdrawn",
            SaveMemory => uuid("id") && r["version"] == 1 && status == "private",
            EditMemory(id, _) => r["id"] == id && r["version"].is_u64() && status == "private",
            Forget(id, _) => r["id"] == id && status == "forgotten",
            Draft => uuid("asset_id") && r["version"].is_string() && status == "draft",
            ReviewAsset => {
                same("asset_id")
                    && same("version")
                    && matches!(
                        (input["action"].as_str(), status),
                        (Some("submit"), "submitted")
                            | (Some("approve"), "approved")
                            | (Some("reject"), "rejected")
                            | (Some("recommend"), "recommended")
                            | (Some("unrecommend"), "unrecommended")
                            | (Some("withdraw"), "withdrawn")
                    )
            }
            Bind(_) => {
                uuid("asset_id")
                    && r["asset_id"] == input["asset"]["asset_id"]
                    && r["version"] == input["asset"]["version"]
                    && matches!(
                        (input["action"].as_str(), status),
                        (Some("bind"), "bound")
                            | (Some("unbind"), "unbound")
                            | (Some("lock"), "locked")
                            | (Some("unlock"), "unlocked")
                    )
            }
            Policy => status == "approved" && uuid("policy_id"),
            RevokePolicy(id) => status == "revoked" && r["policy_id"] == id,
            Expose => status == "opened" && uuid("exposure_id"),
            Close(id) => status == "stopped" && r["exposure_id"] == id,
            AskExpert => uuid("question_id") && status == "pending",
            Answer(id) => r["question_id"] == id && matches!(status, "answered" | "needs_review"),
            Triage => status == "published" && uuid("release_id"),
            WithdrawTriage(id) => status == "withdrawn" && r["release_id"] == id,
            ConfigureModel => status == "configured" && r["version"].is_u64(),
            DeleteTrace(id) => status == "deleted" && r["trace_id"] == id,
            PublishService => uuid("service_id") && status == "published",
            WithdrawService(id) => r["service_id"] == id && status == "withdrawn",
            Heartbeat(id) => r["service_id"] == id && status == "recorded",
            RequestServiceAccess(_) => uuid("request_id") && status == "pending",
            DecideServiceAccess(id) => {
                r["request_id"] == id
                    && matches!(
                        (input["action"].as_str(), status),
                        (Some("approve"), "approved")
                            | (Some("deny"), "denied")
                            | (Some("revoke"), "revoked")
                    )
            }
            StartWorkflow => {
                uuid("run_id")
                    && status == "running"
                    && r["revision"].as_u64().is_some_and(|r| r > 0)
            }
            ControlWorkflow(id) => {
                r["run_id"] == id
                    && r["revision"].is_u64()
                    && matches!(
                        (input["action"].as_str(), status),
                        (Some("pause"), "paused")
                            | (Some("resume"), "running")
                            | (Some("cancel"), "cancelled")
                    )
            }
            DraftWorkflow(id) => {
                r["run_id"] == id
                    && status == "awaiting_approval"
                    && next_revision()
                    && r["digest"].as_str().is_some_and(|s| {
                        s.len() == 64
                            && s.bytes()
                                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    })
            }
            ApproveWorkflow(id) => {
                r["run_id"] == id
                    && status == "published"
                    && next_revision()
                    && r["digest"].is_string()
                    && r["digest"] == input["digest"]
                    && r["message_ids"].as_array().is_some_and(|ids| {
                        !ids.is_empty()
                            && ids
                                .iter()
                                .all(|v| v.as_str().is_some_and(|s| Uuid::parse_str(s).is_ok()))
                    })
            }
            CreateTrigger => uuid("trigger_id") && status == "active",
            StopTrigger(id) => r["trigger_id"] == id && status == "revoked",
            TriggerEvent(_) => uuid("run_id") && r["revision"].is_u64(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn late_receipts_can_advance_but_cannot_change_a_decision() {
        let id = Uuid::new_v4().to_string();
        let action = Change::Receipt(&id);
        let closed = json!({"delivery_id":id,"message_id":Uuid::new_v4(),"state":"done"});
        assert!(action.accepts(Some(&json!({"state":"read"})), &closed));
        assert!(!action.accepts(Some(&json!({"state":"declined"})), &closed));
        let review = json!({"action":"reject","asset_id":id,"version":"1"});
        let wrong = json!({"status":"approved","asset_id":id,"version":"1"});
        assert!(!Change::ReviewAsset.accepts(Some(&review), &wrong));
    }

    #[test]
    fn mismatched_or_disclosing_success_is_not_a_receipt() {
        let action = Change::Agree("t");
        let body = json!({"topic_id":"w","plan_rev":"p","decision":"AGREE"});
        let receipt = json!({"topic_id":"w","plan_rev":"p","status":"pending"});
        assert!(action.accepts(Some(&body), &receipt));
        for (field, value) in [
            ("topic_id", "q"),
            ("plan_rev", "old"),
            ("status", "unknown"),
            ("body", "private"),
            ("token", "forbidden"),
        ] {
            let mut bad = receipt.clone();
            bad[field] = json!(value);
            assert!(!action.accepts(Some(&body), &bad));
        }
    }
}
