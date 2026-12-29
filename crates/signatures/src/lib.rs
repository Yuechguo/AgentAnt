//! AgentAnt's fixed RFC 9421 request profile. A valid signature proves control
//! of one local key, not membership. The proxy must also consume the nonce and
//! authorize the live binding in PostgreSQL.

use base64::{Engine, engine::general_purpose::STANDARD};
use http::{HeaderMap, HeaderValue};
use ring::{
    rand::SystemRandom,
    signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey},
};
use sfv::{Dictionary, ListEntry, Parser};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const PUBLIC: &str = "agentant-public-key";
const DIGEST: &str = "content-digest";
const INPUT: &str = "signature-input";
const SIGNATURE: &str = "signature";
const LIFETIME: i64 = 60;

#[derive(Debug, thiserror::Error)]
#[error("invalid AgentAnt request signature")]
pub struct Error;

pub struct Proof {
    pub fingerprint: [u8; 32],
    pub nonce: Uuid,
    pub expires_at: i64,
}

pub fn generate() -> Result<Vec<u8>, Error> {
    Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map(|doc| doc.as_ref().to_owned())
        .map_err(|_| Error)
}

pub fn public_key(private: &[u8]) -> Result<String, Error> {
    let pair = Ed25519KeyPair::from_pkcs8(private).map_err(|_| Error)?;
    Ok(STANDARD.encode(pair.public_key().as_ref()))
}

pub fn has_signature(headers: &HeaderMap) -> bool {
    [PUBLIC, INPUT, SIGNATURE]
        .iter()
        .any(|k| headers.contains_key(*k))
}

fn now() -> Result<i64, Error> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs() as i64)
        .map_err(|_| Error)
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, Error> {
    let mut values = headers.get_all(name).iter();
    let value = values.next().ok_or(Error)?.to_str().map_err(|_| Error)?;
    if values.next().is_some() || value.is_empty() || value.trim() != value {
        return Err(Error);
    }
    Ok(value)
}

fn digest(body: &[u8]) -> String {
    format!("sha-256=:{}:", STANDARD.encode(Sha256::digest(body)))
}

// Build the covered set from the *actual* request, never the client-selected
// component list. All supported components are single-valued ASCII fields.
fn base(
    method: &str,
    uri: &str,
    headers: &HeaderMap,
    key: &[u8],
    created: i64,
    nonce: Uuid,
) -> Result<(String, String), Error> {
    if ["authorization", "x-owner-authorization", "cookie"]
        .iter()
        .any(|k| headers.contains_key(*k))
    {
        return Err(Error);
    }
    let mut fields = String::from("\"@method\" \"@target-uri\"");
    let mut lines = format!("\"@method\": {method}\n\"@target-uri\": {uri}\n");
    for name in [
        PUBLIC,
        DIGEST,
        "idempotency-key",
        "if-match",
        "last-event-id",
    ] {
        if headers.contains_key(name) {
            let value = header(headers, name)?;
            fields.push_str(&format!(" \"{name}\""));
            lines.push_str(&format!("\"{name}\": {value}\n"));
        }
    }
    let params = format!(
        "({fields});created={created};expires={};nonce=\"{}\";keyid=\"{:x}\";alg=\"ed25519\"",
        created + LIFETIME,
        nonce.simple(),
        Sha256::digest(key),
    );
    lines.push_str(&format!("\"@signature-params\": {params}"));
    Ok((format!("sig1={params}"), lines))
}

pub fn sign(
    private: &[u8],
    method: &str,
    target_uri: &str,
    headers: &mut HeaderMap,
    body: &[u8],
) -> Result<(), Error> {
    let pair = Ed25519KeyPair::from_pkcs8(private).map_err(|_| Error)?;
    let key = pair.public_key().as_ref();
    let value = |s: String| HeaderValue::try_from(s).map_err(|_| Error);
    headers.insert(PUBLIC, value(STANDARD.encode(key))?);
    if body.is_empty() {
        headers.remove(DIGEST);
    } else {
        headers.insert(DIGEST, value(digest(body))?);
    }
    let (input, lines) = base(method, target_uri, headers, key, now()?, Uuid::new_v4())?;
    let sig = STANDARD.encode(pair.sign(lines.as_bytes()).as_ref());
    headers.insert(INPUT, value(input)?);
    headers.insert(SIGNATURE, value(format!("sig1=:{sig}:"))?);
    Ok(())
}

pub fn verify(
    method: &str,
    target_uri: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Proof, Error> {
    let input = header(headers, INPUT)?;
    if input.len() > 512
        || headers.contains_key(DIGEST) == body.is_empty()
        || (!body.is_empty() && header(headers, DIGEST)? != digest(body))
    {
        return Err(Error);
    }
    let parsed: Dictionary = Parser::new(input).parse().map_err(|_| Error)?;
    let Some(ListEntry::InnerList(params)) = parsed.get("sig1") else {
        return Err(Error);
    };
    let created = i64::from(
        params
            .params
            .get("created")
            .and_then(|p| p.as_integer())
            .ok_or(Error)?,
    );
    let nonce = params
        .params
        .get("nonce")
        .and_then(|p| p.as_string())
        .ok_or(Error)?;
    let nonce = Uuid::parse_str(nonce.as_str()).map_err(|_| Error)?;
    let time = now()?;
    if created > time + 5 || created <= time - LIFETIME {
        return Err(Error);
    }
    let key = STANDARD
        .decode(header(headers, PUBLIC)?)
        .map_err(|_| Error)?;
    let (expected, lines) = base(method, target_uri, headers, &key, created, nonce)?;
    // An exact comparison also rejects extra labels, duplicate parameters,
    // alternate timestamps, key IDs, algorithms and unsigned components.
    if key.len() != 32 || input != expected {
        return Err(Error);
    }
    let signature = header(headers, SIGNATURE)?
        .strip_prefix("sig1=:")
        .and_then(|s| s.strip_suffix(':'))
        .ok_or(Error)?;
    let signature = STANDARD.decode(signature).map_err(|_| Error)?;
    UnparsedPublicKey::new(&ED25519, &key)
        .verify(lines.as_bytes(), &signature)
        .map_err(|_| Error)?;
    Ok(Proof {
        fingerprint: Sha256::digest(&key).into(),
        nonce,
        expires_at: created + LIFETIME,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const URI: &str = "https://ant.example/ant/v1/groups/one/messages?limit=1";

    #[test]
    fn covers_target_body_and_all_operation_conditions() {
        let key = generate().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("idempotency-key", "first".parse().unwrap());
        headers.insert("if-match", "\"42\"".parse().unwrap());
        sign(&key, "POST", URI, &mut headers, b"{}").unwrap();
        let proof = verify("POST", URI, &headers, b"{}").unwrap();
        assert_eq!(headers[PUBLIC], public_key(&key).unwrap());
        assert!(verify("POST", URI, &headers, b"{ }").is_err());
        assert!(verify("GET", URI, &headers, b"{}").is_err());
        assert!(verify("POST", &URI.replace("1", "2"), &headers, b"{}").is_err());
        for name in [
            DIGEST,
            "if-match",
            "idempotency-key",
            PUBLIC,
            SIGNATURE,
            INPUT,
        ] {
            let mut altered = headers.clone();
            altered.append(name, headers[name].clone());
            assert!(verify("POST", URI, &altered, b"{}").is_err());
            altered.remove(name);
            assert!(verify("POST", URI, &altered, b"{}").is_err());
        }
        sign(&key, "POST", URI, &mut headers, b"{}").unwrap();
        let retry = verify("POST", URI, &headers, b"{}").unwrap();
        assert_ne!(retry.nonce, proof.nonce);
        assert_eq!(retry.fingerprint, proof.fingerprint);
    }

    #[test]
    fn only_one_identity_and_one_event_position() {
        let key = generate().unwrap();
        let mut headers = HeaderMap::new();
        sign(&key, "GET", URI, &mut headers, &[]).unwrap();
        assert!(verify("GET", URI, &headers, &[]).is_ok());
        for field in [
            "authorization",
            "x-owner-authorization",
            "last-event-id",
            "cookie",
        ] {
            headers.insert(field, "unexpected".parse().unwrap());
            assert!(verify("GET", URI, &headers, &[]).is_err());
            headers.remove(field);
        }
    }
}
