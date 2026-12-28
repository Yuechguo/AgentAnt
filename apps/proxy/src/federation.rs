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
    Intranet(Arc<str>),
}

impl LoginMode {
    pub fn load() -> Result<Self, &'static str> {
        let config = env::var_os("AGENTANT_SSO_CONFIG");
        let intranet = env::var_os("AGENTANT_INTRANET_ORIGIN");
        let http = env::var_os("AGENTANT_INTRANET_HTTP_ORIGIN");
        let mode = match (&config, &intranet, &http) {
            (None, None, None) => "local",
            (Some(_), None, None) => "enterprise",
            (None, Some(_), None) | (None, None, Some(_)) => "intranet",
            _ => return Err("Choose only one of intranet HTTPS, intranet HTTP or enterprise SSO"),
        };
        if env::var_os("AGENTANT_DEPLOYMENT").is_some_and(|value| value != mode) {
            return Err("Deployment mode does not match the configured identity realm");
        }
        if mode == "local" {
            return Ok(Self::Lab);
        }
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
            return Err("Remote login is incompatible with ingest and lab providers");
        }
        if let Some(setting) = intranet {
            let origin = setting.to_str().and_then(canonical_origin).ok_or(
                "Expected a canonical HTTPS AGENTANT_INTRANET_ORIGIN without a trailing slash",
            )?;
            return Ok(Self::Intranet(origin.into()));
        }
        if let Some(setting) = http {
            let origin = setting
                .to_str()
                .filter(|s| ant_ports::is_intranet_http_origin(s))
                .ok_or(
                    "Expected AGENTANT_INTRANET_HTTP_ORIGIN=http://PRIVATE_IPV4:PORT (1024–65535)",
                )?;
            return Ok(Self::Intranet(origin.into()));
        }
        let path = config.ok_or("Missing enterprise identity configuration")?;
        let issuer = read_file(Path::new(&path), true)
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .and_then(Issuer::new)
            .ok_or("Invalid or unsafe AGENTANT_SSO_CONFIG")?;
        Ok(Self::Enterprise(Arc::new(issuer)))
    }

    pub fn deployment(&self) -> &'static str {
        match self {
            Self::Lab => "local",
            Self::Enterprise(_) => "enterprise",
            Self::Intranet(_) => "intranet",
        }
    }

    pub fn attach(self, router: Router) -> Router {
        router
            .layer(middleware::from_fn(check_ingress))
            .layer(Extension(self))
    }
}

fn canonical_origin(raw: &str) -> Option<&str> {
    (https(raw)?.origin().ascii_serialization() == raw).then_some(raw)
}

// The marker is a guard against misrouting, never proof of identity. Only
// the trusted gateway shares the intranet proxy's loopback namespace.
async fn check_ingress(
    Extension(mode): Extension<LoginMode>,
    request: Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    let marker = "x-agentant-ingress";
    let allowed = match mode {
        LoginMode::Lab => !headers.contains_key(marker),
        LoginMode::Enterprise(_) => !headers
            .get_all(marker)
            .iter()
            .any(|v| v == "intranet" || v == "intranet-http"),
        LoginMode::Intranet(origin) => {
            let probe = matches!(request.uri().path(), "/readyz" | "/healthz")
                && !headers.contains_key(marker);
            // The TLS gateway checks SNI and Host. The HTTP gateway forwards
            // the original authority so even clients without Origin (CLI)
            // must be addressing the explicitly configured IP and port.
            let gateway = match origin.strip_prefix("http://") {
                Some(authority) => {
                    headers.get_all(marker).iter().eq(["intranet-http"])
                        && headers.get_all(header::HOST).iter().eq([authority])
                }
                None => headers.get_all(marker).iter().eq(["intranet"]),
            };
            let same_origin = !headers.contains_key(header::ORIGIN)
                || headers
                    .get_all(header::ORIGIN)
                    .iter()
                    .map(|v| v.as_bytes())
                    .eq([origin.as_bytes()]);
            probe || (gateway && same_origin)
        }
    };
    if !allowed {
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

#[cfg(test)]
mod tests {
    use super::canonical_origin;

    #[test]
    fn intranet_requires_one_exact_https_origin() {
        for valid in ["https://team.internal", "https://localhost:8443"] {
            assert_eq!(canonical_origin(valid), Some(valid));
        }
        for invalid in [
            "http://office",
            "https://name@team",
            "https://team:443",
            "https://team/a/..",
            "https://team/",
            "https://team?key=value",
            "https://TEAM",
        ] {
            assert!(canonical_origin(invalid).is_none());
        }
    }
}
