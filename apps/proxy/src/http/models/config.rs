//! One process-local, immutable origin. Even a syntactically complete intake
//! for a real provider cannot construct a transport or enable a capability.

use ant_application::Hash;
use ant_ports::{
    Adapter, AdapterInfo, Call, Capability, Error, INTERFACE_VERSION, ModelProvider, ModelRequest,
    Result, Usage,
};
use ant_postgres::flow::valid_id;
use reqwest::Client;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{env, sync::OnceLock, time::Duration};
use url::Url;

pub(super) const TOTAL: Duration = Duration::from_secs(5);

pub(super) struct Mock {
    pub client: Client,
    pub url: Url,
    pub pin: Hash,
}

fn endpoint(flag: &str, origin: &str) -> Option<Url> {
    if flag != "1" || origin.len() > 32 {
        return None;
    }
    let port = Url::parse(origin).ok()?.port()?;
    // Check the original bytes, not just the WHATWG-normalized URL. Reject
    // aliases, userinfo, paths, queries, fragments and ambiguous port syntax.
    if port < 1024 || origin != format!("http://127.0.0.1:{port}") {
        return None;
    }
    Url::parse(&format!("{origin}/v1/chat/completions")).ok()
}

pub(super) fn route() -> Option<&'static Mock> {
    static ROUTE: OnceLock<Option<Mock>> = OnceLock::new();
    ROUTE
        .get_or_init(|| {
            let flag = env::var("ANTCOLONY_MODEL_MOCK").ok()?;
            let origin = env::var("ANTCOLONY_MODEL_MOCK_ORIGIN").ok()?;
            let url = endpoint(&flag, &origin)?;
            let client = Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .http1_only()
                .pool_max_idle_per_host(0)
                .no_gzip()
                .no_brotli()
                .no_zstd()
                .no_deflate()
                .connect_timeout(Duration::from_millis(500))
                .read_timeout(Duration::from_millis(1200))
                .timeout(TOTAL)
                .build()
                .ok()?;
            Some(Mock {
                client,
                url,
                pin: Sha256::digest(origin.as_bytes()).into(),
            })
        })
        .as_ref()
}

struct Disabled(&'static str);

impl Disabled {
    /// PRE10 evidence *references* only. These are not vendor wire fields.
    fn inspect(raw: Option<&str>, fields: &[&str]) -> Self {
        let Some(raw) = raw else {
            return Self("disabled_missing");
        };
        let valid = raw.len() <= 2048
            && serde_json::from_str::<Value>(raw).is_ok_and(|v| {
                v.as_object().is_some_and(|o| o.len() == fields.len())
                    && fields.iter().all(|k| {
                        v[*k]
                            .as_str()
                            .is_some_and(|s| s.starts_with("ref:") && s.len() > 4 && valid_id(s))
                    })
            });
        Self(if valid {
            "disabled_unverified"
        } else {
            "disabled_invalid"
        })
    }
}

impl Adapter for Disabled {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            interface_version: INTERFACE_VERSION,
            capabilities: &[],
            max_items: 0,
            max_bytes_per_item: 0,
        }
    }
}

impl ModelProvider for Disabled {
    fn complete(&self, call: &Call, _: &ModelRequest) -> Result<(String, Option<Usage>)> {
        call.check()?;
        Err(Error::Unsupported(Capability::Complete))
    }
}

const A: &[&str] = &[
    "provider_ref",
    "protocol_ref",
    "region_ref",
    "credential_ref",
];
const FACTORY: &[&str] = &["deployment_ref", "protocol_ref", "auth_ref", "quota_ref"];

pub(super) fn providers() -> Value {
    let a = Disabled::inspect(env::var("ANTCOLONY_MODEL_A_REVIEW").ok().as_deref(), A);
    let factory = Disabled::inspect(
        env::var("ANTCOLONY_TOKEN_FACTORY_REVIEW").ok().as_deref(),
        FACTORY,
    );
    json!({"openai":"disabled","a":a.0,"token-factory":factory.0})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activation_requires_canonical_ipv4_and_an_explicit_switch() {
        let valid = "http://127.0.0.1:12345";
        assert!(endpoint("1", valid).is_some());
        assert!(endpoint("true", valid).is_none());
        for bad in [
            "http://127.0.0.1:12345/",
            "http://127.0.0.1:01234",
            "http://127.1:12345",
            "http://localhost:12345",
            "https://127.0.0.1:12345",
            "http://127.0.0.1:1",
            "http://user@127.0.0.1:12345",
            "http://127.0.0.1:12345#h",
            "http://127.0.0.1:12345?x",
            "http://[::1]:12345",
            "http://127.0.0.1:12345/path",
            "http://127.0.0.1:12345\n",
        ] {
            assert!(endpoint("1", bad).is_none());
        }
    }

    #[test]
    fn intake_evidence_never_enables_an_unknown_protocol() {
        for fields in [A, FACTORY] {
            let refs = fields
                .iter()
                .map(|k| (k, "ref:synthetic"))
                .collect::<std::collections::BTreeMap<_, _>>();
            let report = Disabled::inspect(Some(&json!(refs).to_string()), fields);
            assert_eq!(report.0, "disabled_unverified");
            assert!(report.info().require(&[Capability::Complete]).is_err());
            assert_eq!(
                Disabled::inspect(Some(r#"{"endpoint":"http://127.0.0.1"}"#), fields).0,
                "disabled_invalid"
            );
        }
    }
}
