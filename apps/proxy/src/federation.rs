//! Immutable, process-local login policy. No URL, trust anchor or client
//! credential is supplied by an HTTP caller or discovered from a token.
use axum::{
    Extension, Router,
    extract::Request,
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use reqwest::{Certificate, Client, RequestBuilder, header};
use serde::Deserialize;
use std::{
    env, fs,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use url::{Url, form_urlencoded};

#[derive(Clone)]
pub enum LoginMode {
    Lab,
    Enterprise(Arc<Issuer>),
}

impl LoginMode {
    pub fn load() -> Result<Self, &'static str> {
        let Some(path) = env::var_os("AGENTANT_SSO_CONFIG") else {
            return Ok(Self::Lab);
        };
        if !matches!(
            env::var("AGENTANT_INGEST_ONLY").as_deref(),
            Err(env::VarError::NotPresent) | Ok("0")
        ) || [
            "AGENTANT_MODEL_MOCK",
            "AGENTANT_MODEL_MOCK_ORIGIN",
            "AGENTANT_FDE_LAB",
        ]
        .iter()
        .any(|key| env::var_os(key).is_some())
        {
            return Err("SSO is incompatible with ingest and lab providers");
        }
        let issuer = read_file(Path::new(&path), true)
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .and_then(Issuer::new)
            .ok_or("Invalid or unsafe AGENTANT_SSO_CONFIG")?;
        Ok(Self::Enterprise(Arc::new(issuer)))
    }

    pub fn attach(self, router: Router) -> Router {
        // A misdirected TLS ingress must not expose a lab backend. This marker
        // can only deny a request; no forwarded header authenticates a caller.
        let router = if matches!(self, Self::Lab) {
            router.layer(middleware::from_fn(reject_ingress))
        } else {
            router
        };
        router.layer(Extension(self))
    }
}

async fn reject_ingress(request: Request, next: Next) -> Response {
    if request.headers().contains_key("x-agentant-ingress") {
        return StatusCode::NOT_FOUND.into_response();
    }
    next.run(request).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub issuer: String,
    pub audience: String,
    pub client_id: String,
    pub required_scope: String,
    pub max_login_seconds: i64,
    introspection_endpoint: String,
    introspection_client_id: String,
    introspection_client_secret: String,
    ca_file: Option<PathBuf>,
}

pub struct Issuer {
    pub policy: Policy,
    endpoint: Url,
    client: Client,
}

impl Issuer {
    fn new(policy: Policy) -> Option<Self> {
        let issuer = https(&policy.issuer)?;
        let endpoint = https(&policy.introspection_endpoint)?;
        let visible =
            |s: &str| (1..=1024).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic());
        if issuer.origin() != endpoint.origin()
            || endpoint.path() == "/"
            || !visible(&policy.audience)
            || !visible(&policy.client_id)
            || !visible(&policy.required_scope)
            || !visible(&policy.introspection_client_id)
            || !visible(&policy.introspection_client_secret)
            || policy.introspection_client_secret.len() < 16
            || !(1..=3600).contains(&policy.max_login_seconds)
        {
            return None;
        }
        let mut client = Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(3));
        if let Some(path) = &policy.ca_file {
            let roots = Certificate::from_pem_bundle(&read_file(path, false)?).ok()?;
            if roots.is_empty() {
                return None;
            }
            client = client.tls_built_in_root_certs(false);
            for cert in roots {
                client = client.add_root_certificate(cert);
            }
        }
        Some(Self {
            policy,
            endpoint,
            client: client.build().ok()?,
        })
    }

    pub fn introspect(&self, token: &str) -> RequestBuilder {
        // RFC 6749 §2.3.1: form-encode each client credential before Basic.
        let encode = |s: &str| form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
        self.client
            .post(self.endpoint.clone())
            .basic_auth(
                encode(&self.policy.introspection_client_id),
                Some(encode(&self.policy.introspection_client_secret)),
            )
            .header(header::ACCEPT, "application/json")
            .header(header::ACCEPT_ENCODING, "identity")
            .form(&[("token", token), ("token_type_hint", "access_token")])
    }
}

fn https(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    if raw.len() > 1024
        || raw.contains(['@', '\\', '%', '?', '#'])
        || url.scheme() != "https"
        || url.host().is_none()
        || url.port() == Some(0)
        || (raw != url.as_str() && raw != url.origin().ascii_serialization())
    {
        return None;
    }
    Some(url)
}

fn read_file(path: &Path, secret: bool) -> Option<Vec<u8>> {
    const MAX: u64 = 64 * 1024;
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return None;
    }
    let uid = fs::metadata("/proc/self").ok()?.uid();
    for dir in path.parent()?.ancestors() {
        let m = fs::symlink_metadata(dir).ok()?;
        if !m.is_dir()
            || (m.uid() != uid && m.uid() != 0)
            || (m.mode() & 0o022 != 0 && m.mode() & 0o1000 == 0)
        {
            return None;
        }
    }
    let before = fs::symlink_metadata(path).ok()?;
    if !before.is_file() || before.nlink() != 1 {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let m = file.metadata().ok()?;
    if (before.dev(), before.ino()) != (m.dev(), m.ino())
        || (m.uid() != uid && m.uid() != 0)
        || m.mode() & 0o022 != 0
        || (secret && !matches!(m.mode() & 0o7777, 0o400 | 0o600))
    {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX).then_some(bytes)
}
