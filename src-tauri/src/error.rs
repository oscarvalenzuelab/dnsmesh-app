//! Error type surfaced to JavaScript via the Tauri command boundary.
//!
//! [`dnsmesh_client::ClientError`] and `anyhow::Error` are not directly
//! serialisable, so every command funnels through [`CommandError`].
//! The `kind` discriminant mirrors `dnsmesh_ffi::FfiError` so Tauri and
//! UniFFI consumers can share the same switch logic. Construction is
//! via `From` impls so commands can `?` SDK errors freely.

use serde::Serialize;
use serde_json::{Value as JsonValue, json};

/// Error envelope returned by every Tauri command.
#[derive(Debug, Clone, Serialize)]
pub struct CommandError {
    /// Stable kind string the UI switches on. One of: `validation`,
    /// `not_initialized`, `publish_unconfigured`, `invalid_config`,
    /// `contact_not_found`, `no_record_found`, `verify_failed`,
    /// `publish_failed`, `wrong_passphrase`, `verifier_unpinned`,
    /// `legacy_plaintext_db`, `tsig_rejected`, `update_unsigned`, `io`,
    /// `net`, `config`, `internal`, `sdk`.
    pub kind: String,
    /// Human-readable message. Safe to render verbatim.
    pub message: String,
    /// Optional structured payload mirroring the FFI variant fields,
    /// e.g. `{ "username": "alice" }` for `contact_not_found`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<JsonValue>,
}

impl CommandError {
    pub fn new(kind: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(
        kind: impl Into<String>,
        message: impl Into<String>,
        details: JsonValue,
    ) -> Self {
        Self {
            kind: kind.into(),
            message: message.into(),
            details: Some(details),
        }
    }

    pub fn not_initialized() -> Self {
        Self::new(
            "not_initialized",
            "no identity is unlocked — call init_or_unlock first",
        )
    }
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

impl std::error::Error for CommandError {}

/// Why a DNS UPDATE the server answered did not go through, when the
/// answer itself says something the person can act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpdateRefusal {
    /// The node refused the TSIG key: NOTAUTH, BADKEY or BADSIG as a plain
    /// RCODE, or a signed RFC 8945 error record that hickory rejects as a
    /// failed or wrong-key MAC. Renewing the key is the fix.
    KeyRejected,
    /// The answer carried no TSIG at all. DMP nodes sign every answer to
    /// a signed UPDATE, including rejections (since DNSMeshProtocol #189,
    /// which answers a failed TSIG with an RFC 8945 error record), so this
    /// is most likely something on the path answering port 53 in the
    /// node's place: an ISP or router transparent DNS proxy answers an
    /// UPDATE with an unsigned NOTIMP. A new key would not help.
    Unsigned,
}

/// Classify the RCODE text of a [`dnsmesh_net::NetError::UpdateRejected`].
/// BADTIME, scope refusals and transport faults are `None`: renewing the
/// key does not fix them and the existing message already names them.
pub(crate) fn classify_update_refusal(rcode: &str) -> Option<UpdateRefusal> {
    let rcode = rcode.to_ascii_lowercase();
    if rcode.starts_with("unusable reply") {
        if rcode.contains("missing tsig") {
            return Some(UpdateRefusal::Unsigned);
        }
        // hickory's TSIG verification errors for a signed rejection.
        let key_failure = ["hmac validation failure", "wrong key"]
            .iter()
            .any(|marker| rcode.contains(marker));
        return key_failure.then_some(UpdateRefusal::KeyRejected);
    }
    // hickory's names for NOTAUTH, BADKEY and BADSIG.
    ["not authorized", "key not recognized", "tsig failure"]
        .iter()
        .any(|name| rcode == *name)
        .then_some(UpdateRefusal::KeyRejected)
}

/// A [`CommandError`] that names the fix for a refused DNS UPDATE, or
/// `None` when the refusal is not one [`classify_update_refusal`] knows.
/// The server's own words stay at the end and in `details`.
fn update_refusal(err: &dnsmesh_net::NetError) -> Option<CommandError> {
    let dnsmesh_net::NetError::UpdateRejected {
        name,
        server,
        rcode,
    } = err
    else {
        return None;
    };
    let details = json!({ "server": server, "name": name, "rcode": rcode });
    Some(match classify_update_refusal(rcode)? {
        UpdateRefusal::KeyRejected => CommandError::with_details(
            "tsig_rejected",
            format!(
                "{server} did not accept this identity's publishing key. It has most \
                 likely expired or been revoked: renew the key, then publish again. \
                 (The server answered: {rcode})"
            ),
            details,
        ),
        UpdateRefusal::Unsigned => CommandError::with_details(
            "update_unsigned",
            format!(
                "The answer from {server} was not signed, and DMP nodes sign every \
                 answer to a signed update. Something on your network, such as your \
                 router or internet provider, is most likely answering DNS in the \
                 node's place. Try publishing over a VPN or another network. \
                 (The server answered: {rcode})"
            ),
            details,
        ),
    })
}

impl From<dnsmesh_client::ClientError> for CommandError {
    fn from(err: dnsmesh_client::ClientError) -> Self {
        // Mirror the variant set in `dnsmesh_ffi::FfiError` so Tauri
        // and UniFFI consumers can share the same switch logic.
        use dnsmesh_client::ClientError as CE;
        if let CE::Net(net) = &err
            && let Some(refused) = update_refusal(net)
        {
            return refused;
        }
        let message = err.to_string();
        match err {
            CE::InvalidConfig(msg) => Self::new("invalid_config", msg),
            CE::InvalidAddress { address } => Self::with_details(
                "invalid_config",
                format!("invalid address `{address}`: must be in the form user@host"),
                json!({ "address": address }),
            ),
            CE::ContactNotFound { username } => Self::with_details(
                "contact_not_found",
                format!("contact `{username}` is not pinned"),
                json!({ "username": username }),
            ),
            CE::AmbiguousContact {
                username,
                addresses,
            } => Self::with_details(
                "ambiguous_contact",
                format!(
                    "more than one contact is called `{username}`: {}",
                    addresses.join(", ")
                ),
                json!({ "username": username, "addresses": addresses }),
            ),
            CE::Group(msg) => Self::new("group", msg),
            CE::NoRecordFound { name } => Self::with_details(
                "no_record_found",
                format!("dns record not found at `{name}`"),
                json!({ "name": name }),
            ),
            CE::VerifyFailed { name } => Self::with_details(
                "verify_failed",
                format!("record at `{name}` failed verification"),
                json!({ "name": name }),
            ),
            CE::PublishFailed { kind, name } => Self::with_details(
                "publish_failed",
                format!("publish failed for {kind} at {name}"),
                json!({ "publish_kind": kind, "name": name }),
            ),
            // A database written before at-rest encryption cannot be opened
            // by this build and has no in-place upgrade path, so it needs a
            // kind of its own: the UI has to say "re-create this identity"
            // rather than treat it as a transient I/O problem the user could
            // retry, or as a passphrase they could correct.
            CE::Storage(dnsmesh_storage::StorageError::LegacyPlaintextDatabase { ref path }) => {
                Self::with_details(
                    "legacy_plaintext_db",
                    message.clone(),
                    json!({ "path": path }),
                )
            }
            CE::Net(_) | CE::Storage(_) => Self::new("io", message),
            CE::Crypto(_)
            | CE::Identity(_)
            | CE::Prekey(_)
            | CE::Manifest(_)
            | CE::Erasure(_)
            | CE::Chunking(_) => Self::new("internal", message),
        }
    }
}

impl From<anyhow::Error> for CommandError {
    fn from(err: anyhow::Error) -> Self {
        Self::new("internal", format!("{err:#}"))
    }
}

impl From<std::io::Error> for CommandError {
    fn from(err: std::io::Error) -> Self {
        Self::new("io", err.to_string())
    }
}

impl From<serde_yaml::Error> for CommandError {
    fn from(err: serde_yaml::Error) -> Self {
        Self::new("config", err.to_string())
    }
}

impl From<dnsmesh_net::NetError> for CommandError {
    fn from(err: dnsmesh_net::NetError) -> Self {
        update_refusal(&err).unwrap_or_else(|| Self::new("net", err.to_string()))
    }
}

/// Convenience alias used by every command.
pub type CommandResult<T> = Result<T, CommandError>;

#[cfg(test)]
mod tests {
    use super::*;
    use dnsmesh_net::NetError;

    fn rejected(rcode: &str) -> NetError {
        NetError::UpdateRejected {
            name: "id-72be077335bba5cc.dmp.example.com".into(),
            server: "192.0.2.1:53".into(),
            rcode: rcode.into(),
        }
    }

    /// What the SDK reported when an ISP's transparent DNS proxy answered
    /// the UPDATE with an unsigned NOTIMP. Taken from a real failed
    /// publish; a freshly registered key got the same answer.
    const UNSIGNED_REPLY: &str = "unusable reply over TCP: protocol error: proto error: \
                                  missing tsig from response that must be authenticated";

    #[test]
    fn an_unsigned_answer_points_at_the_network_not_the_key() {
        for rcode in [
            UNSIGNED_REPLY,
            "unusable reply over UDP: proto error: missing tsig from response that must be authenticated",
        ] {
            let err = CommandError::from(rejected(rcode));
            assert_eq!(err.kind, "update_unsigned", "{rcode}");
            assert!(err.message.contains("VPN"), "{}", err.message);
            assert!(!err.message.contains("renew"), "{}", err.message);
            assert!(
                err.message.contains(rcode),
                "server words kept: {}",
                err.message
            );
            assert_eq!(err.details.as_ref().unwrap()["rcode"], rcode);
        }
    }

    #[test]
    fn key_refusals_are_tsig_rejected() {
        for rcode in [
            "Not authorized",
            "Key not recognized",
            "TSIG Failure",
            // A signed RFC 8945 error record that fails verification.
            "unusable reply over UDP: proto error: hmac validation failure",
            "unusable reply over TCP: proto error: Tsig key wrong key error",
        ] {
            let err = CommandError::from(rejected(rcode));
            assert_eq!(err.kind, "tsig_rejected", "{rcode}");
            assert!(err.message.contains("renew the key"), "{}", err.message);
            assert!(
                err.message.contains(rcode),
                "server words kept: {}",
                err.message
            );
        }
    }

    #[test]
    fn other_refusals_stay_as_they_were() {
        // Clock skew, scope and transport problems are not fixed by a new key.
        for rcode in [
            "Signature out of time window",
            "Query Refused",
            "Name not in zone",
            "Not Implemented",
            "Server Failure",
            "unusable reply over UDP: io error: connection reset",
        ] {
            assert_eq!(classify_update_refusal(rcode), None, "{rcode}");
            assert_eq!(CommandError::from(rejected(rcode)).kind, "net", "{rcode}");
        }
        let silent = NetError::UpdateNoResponse {
            name: "n".into(),
            server: "s".into(),
            tried: "UDP: no response after 5s".into(),
        };
        assert_eq!(CommandError::from(silent).kind, "net");
    }

    #[test]
    fn client_errors_carry_the_refusal_through() {
        let wrap = |rcode| CommandError::from(dnsmesh_client::ClientError::Net(rejected(rcode)));
        assert_eq!(wrap(UNSIGNED_REPLY).kind, "update_unsigned");
        assert_eq!(wrap("Key not recognized").kind, "tsig_rejected");
        assert_eq!(
            wrap("Query Refused").kind,
            "io",
            "unrelated network errors keep their old kind"
        );
    }
}
