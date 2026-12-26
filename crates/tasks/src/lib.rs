//! Work-item transitions are independent of transports and persistence.
//! The caller checks task permissions and reads the plan under the same lock.

/// The two most recent turns must both be quiet. Two agents of one owner,
/// a resolution turn, or turns in a different topic are not a second vote.
pub fn converged(open_objections: bool, previous: Option<&str>, current: Option<&str>) -> bool {
    !open_objections && matches!((previous, current), (Some(a), Some(b)) if a != b)
}

/// Transferred work is never silently retried. Confirmed execution goes to
/// the result ledger, even when the original assignee is no longer present.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Finding {
    Unknown,
    SafeToResume,
    Completed,
}

impl Finding {
    pub fn disposition(self, independent: bool, has_result: bool) -> Result<Action, Rejection> {
        if !independent {
            return Err(Rejection::NotIndependent);
        }
        match (self, has_result) {
            (Self::SafeToResume, false) => Ok(Action::ForceRelease {
                independent,
                safe_to_resume: true,
            }),
            (Self::Completed, true) => Ok(Action::ForwardCompleted { independent }),
            _ => Err(Rejection::UnresolvedEffects),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Available,
    Claimed,
    Submitted,
    Accepted,
    Suspended,
    ReassignmentPending,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Item {
    pub state: State,
    pub version: i64,
    pub assignment_epoch: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Claim,
    Release,
    Submit,
    Review {
        independent: bool,
        accept: bool,
    },
    /// Rejection after an exceptional handoff cannot restore an old claim.
    ReviewTransferred {
        independent: bool,
        accept: bool,
    },
    Suspend,
    RequestReassignment,
    UpdateReconciliation,
    ForwardCompleted {
        independent: bool,
    },
    ForceRelease {
        independent: bool,
        safe_to_resume: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rejection {
    Conflict,
    Stale,
    NotIndependent,
    UnresolvedEffects,
}

impl Item {
    pub fn transition(self, version: i64, epoch: i64, action: Action) -> Result<Self, Rejection> {
        use Action::*;
        use State::*;
        if action == Claim && self.state != Available {
            return Err(Rejection::Conflict);
        }
        if version != self.version || epoch != self.assignment_epoch {
            return Err(Rejection::Stale);
        }
        let (state, invalidate) = match (self.state, action) {
            (Available, Claim) => (Claimed, true),
            (Claimed, Release) => (Available, true),
            (Claimed, Submit) => (Submitted, false),
            (
                Submitted,
                Review {
                    independent: false, ..
                }
                | ReviewTransferred {
                    independent: false, ..
                },
            )
            | (
                ReassignmentPending,
                ForceRelease {
                    independent: false, ..
                }
                | ForwardCompleted { independent: false },
            ) => {
                return Err(Rejection::NotIndependent);
            }
            (Submitted, Review { accept, .. }) => (if accept { Accepted } else { Claimed }, false),
            (Submitted, ReviewTransferred { accept, .. }) => {
                (if accept { Accepted } else { Suspended }, false)
            }
            (Available, Suspend) => (Suspended, false),
            (Claimed | Submitted, Suspend) => (Suspended, true),
            (Suspended, RequestReassignment) => (ReassignmentPending, false),
            (ReassignmentPending, UpdateReconciliation) => (ReassignmentPending, false),
            (ReassignmentPending, ForwardCompleted { .. }) => (Submitted, false),
            (
                ReassignmentPending,
                ForceRelease {
                    safe_to_resume: false,
                    ..
                },
            ) => {
                return Err(Rejection::UnresolvedEffects);
            }
            // Suspension already invalidated the previous claim.
            (ReassignmentPending, ForceRelease { .. }) => (Available, false),
            _ => return Err(Rejection::Conflict),
        };
        Ok(Self {
            state,
            version: self.version.checked_add(1).ok_or(Rejection::Conflict)?,
            assignment_epoch: self
                .assignment_epoch
                .checked_add(invalidate.into())
                .ok_or(Rejection::Conflict)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Action::*, *};

    const INITIAL: Item = Item {
        state: State::Available,
        version: 1,
        assignment_epoch: 0,
    };

    #[test]
    fn turns_are_per_owner_and_reset_on_dispute() {
        assert!(!converged(true, Some("a"), Some("b")));
        assert!(!converged(false, Some("a"), Some("a")));
        assert!(!converged(false, None, Some("b")));
        assert!(converged(false, Some("a"), Some("b")));
    }

    #[test]
    fn confirmed_effects_must_go_to_independent_review() {
        let pending = INITIAL
            .transition(1, 0, Claim)
            .unwrap()
            .transition(2, 1, Suspend)
            .unwrap()
            .transition(3, 2, RequestReassignment)
            .unwrap();
        for (finding, has_result) in [
            (Finding::Unknown, false),
            (Finding::SafeToResume, true),
            (Finding::Completed, false),
        ] {
            assert_eq!(
                finding.disposition(true, has_result),
                Err(Rejection::UnresolvedEffects)
            );
        }
        assert_eq!(
            Finding::Completed.disposition(false, true),
            Err(Rejection::NotIndependent)
        );
        assert_eq!(
            pending.transition(4, 2, ForwardCompleted { independent: false }),
            Err(Rejection::NotIndependent)
        );
        let review = pending
            .transition(4, 2, Finding::Completed.disposition(true, true).unwrap())
            .unwrap();
        assert_eq!(review.state, State::Submitted);
        let rejected = review
            .transition(
                5,
                2,
                ReviewTransferred {
                    independent: true,
                    accept: false,
                },
            )
            .unwrap();
        assert_eq!(rejected.state, State::Suspended);
        assert_eq!(rejected.assignment_epoch, 2);
    }

    #[test]
    fn a_previous_assignee_cannot_submit_again() {
        let mine = INITIAL.transition(1, 0, Claim).unwrap();
        assert_eq!(mine.transition(1, 0, Claim), Err(Rejection::Conflict));
        let next = mine
            .transition(2, 1, Release)
            .unwrap()
            .transition(3, 2, Claim)
            .unwrap();
        assert_eq!(next.transition(4, 1, Submit), Err(Rejection::Stale));
        let submitted = next.transition(4, 3, Submit).unwrap();
        assert_eq!(
            submitted.transition(
                5,
                3,
                Review {
                    independent: false,
                    accept: true
                }
            ),
            Err(Rejection::NotIndependent)
        );
    }

    #[test]
    fn suspension_does_not_authorize_a_retry() {
        let pending = INITIAL
            .transition(1, 0, Claim)
            .unwrap()
            .transition(2, 1, Suspend)
            .unwrap()
            .transition(3, 2, RequestReassignment)
            .unwrap();
        assert_eq!(pending.transition(4, 2, Claim), Err(Rejection::Conflict));
        assert_eq!(
            pending.transition(
                4,
                2,
                ForceRelease {
                    independent: true,
                    safe_to_resume: false
                }
            ),
            Err(Rejection::UnresolvedEffects)
        );
        let released = pending
            .transition(
                4,
                2,
                ForceRelease {
                    independent: true,
                    safe_to_resume: true,
                },
            )
            .unwrap();
        assert_eq!(released.state, State::Available);
    }
}
