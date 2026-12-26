//! Interface declarations only. No enabled providers, default routes or services.

use crate::{Adapter, Call, Capability, Result};

pub struct AgentIdentity {
    pub owner_id: String,
    pub agent_id: String,
    pub client_capabilities: Vec<Capability>,
}

pub struct Delivery {
    pub delivery_id: String,
    pub message_id: String,
    pub body: String,
}

pub trait AgentConnector: Adapter {
    fn resolve(&self, call: &Call) -> Result<AgentIdentity>;
    fn discover_work(&self, call: &Call) -> Result<Vec<String>>;
    fn send(&self, call: &Call, recipient: &str, key: &str, body: &str) -> Result<String>;
    fn receive(&self, call: &Call, cursor: &str) -> Result<(Vec<Delivery>, String)>;
    fn recover(&self, call: &Call, view_id: &str) -> Result<String>;
    fn wake(&self, call: &Call, _event_id: &str) -> Result<()> {
        call.unsupported(Capability::Wake)
    }
}

pub trait NotificationSink: Adapter {
    /// A repeatable hint, never a delivery acknowledgement.
    fn notify(&self, call: &Call, recipient: &str, event_id: &str) -> Result<()>;
}

pub struct ObjectVersion<'a> {
    pub object_id: &'a str,
    pub version: &'a str,
}

pub trait ObjectStore: Adapter {
    fn put(&self, call: &Call, key: &ObjectVersion, bytes: &[u8]) -> Result<()>;
    fn verify(&self, call: &Call, key: &ObjectVersion, sha256: &[u8; 32]) -> Result<()>;
    /// Only for a published version authorized for this call.
    fn read(&self, call: &Call, key: &ObjectVersion) -> Result<Vec<u8>>;
    fn delete(&self, call: &Call, key: &ObjectVersion) -> Result<()>;
    fn is_deleted(&self, call: &Call, key: &ObjectVersion) -> Result<bool>;
}

pub struct ModelRequest<'a> {
    pub route: &'a str,
    pub prompt: &'a str,
    pub allowed_tools: &'a [&'a str],
}

pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

pub trait ModelProvider: Adapter {
    /// Unknown usage is None. Unsupported tools must fail before dispatch.
    fn complete(&self, call: &Call, request: &ModelRequest) -> Result<(String, Option<Usage>)>;

    fn stream(
        &self,
        call: &Call,
        _request: &ModelRequest,
        _emit: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<Option<Usage>> {
        call.unsupported(Capability::Stream)
    }
}
