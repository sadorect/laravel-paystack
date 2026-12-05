//! Verifying that a webhook really came from Paystack.
//!
//! Paystack signs webhooks in one of two ways:
//!
//! - **`Paystack-Signature`** (current): `t=<unix seconds>,v1=<key id>:<hex>`, where the hex is an
//!   HMAC-SHA512 of `<t>.<raw body>` keyed with the `whsec_…` webhook signing secret. While a
//!   secret is being rotated the header carries two `v1` entries.
//! - **`X-Paystack-Signature`** (deprecated): a hex HMAC-SHA512 of the raw body keyed with the
//!   secret key, with no timestamp.
//!
//! Both checks run on the exact bytes received and compare in constant time.

use hmac::{Hmac, Mac};
use sha2::Sha512;

use crate::Secret;

type HmacSha512 = Hmac<Sha512>;

/// The header Paystack signs webhooks with.
pub const SIGNATURE_HEADER: &str = "paystack-signature";

/// The deprecated header keyed with the secret key.
pub const LEGACY_SIGNATURE_HEADER: &str = "x-paystack-signature";

/// The length of a hex-encoded HMAC-SHA512.
const SIGNATURE_HEX_LEN: usize = 128;

/// More `v1` entries than this is never legitimate, so it's rejected before any hashing.
const MAX_SIGNATURES: usize = 4;

/// Longest header accepted, well above two signatures with their key ids.
const MAX_HEADER_LEN: usize = 1024;

/// Why a webhook signature was rejected.
///
/// The variants are for logs and tests. Respond to the sender with the same `401` for all of
/// them so the response gives an attacker nothing to work with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SignatureError {
    /// No signature header was sent.
    #[error("the webhook isn't signed")]
    Missing,
    /// The header couldn't be parsed.
    #[error("the webhook signature header is malformed")]
    Malformed,
    /// The signed timestamp is outside the allowed window.
    #[error("the webhook timestamp is outside the allowed window")]
    Expired,
    /// No signature matched.
    #[error("the webhook signature doesn't match")]
    Mismatch,
    /// The legacy header was sent but isn't accepted.
    #[error("the legacy webhook signature isn't accepted")]
    LegacyNotAllowed,
}

/// Verify a `Paystack-Signature` header and return the id of the key that matched.
///
/// `now` is the current Unix time in seconds and `tolerance` the largest allowed distance from
/// the signed timestamp, in seconds.
pub fn verify(header: &str, body: &[u8], secret: &Secret, now: i64, tolerance: u64) -> Result<String, SignatureError> {
    if header.len() > MAX_HEADER_LEN || secret.is_empty() {
        return Err(SignatureError::Malformed);
    }

    let mut timestamp = None;
    let mut signatures = Vec::new();

    for field in header.split(',') {
        let (name, value) = field.trim().split_once('=').ok_or(SignatureError::Malformed)?;

        match name {
            "t" => {
                if timestamp.is_some() || value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(SignatureError::Malformed);
                }
                timestamp = Some(value);
            }
            "v1" => {
                let (key_id, signature) = value.split_once(':').ok_or(SignatureError::Malformed)?;
                signatures.push((key_id, signature));
                if signatures.len() > MAX_SIGNATURES {
                    return Err(SignatureError::Malformed);
                }
            }
            // Paystack asks receivers to ignore fields they don't recognise.
            _ => {}
        }
    }

    let timestamp = timestamp.ok_or(SignatureError::Malformed)?;
    if signatures.is_empty() {
        return Err(SignatureError::Malformed);
    }

    let signed_at: i64 = timestamp.parse().map_err(|_| SignatureError::Malformed)?;
    if now.abs_diff(signed_at) > tolerance {
        return Err(SignatureError::Expired);
    }

    let mut mac = HmacSha512::new_from_slice(secret.expose().as_bytes()).map_err(|_| SignatureError::Malformed)?;
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);

    // Check every entry, rather than returning on the first match, so timing doesn't reveal
    // which entry matched.
    let mut matched = None;
    for (key_id, signature) in signatures {
        if signature_matches(mac.clone(), signature) && matched.is_none() {
            matched = Some(key_id.to_owned());
        }
    }

    matched.ok_or(SignatureError::Mismatch)
}

/// Verify a deprecated `X-Paystack-Signature` header, keyed with the secret key.
pub fn verify_legacy(header: &str, body: &[u8], secret_key: &Secret) -> Result<(), SignatureError> {
    if secret_key.is_empty() {
        return Err(SignatureError::Malformed);
    }

    let mut mac = HmacSha512::new_from_slice(secret_key.expose().as_bytes()).map_err(|_| SignatureError::Malformed)?;
    mac.update(body);

    if signature_matches(mac, header.trim()) {
        Ok(())
    } else {
        Err(SignatureError::Mismatch)
    }
}

/// Compare a computed MAC with a hex signature in constant time.
///
/// Only 128 lowercase hex characters are accepted, as Paystack documents.
fn signature_matches(mac: HmacSha512, signature: &str) -> bool {
    if signature.len() != SIGNATURE_HEX_LEN || !signature.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return false;
    }

    let Ok(bytes) = hex::decode(signature) else {
        return false;
    };

    // `verify_slice` compares in constant time.
    mac.verify_slice(&bytes).is_ok()
}

/// Sign a body the way Paystack does, for tests and local tooling.
///
/// Returns the full `Paystack-Signature` header value.
///
/// # Panics
///
/// Never: HMAC accepts keys of any length.
#[must_use]
pub fn sign(body: &[u8], secret: &Secret, key_id: &str, timestamp: i64) -> String {
    let mut mac = HmacSha512::new_from_slice(secret.expose().as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);

    format!("t={timestamp},v1={key_id}:{}", hex::encode(mac.finalize().into_bytes()))
}

/// Sign a body the way Paystack's deprecated header does, for tests and local tooling.
///
/// # Panics
///
/// Never: HMAC accepts keys of any length.
#[must_use]
pub fn sign_legacy(body: &[u8], secret_key: &Secret) -> String {
    let mut mac = HmacSha512::new_from_slice(secret_key.expose().as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(body);

    hex::encode(mac.finalize().into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &[u8] = br#"{"event":"charge.success","data":{"id":1}}"#;
    const NOW: i64 = 1_760_270_400;

    fn secret() -> Secret {
        Secret::new("whsec_test_secret")
    }

    #[test]
    fn a_valid_signature_passes_and_names_its_key() {
        let header = sign(BODY, &secret(), "whk_1", NOW);

        assert_eq!(verify(&header, BODY, &secret(), NOW, 300), Ok("whk_1".to_owned()));
    }

    #[test]
    fn a_changed_body_fails() {
        let header = sign(BODY, &secret(), "whk_1", NOW);
        let tampered = br#"{"event":"charge.success","data":{"id":2}}"#;

        assert_eq!(
            verify(&header, tampered, &secret(), NOW, 300),
            Err(SignatureError::Mismatch)
        );
    }

    #[test]
    fn whitespace_in_the_body_matters() {
        let header = sign(BODY, &secret(), "whk_1", NOW);
        let reformatted = br#"{"event": "charge.success","data":{"id":1}}"#;

        assert_eq!(
            verify(&header, reformatted, &secret(), NOW, 300),
            Err(SignatureError::Mismatch)
        );
    }

    #[test]
    fn the_wrong_secret_fails() {
        let header = sign(BODY, &Secret::new("whsec_other"), "whk_1", NOW);

        assert_eq!(
            verify(&header, BODY, &secret(), NOW, 300),
            Err(SignatureError::Mismatch)
        );
    }

    #[test]
    fn a_changed_timestamp_fails() {
        let header = sign(BODY, &secret(), "whk_1", NOW).replace(&format!("t={NOW}"), &format!("t={}", NOW + 1));

        assert_eq!(
            verify(&header, BODY, &secret(), NOW, 300),
            Err(SignatureError::Mismatch)
        );
    }

    #[test]
    fn old_and_future_timestamps_fail() {
        let old = sign(BODY, &secret(), "whk_1", NOW - 301);
        let future = sign(BODY, &secret(), "whk_1", NOW + 301);
        let edge = sign(BODY, &secret(), "whk_1", NOW - 300);

        assert_eq!(verify(&old, BODY, &secret(), NOW, 300), Err(SignatureError::Expired));
        assert_eq!(verify(&future, BODY, &secret(), NOW, 300), Err(SignatureError::Expired));
        assert!(verify(&edge, BODY, &secret(), NOW, 300).is_ok());
    }

    #[test]
    fn either_signature_passes_during_rotation() {
        let old = sign(BODY, &Secret::new("whsec_old"), "whk_old", NOW);
        let new = sign(BODY, &secret(), "whk_new", NOW);
        let new_v1 = new.split_once(',').unwrap().1;
        let header = format!("{old},{new_v1}");

        assert_eq!(verify(&header, BODY, &secret(), NOW, 300), Ok("whk_new".to_owned()));
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let header = format!("{},v2=future", sign(BODY, &secret(), "whk_1", NOW));

        assert!(verify(&header, BODY, &secret(), NOW, 300).is_ok());
    }

    #[test]
    fn malformed_headers_fail() {
        let valid = sign(BODY, &secret(), "whk_1", NOW);
        let signature = valid.split_once(':').unwrap().1;
        let cases = [
            String::new(),
            "garbage".to_owned(),
            format!("v1=whk_1:{signature}"),
            format!("t={NOW}"),
            format!("t=-{NOW},v1=whk_1:{signature}"),
            format!("t={NOW},t={NOW},v1=whk_1:{signature}"),
            format!("t={NOW},v1={signature}"),
            format!("t={NOW}{}", ",v1=whk:00".repeat(5)),
            "x".repeat(2000),
        ];

        for header in cases {
            assert!(
                verify(&header, BODY, &secret(), NOW, 300).is_err(),
                "accepted {header:?}"
            );
        }
    }

    #[test]
    fn uppercase_or_short_hex_fails() {
        let valid = sign(BODY, &secret(), "whk_1", NOW);

        assert_eq!(
            verify(
                &valid.to_uppercase().replace("T=", "t=").replace("V1=WHK_1", "v1=whk_1"),
                BODY,
                &secret(),
                NOW,
                300
            ),
            Err(SignatureError::Mismatch)
        );
        assert_eq!(
            verify(&valid[..valid.len() - 2], BODY, &secret(), NOW, 300),
            Err(SignatureError::Mismatch)
        );
    }

    #[test]
    fn an_empty_secret_never_verifies() {
        let header = sign(BODY, &Secret::default(), "whk_1", NOW);

        assert!(verify(&header, BODY, &Secret::default(), NOW, 300).is_err());
        assert!(verify_legacy(&sign_legacy(BODY, &Secret::default()), BODY, &Secret::default()).is_err());
    }

    #[test]
    fn legacy_signatures_verify_against_the_secret_key() {
        let key = Secret::new("sk_test_abc");
        let header = sign_legacy(BODY, &key);

        assert_eq!(verify_legacy(&header, BODY, &key), Ok(()));
        assert_eq!(verify_legacy(&header, b"{}", &key), Err(SignatureError::Mismatch));
        assert_eq!(
            verify_legacy(&header, BODY, &Secret::new("sk_test_other")),
            Err(SignatureError::Mismatch)
        );
        assert_eq!(verify_legacy("", BODY, &key), Err(SignatureError::Mismatch));
    }
}
