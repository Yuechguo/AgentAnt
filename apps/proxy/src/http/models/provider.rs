//! The synchronous ModelProvider port maps one already-bounded upstream
//! packet at a time. The Tokio transport owns I/O, cancellation and framing.
//! Rebuild the wire message; never relay raw upstream bytes or error objects.

use ant_ports::{
    Adapter, AdapterInfo, Call, Capability, Error, INTERFACE_VERSION, ModelProvider, ModelRequest,
    Result, Usage,
};
use ant_postgres::models::{MOCK, Ticket};
use serde_json::{Value, json};
use std::{sync::atomic::AtomicBool, time::Instant};
use uuid::Uuid;

pub(super) const MAX_JSON: usize = 64 * 1024;
pub(super) const MAX_FRAME: usize = 16 * 1024;

struct OpenAi<'a>(&'a Value);

impl Adapter for OpenAi<'_> {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            interface_version: INTERFACE_VERSION,
            capabilities: &[
                Capability::Complete,
                Capability::Stream,
                Capability::Cancel,
                Capability::Usage,
            ],
            max_items: 1,
            max_bytes_per_item: MAX_JSON,
        }
    }
}

impl OpenAi<'_> {
    fn check(&self, call: &Call, request: &ModelRequest) -> Result<()> {
        call.check()?;
        if request.route != MOCK || !request.prompt.starts_with("lab:") {
            return Err(Error::Denied);
        }
        if !request.allowed_tools.is_empty() {
            return Err(Error::Unsupported(Capability::Tools));
        }
        if !self.0["error"].is_null() {
            return Err(Error::Unavailable);
        }
        Ok(())
    }

    fn choice(&self) -> Result<Option<&Value>> {
        match self.0["choices"]
            .as_array()
            .ok_or(Error::Integrity)?
            .as_slice()
        {
            [] => Ok(None),
            [choice]
                if choice["index"].as_u64() == Some(0)
                    && (choice["finish_reason"].is_null()
                        || matches!(choice["finish_reason"].as_str(), Some("stop" | "length"))) =>
            {
                Ok(Some(choice))
            }
            _ => Err(Error::Integrity),
        }
    }

    fn usage(&self) -> Result<Option<Usage>> {
        let u = &self.0["usage"];
        if u.is_null() {
            return Ok(None);
        }
        let count = |key: &str| {
            u[key]
                .as_u64()
                .filter(|x| *x <= 16_777_216)
                .ok_or(Error::Integrity)
        };
        let input_tokens = count("prompt_tokens")?;
        let output_tokens = count("completion_tokens")?;
        if u["total_tokens"].as_u64() != Some(input_tokens + output_tokens) {
            return Err(Error::Integrity);
        }
        Ok(Some(Usage {
            input_tokens,
            output_tokens,
        }))
    }

    fn validate_visible(message: &Value) -> Result<()> {
        if !message.is_object()
            || !message["tool_calls"].is_null()
            || !message["function_call"].is_null()
        {
            return Err(Error::Integrity);
        }
        Ok(())
    }
}

impl ModelProvider for OpenAi<'_> {
    fn complete(&self, call: &Call, request: &ModelRequest) -> Result<(String, Option<Usage>)> {
        self.check(call, request)?;
        let choice = self.choice()?.ok_or(Error::Integrity)?;
        let message = &choice["message"];
        Self::validate_visible(message)?;
        if message["role"] != "assistant" || choice["finish_reason"].is_null() {
            return Err(Error::Integrity);
        }
        let text = message["content"].as_str().ok_or(Error::Integrity)?;
        Ok((text.to_owned(), self.usage()?))
    }

    fn stream(
        &self,
        call: &Call,
        request: &ModelRequest,
        emit: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<Option<Usage>> {
        self.check(call, request)?;
        let usage = self.usage()?;
        if let Some(choice) = self.choice()? {
            let delta = &choice["delta"];
            Self::validate_visible(delta)?;
            if !delta["role"].is_null() && delta["role"] != "assistant" {
                return Err(Error::Integrity);
            }
            if !delta["content"].is_null() {
                emit(delta["content"].as_str().ok_or(Error::Integrity)?)?;
            }
        } else if usage.is_none() {
            return Err(Error::Integrity);
        }
        Ok(usage)
    }
}

pub(super) struct Decoder {
    id: Uuid,
    prompt: String,
    deadline: Instant,
    cancelled: AtomicBool,
    pub stopped: bool,
    pub usage: Option<Usage>,
}

impl Decoder {
    pub fn new(id: Uuid, prompt: String, deadline: Instant) -> Self {
        Self {
            id,
            prompt,
            deadline,
            cancelled: AtomicBool::new(false),
            stopped: false,
            usage: None,
        }
    }

    pub fn decode(&mut self, ticket: &Ticket, bytes: &[u8], stream: bool) -> Result<Value> {
        let packet: Value = serde_json::from_slice(bytes).map_err(|_| Error::Integrity)?;
        let provider = OpenAi(&packet);
        let call = Call {
            group_id: &ticket.group,
            subject: &ticket.subject,
            deadline: self.deadline,
            cancelled: &self.cancelled,
        };
        let request = ModelRequest {
            route: MOCK,
            prompt: &self.prompt,
            allowed_tools: &[],
        };
        let reason = &packet["choices"][0]["finish_reason"];
        let (object, choices, usage) = if stream {
            let mut delta = json!({});
            let usage = provider.stream(&call, &request, &mut |text| {
                delta["content"] = Value::String(text.to_owned());
                Ok(())
            })?;
            let choices = if let Some(choice) = provider.choice()? {
                if self.stopped {
                    return Err(Error::Integrity);
                }
                self.stopped = !reason.is_null();
                if choice["delta"]["role"] == "assistant" {
                    delta["role"] = json!("assistant");
                }
                json!([{"index":0,"delta":delta,"finish_reason":reason}])
            } else {
                json!([])
            };
            if usage.is_some() && (!self.stopped || self.usage.is_some()) {
                return Err(Error::Integrity);
            }
            ("chat.completion.chunk", choices, usage)
        } else {
            let (text, usage) = provider.complete(&call, &request)?;
            let choices = json!([{"index":0,"message":{"role":"assistant","content":text},"finish_reason":reason}]);
            ("chat.completion", choices, usage)
        };
        let counts = usage.as_ref().map(|u| {
            json!({
                "prompt_tokens":u.input_tokens, "completion_tokens":u.output_tokens,
                "total_tokens":u.input_tokens+u.output_tokens,
            })
        });
        if usage.is_some() {
            self.usage = usage;
        }
        Ok(json!({"id":self.id,"model":MOCK,"object":object,"choices":choices,"usage":counts}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::atomic::Ordering, time::Duration};

    #[test]
    fn port_denies_tools_handles_missing_usage_and_honors_cancellation() {
        let raw = json!({"choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"ok"}}]});
        let provider = OpenAi(&raw);
        let cancelled = AtomicBool::new(false);
        let call = Call {
            group_id: "g",
            subject: "s",
            deadline: Instant::now() + Duration::from_secs(2),
            cancelled: &cancelled,
        };
        let mut request = ModelRequest {
            route: MOCK,
            prompt: "lab: test",
            allowed_tools: &[],
        };
        provider
            .info()
            .require(&[
                Capability::Complete,
                Capability::Stream,
                Capability::Cancel,
                Capability::Usage,
            ])
            .unwrap();
        assert!(provider.complete(&call, &request).unwrap().1.is_none());
        request.allowed_tools = &["unavailable"];
        assert!(matches!(
            provider.complete(&call, &request),
            Err(Error::Unsupported(Capability::Tools))
        ));
        cancelled.store(true, Ordering::Release);
        assert!(matches!(
            provider.complete(&call, &request),
            Err(Error::Cancelled)
        ));
    }
}
