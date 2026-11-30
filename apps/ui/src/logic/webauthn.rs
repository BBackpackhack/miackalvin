//! Passkeys (WebAuthn): the JSON side of the browser ceremony.
//!
//! The server sends `webauthn-rs` challenge JSON (`{"publicKey": {...}}`)
//! whose binary fields are base64url strings; `navigator.credentials`
//! wants `BufferSource`s there, and the result has to travel back as the
//! JSON `webauthn-rs` deserialises (base64url again). The DOM glue lives in
//! [`crate::webauthn`]; everything that can be tested natively is here.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Map, Value, json};

/// Which ceremony an options object belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ceremony {
    /// `navigator.credentials.create()` (adding a passkey).
    Create,
    /// `navigator.credentials.get()` (signing in).
    Get,
}

/// JSON paths (`*` = any array index) holding base64url bytes that the
/// browser expects as buffers.
fn binary_paths(c: Ceremony) -> &'static [&'static str] {
    match c {
        Ceremony::Create => &[
            "publicKey.challenge",
            "publicKey.user.id",
            "publicKey.excludeCredentials.*.id",
        ],
        Ceremony::Get => &["publicKey.challenge", "publicKey.allowCredentials.*.id"],
    }
}

/// Is the value at `path` (segments, array indices as `*`) binary?
pub fn is_binary(c: Ceremony, path: &[&str]) -> bool {
    let joined = path.join(".");
    binary_paths(c).contains(&joined.as_str())
}

/// Adjust the server's options for an interactive, button-triggered
/// ceremony:
/// * drop `mediation` — `webauthn-rs` asks for conditional (autofill) UI on
///   discoverable logins, which never shows a prompt from a button;
/// * ask for a discoverable credential when possible (`residentKey:
///   "preferred"`), so the passkey also works for passwordless sign-in.
///   The server doesn't require one, so this can't make registration fail.
pub fn prepare_options(c: Ceremony, mut options: Value) -> Value {
    if let Some(o) = options.as_object_mut() {
        o.remove("mediation");
    }
    if c == Ceremony::Create
        && let Some(pk) = options.get_mut("publicKey").and_then(Value::as_object_mut)
    {
        let sel = pk
            .entry("authenticatorSelection")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(sel) = sel.as_object_mut()
            && sel.get("residentKey").and_then(Value::as_str) != Some("required")
        {
            sel.insert("residentKey".into(), json!("preferred"));
            sel.insert("requireResidentKey".into(), json!(false));
        }
    }
    options
}

pub fn b64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decode base64url (padded or not; plain base64 is tolerated too).
pub fn from_b64url(s: &str) -> Option<Vec<u8>> {
    let t = s.trim_end_matches('=');
    URL_SAFE_NO_PAD
        .decode(t)
        .ok()
        .or_else(|| STANDARD.decode(s).ok())
}

/// What a new credential returned (`PublicKeyCredential` +
/// `AuthenticatorAttestationResponse`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attestation {
    pub id: String,
    pub raw_id: Vec<u8>,
    pub client_data_json: Vec<u8>,
    pub attestation_object: Vec<u8>,
    pub transports: Vec<String>,
    /// `getClientExtensionResults().credProps.rk`
    pub cred_props_rk: Option<bool>,
}

/// `RegisterPublicKeyCredential` JSON for `/auth/webauthn/register/finish`.
pub fn attestation_json(a: &Attestation) -> Value {
    let mut ext = Map::new();
    if let Some(rk) = a.cred_props_rk {
        ext.insert("credProps".into(), json!({ "rk": rk }));
    }
    let transports = (!a.transports.is_empty()).then(|| {
        // Only values webauthn-rs knows; anything else would fail to parse.
        a.transports
            .iter()
            .filter(|t| matches!(t.as_str(), "usb" | "nfc" | "ble" | "internal" | "hybrid"))
            .cloned()
            .collect::<Vec<_>>()
    });
    json!({
        "id": a.id,
        "rawId": b64url(&a.raw_id),
        "type": "public-key",
        "response": {
            "attestationObject": b64url(&a.attestation_object),
            "clientDataJSON": b64url(&a.client_data_json),
            "transports": transports,
        },
        "extensions": ext,
    })
}

/// What an assertion returned (`PublicKeyCredential` +
/// `AuthenticatorAssertionResponse`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Assertion {
    pub id: String,
    pub raw_id: Vec<u8>,
    pub client_data_json: Vec<u8>,
    pub authenticator_data: Vec<u8>,
    pub signature: Vec<u8>,
    pub user_handle: Option<Vec<u8>>,
}

/// `PublicKeyCredential` JSON for `/auth/webauthn/login/finish`.
pub fn assertion_json(a: &Assertion) -> Value {
    json!({
        "id": a.id,
        "rawId": b64url(&a.raw_id),
        "type": "public-key",
        "response": {
            "authenticatorData": b64url(&a.authenticator_data),
            "clientDataJSON": b64url(&a.client_data_json),
            "signature": b64url(&a.signature),
            "userHandle": a.user_handle.as_deref().map(b64url),
        },
        "extensions": {},
    })
}

/// Why a ceremony didn't produce a credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasskeyError {
    /// No WebAuthn here (old browser, insecure context, desktop webview on
    /// another origin than the instance).
    Unsupported,
    /// The user dismissed the prompt, or it timed out.
    Cancelled,
    /// This authenticator already holds a passkey for the account.
    AlreadyRegistered,
    /// Wrong origin / relying party (instance misconfiguration).
    Security,
    Other(String),
}

impl PasskeyError {
    /// Map a `DOMException` name (and message) to an error.
    pub fn from_dom(name: &str, message: &str) -> Self {
        match name {
            "NotAllowedError" | "AbortError" => Self::Cancelled,
            "InvalidStateError" => Self::AlreadyRegistered,
            "SecurityError" => Self::Security,
            "NotSupportedError" => Self::Unsupported,
            _ if message.is_empty() => Self::Other(name.to_string()),
            _ => Self::Other(message.to_string()),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    /// Human-readable explanation.
    pub fn message(&self) -> String {
        match self {
            Self::Unsupported => crate::t!("passkey.err.unsupported").into(),
            Self::Cancelled => crate::t!("passkey.err.cancelled").into(),
            Self::AlreadyRegistered => crate::t!("passkey.err.registered").into(),
            Self::Security => crate::t!("passkey.err.security").into(),
            Self::Other(m) => crate::t!("passkey.err.other", reason = m),
        }
    }
}

/// Suggested name for a new passkey ("Chrome on Linux" → "Chrome on Linux").
pub fn default_name(device: &str) -> String {
    let n: String = device.trim().chars().take(64).collect();
    if n.is_empty() { "Passkey".into() } else { n }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_paths_cover_ids_and_challenges() {
        assert!(is_binary(Ceremony::Create, &["publicKey", "challenge"]));
        assert!(is_binary(Ceremony::Create, &["publicKey", "user", "id"]));
        assert!(is_binary(
            Ceremony::Create,
            &["publicKey", "excludeCredentials", "*", "id"]
        ));
        assert!(!is_binary(Ceremony::Create, &["publicKey", "user", "name"]));
        assert!(!is_binary(Ceremony::Create, &["publicKey", "rp", "id"]));
        assert!(is_binary(
            Ceremony::Get,
            &["publicKey", "allowCredentials", "*", "id"]
        ));
        assert!(!is_binary(Ceremony::Get, &["publicKey", "rpId"]));
        assert!(!is_binary(Ceremony::Get, &["publicKey", "user", "id"]));
    }

    #[test]
    fn options_are_prepared_for_a_button_prompt() {
        let get = json!({ "publicKey": { "challenge": "AA", "allowCredentials": [] }, "mediation": "conditional" });
        let p = prepare_options(Ceremony::Get, get);
        assert!(p.get("mediation").is_none());
        assert!(p["publicKey"].get("authenticatorSelection").is_none());

        let create = json!({ "publicKey": {
            "challenge": "AA",
            "authenticatorSelection": { "residentKey": "discouraged", "requireResidentKey": false, "userVerification": "required" }
        }});
        let p = prepare_options(Ceremony::Create, create);
        let sel = &p["publicKey"]["authenticatorSelection"];
        assert_eq!(sel["residentKey"], "preferred");
        assert_eq!(sel["requireResidentKey"], false);
        assert_eq!(sel["userVerification"], "required", "other fields kept");

        let required = json!({ "publicKey": { "authenticatorSelection": { "residentKey": "required", "requireResidentKey": true } } });
        let p = prepare_options(Ceremony::Create, required);
        assert_eq!(
            p["publicKey"]["authenticatorSelection"]["residentKey"],
            "required"
        );

        let bare = prepare_options(Ceremony::Create, json!({ "publicKey": {} }));
        assert_eq!(
            bare["publicKey"]["authenticatorSelection"]["residentKey"],
            "preferred"
        );
    }

    #[test]
    fn base64url_round_trips_and_tolerates_padding() {
        let bytes = [0u8, 255, 62, 63, 1, 2, 3];
        let s = b64url(&bytes);
        assert!(!s.contains('=') && !s.contains('+') && !s.contains('/'));
        assert_eq!(from_b64url(&s).unwrap(), bytes);
        assert_eq!(from_b64url(&format!("{s}=")).unwrap(), bytes);
        assert_eq!(from_b64url("AP8-PwECAw").unwrap(), bytes);
        assert_eq!(from_b64url("AP8+PwECAw==").unwrap(), bytes);
        assert!(from_b64url("not base64!").is_none());
    }

    #[test]
    fn credential_json_matches_webauthn_rs() {
        let a = Attestation {
            id: "cred".into(),
            raw_id: vec![1, 2],
            client_data_json: b"{}".to_vec(),
            attestation_object: vec![9],
            transports: vec!["internal".into(), "smoke-signal".into()],
            cred_props_rk: Some(true),
        };
        let j = attestation_json(&a);
        assert_eq!(j["rawId"], "AQI");
        assert_eq!(j["type"], "public-key");
        assert_eq!(j["response"]["clientDataJSON"], "e30");
        assert_eq!(j["response"]["attestationObject"], "CQ");
        assert_eq!(j["response"]["transports"], json!(["internal"]));
        assert_eq!(j["extensions"]["credProps"]["rk"], true);
        let none = attestation_json(&Attestation::default());
        assert!(none["response"]["transports"].is_null());

        let s = Assertion {
            id: "cred".into(),
            raw_id: vec![1, 2],
            client_data_json: b"{}".to_vec(),
            authenticator_data: vec![7],
            signature: vec![8],
            user_handle: Some(vec![0xff]),
        };
        let j = assertion_json(&s);
        assert_eq!(j["response"]["authenticatorData"], "Bw");
        assert_eq!(j["response"]["signature"], "CA");
        assert_eq!(j["response"]["userHandle"], "_w");
        let j = assertion_json(&Assertion::default());
        assert!(j["response"]["userHandle"].is_null());
    }

    #[test]
    fn dom_errors_map_to_friendly_kinds() {
        assert_eq!(
            PasskeyError::from_dom("NotAllowedError", "x"),
            PasskeyError::Cancelled
        );
        assert!(PasskeyError::from_dom("AbortError", "").is_cancelled());
        assert_eq!(
            PasskeyError::from_dom("InvalidStateError", ""),
            PasskeyError::AlreadyRegistered
        );
        assert_eq!(
            PasskeyError::from_dom("SecurityError", ""),
            PasskeyError::Security
        );
        assert_eq!(
            PasskeyError::from_dom("UnknownError", "boom"),
            PasskeyError::Other("boom".into())
        );
        assert!(!PasskeyError::Unsupported.message().is_empty());
        assert_eq!(default_name("  "), "Passkey");
        assert_eq!(default_name("Firefox on Linux"), "Firefox on Linux");
    }
}
