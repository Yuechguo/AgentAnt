//! Authorization for verified sessions, pinned objects and their source dependencies.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Instant;

use ant_ports::{Call, Capability, Citation, Hit, KnowledgeSource, MemoryBackend, ReadScope};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{Error, Result};

mod journal;
pub use journal::{Checkpoint, Journal, Record, Revocation, Revocations};

/// Constructed by the session store after checking the owner, membership and view.
/// Not a wire type: none of these fields come from a request body.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Subject {
    pub workspace_id: String,
    pub group_id: String,
    pub agent_id: String,
    pub membership_epoch: i64,
    pub view_id: Uuid,
    pub owner_id: String,
}

impl Subject {
    pub fn check_group(&self, requested: &str) -> Result<()> {
        if requested.is_empty() || requested != self.group_id {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    /// Opaque upstream audience key, not a credential. Views of one membership
    /// share the upstream identity but never the platform's grants or cache.
    pub fn port_subject(&self) -> String {
        let mut hash = Sha256::new();
        for part in [
            &self.workspace_id,
            &self.group_id,
            &self.owner_id,
            &self.agent_id,
        ] {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part);
        }
        hash.update(self.membership_epoch.to_be_bytes());
        format!("{:x}", hash.finalize())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Action {
    Read,
    List,
    Search,
    Summarize,
    Download,
    Notify,
    Prompt,
    Publish,
    Share,
    Bind,
    Export,
    Review,
    Execute,
}

/// Effective platform permissions, after group, task, recipient and mode limits.
/// Times are server Unix seconds, with an exclusive upper bound.
pub struct Rights {
    pub allow: BTreeSet<Action>,
    pub deny: BTreeSet<Action>,
    pub valid_from: i64,
    pub expires_at: i64,
}

impl Rights {
    fn permits(&self, action: Action, now: i64) -> bool {
        (self.valid_from..self.expires_at).contains(&now)
            && [Action::Read, action]
                .iter()
                .all(|a| self.allow.contains(a) && !self.deny.contains(a))
    }
}

/// Only the trusted catalog selects a basis. Local objects (e.g. a context
/// card) never go to the index. Their dependencies are fixed source versions.
pub enum Basis {
    Object {
        references: BTreeSet<Citation>,
    },
    Inherit {
        binding_id: Uuid,
    },
    ApprovedSnapshot {
        approval_id: Uuid,
        approved_by: String,
    },
}

pub struct Grant {
    /// Stable for this reader and pin across views. Never recycle after withdrawal.
    pub id: Uuid,
    pub rights: Rights,
    pub basis: Basis,
}

/// Immutable projection for one verified view. Citation also addresses local
/// objects, using a platform namespace in place of an external source ID.
pub struct Policy {
    subject: Subject,
    audience: String,
    view: Rights,
    grants: BTreeMap<Citation, Grant>,
    generation: Uuid,
    revocations: Arc<Revocations>,
}

impl Policy {
    pub fn new(
        subject: Subject,
        view: Rights,
        entries: impl IntoIterator<Item = (Citation, Grant)>,
        revocations: Arc<Revocations>,
    ) -> Result<Self> {
        if subject.workspace_id.is_empty()
            || subject.group_id.is_empty()
            || subject.owner_id.is_empty()
            || subject.agent_id.is_empty()
            || subject.membership_epoch <= 0
            || subject.view_id.is_nil()
            || view.valid_from >= view.expires_at
        {
            return Err(Error::Invalid);
        }
        let pinned = |id: &Citation| {
            id.version.group_id == subject.group_id
                && !id.version.source_id.is_empty()
                && !id.version.revision.is_empty()
                && !id.asset_id.is_empty()
        };
        let mut grants = BTreeMap::new();
        let mut identities = BTreeSet::new();
        for (id, grant) in entries {
            let valid = match &grant.basis {
                Basis::Object { references } => references.iter().all(pinned),
                Basis::Inherit { binding_id } => !binding_id.is_nil(),
                Basis::ApprovedSnapshot {
                    approval_id,
                    approved_by,
                } => !approval_id.is_nil() && !approved_by.is_empty(),
            };
            if !pinned(&id)
                || !valid
                || grant.rights.valid_from >= grant.rights.expires_at
                || grant.id.is_nil()
                || !identities.insert(grant.id)
                || grants.insert(id, grant).is_some()
            {
                return Err(Error::Invalid);
            }
        }
        Ok(Self {
            audience: subject.port_subject(),
            subject,
            view,
            grants,
            generation: Uuid::new_v4(),
            revocations,
        })
    }
}

/// A comparison key for a cache entry or an in-flight read, never a bearer grant.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stamp {
    generation: Uuid,
    revision: u64,
    action: Action,
    id: Citation,
}

impl Stamp {
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

pub struct Search {
    pub hits: Vec<Hit>,
    /// At least one otherwise eligible authority was unavailable. No hidden
    /// counts, source IDs or unverified snippets accompany this flag.
    pub incomplete: bool,
}

/// Per-operation inputs supplied by the application, never by a wire request.
/// `now` is sampled again after external calls, not frozen at request start.
pub struct Access<'a> {
    pub subject: &'a Subject,
    pub policy: &'a Policy,
    pub authorities: &'a BTreeMap<Uuid, &'a dyn KnowledgeSource>,
    pub now: &'a dyn Fn() -> i64,
    pub deadline: Instant,
    pub cancelled: &'a AtomicBool,
}

fn port(error: ant_ports::Error) -> Error {
    match error {
        ant_ports::Error::Denied => Error::NotFound,
        _ => Error::Unavailable,
    }
}

impl Access<'_> {
    fn call(&self) -> Call<'_> {
        Call {
            group_id: &self.subject.group_id,
            subject: &self.policy.audience,
            deadline: self.deadline,
            cancelled: self.cancelled,
        }
    }

    fn begin(&self, action: Action) -> Result<Arc<journal::State>> {
        if self.subject != &self.policy.subject || !self.policy.view.permits(action, (self.now)()) {
            return Err(Error::NotFound);
        }
        self.call().check().map_err(port)?;
        let state = self.policy.revocations.current()?;
        if state
            .denied
            .contains(&Revocation::View(self.subject.view_id))
            || state
                .denied
                .contains(&Revocation::Membership(self.policy.audience.clone()))
        {
            return Err(Error::NotFound);
        }
        Ok(state)
    }

    fn finish(&self, action: Action, state: &journal::State, expires_at: i64) -> Result<()> {
        if self.begin(action)?.head != state.head || (self.now)() >= expires_at {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    fn local(&self, state: &journal::State, action: Action, id: &Citation) -> Result<&Grant> {
        self.subject.check_group(&id.version.group_id)?;
        let grant = self.policy.grants.get(id).ok_or(Error::NotFound)?;
        let withdrawn = match grant.basis {
            Basis::Object { .. } => false,
            Basis::Inherit { binding_id } => {
                state.denied.contains(&Revocation::Binding(binding_id))
            }
            Basis::ApprovedSnapshot { approval_id, .. } => {
                state.denied.contains(&Revocation::Approval(approval_id))
            }
        };
        if withdrawn
            || state.denied.contains(&Revocation::Grant(grant.id))
            || !grant.rights.permits(action, (self.now)())
        {
            return Err(Error::NotFound);
        }
        Ok(grant)
    }

    fn online(&self, id: &Citation, binding: Uuid) -> Result<()> {
        let source = self.authorities.get(&binding).ok_or(Error::Unavailable)?;
        source
            .info()
            .require(&[Capability::Authorize])
            .map_err(port)?;
        let scope = ReadScope {
            call: self.call(),
            allowed: &[id.clone()].into(),
        };
        scope.call.check().map_err(port)?;
        let answer = source.authorize(&scope, id);
        scope.call.check().map_err(port)?;
        answer.map_err(port)
    }

    /// Check every fixed dependency, including for a summary or notification.
    /// A missing dependency is not permission to display the rest of the card.
    fn verify(&self, state: &journal::State, action: Action, id: &Citation) -> Result<i64> {
        let grant = self.local(state, action, id)?;
        let mut until = grant.rights.expires_at;
        match &grant.basis {
            Basis::ApprovedSnapshot { .. } => {}
            Basis::Inherit { binding_id } => self.online(id, *binding_id)?,
            Basis::Object { references } => {
                // Resolve every platform denial before disclosing even one
                // reference to an authority, regardless of reference order.
                let mut probes = Vec::new();
                for pin in references {
                    let dependency = self.local(state, action, pin)?;
                    until = until.min(dependency.rights.expires_at);
                    match dependency.basis {
                        Basis::Object { .. } => return Err(Error::NotFound),
                        Basis::ApprovedSnapshot { .. } => {}
                        Basis::Inherit { binding_id } => probes.push((pin, binding_id)),
                    }
                }
                for (pin, binding) in probes {
                    self.online(pin, binding)?;
                }
            }
        }
        Ok(until)
    }

    pub fn authorize(&self, action: Action, id: &Citation) -> Result<Stamp> {
        let state = self.begin(action)?;
        let until = self.verify(&state, action, id)?;
        self.finish(action, &state, until)?;
        Ok(Stamp {
            generation: self.policy.generation,
            revision: state.head.version,
            action,
            id: id.clone(),
        })
    }

    /// Call immediately before releasing a cached or externally fetched value.
    /// Unchanged platform versions do not excuse the live source check.
    pub fn recheck(&self, action: Action, id: &Citation, stamp: &Stamp) -> Result<()> {
        let state = self.begin(action)?;
        if stamp.generation != self.policy.generation
            || stamp.action != action
            || stamp.id != *id
            || stamp.revision != state.head.version
        {
            return Err(Error::NotFound);
        }
        let until = self.verify(&state, action, id)?;
        self.finish(action, &state, until)
    }

    pub fn expand(&self, backend: &dyn MemoryBackend, id: &Citation) -> Result<String> {
        if matches!(
            self.policy.grants.get(id).map(|g| &g.basis),
            Some(Basis::Object { .. })
        ) {
            return Err(Error::NotFound);
        }
        let stamp = self.authorize(Action::Read, id)?;
        backend
            .info()
            .require(&[Capability::ExpandVersion])
            .map_err(port)?;
        let scope = ReadScope {
            call: self.call(),
            allowed: &[id.clone()].into(),
        };
        let text = backend.expand(&scope, id).map_err(port)?;
        self.recheck(Action::Read, id, &stamp)?;
        Ok(text)
    }

    pub fn search(&self, backend: &dyn MemoryBackend, query: &str) -> Result<Search> {
        let state = self.begin(Action::Search)?;
        let mut allowed = BTreeSet::new();
        let mut incomplete = false;
        let mut until = self.policy.view.expires_at;
        for (id, grant) in &self.policy.grants {
            if matches!(grant.basis, Basis::Object { .. }) {
                continue;
            }
            match self.verify(&state, Action::Search, id) {
                Ok(end) => {
                    allowed.insert(id.clone());
                    until = until.min(end);
                }
                Err(Error::NotFound) => continue,
                Err(Error::Unavailable) => incomplete = true,
                Err(err) => return Err(err),
            }
        }
        self.finish(Action::Search, &state, until)?;
        if allowed.is_empty() {
            return Ok(Search {
                hits: vec![],
                incomplete,
            });
        }

        let info = backend.info();
        info.require(&[Capability::ScopedSearch]).map_err(port)?;
        if allowed.len() > info.max_items {
            return Err(Error::Unavailable);
        }
        let scope = ReadScope {
            call: self.call(),
            allowed: &allowed,
        };
        let hits = backend.search(&scope, query).map_err(port)?;
        // A backend that escapes the supplied scope is not a usable index.
        if hits.len() > info.max_items || hits.iter().any(|hit| !scope.grants(&hit.citation)) {
            return Err(Error::Unavailable);
        }
        self.finish(Action::Search, &state, until)?;
        // Recheck the entire queried set, not just hits: even ordering and
        // negative results were computed using those inputs.
        for id in &allowed {
            self.verify(&state, Action::Search, id)?;
        }
        self.finish(Action::Search, &state, until)?;
        Ok(Search { hits, incomplete })
    }

    /// Check the active inherited grants of this view. An outage is neither
    /// a confirmed withdrawal nor a successful reconciliation. Other confirmed
    /// denials still commit; only a new grant can reverse one.
    pub fn reconcile(&self) -> Result<usize> {
        let mut withdrawn = 0;
        let mut interrupted = false;
        for (id, grant) in &self.policy.grants {
            let Basis::Inherit { binding_id } = grant.basis else {
                continue;
            };
            let state = self.begin(Action::Read)?;
            if self.local(&state, Action::Read, id).is_err() {
                continue;
            }
            match self.online(id, binding_id) {
                Ok(()) => {}
                Err(Error::NotFound) => {
                    let observed = (self.now)();
                    self.policy.revocations.revoke(
                        Revocation::Grant(grant.id),
                        Some(observed),
                        (self.now)(),
                    )?;
                    withdrawn += 1;
                }
                Err(_) => interrupted = true,
            }
        }
        self.begin(Action::Read)?;
        if interrupted {
            Err(Error::Unavailable)
        } else {
            Ok(withdrawn)
        }
    }
}
