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
    /// `legacy_plaintext_db`, `io`, `net`, `config`, `internal`, `sdk`,
    /// and for the wall: `wall_invalid`, `wall_refused`, `wall_unreachable`,
    /// `wall_unavailable`.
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

impl From<dnsmesh_client::ClientError> for CommandError {
    fn from(err: dnsmesh_client::ClientError) -> Self {
        // Mirror the variant set in `dnsmesh_ffi::FfiError` so Tauri
        // and UniFFI consumers can share the same switch logic.
        use dnsmesh_client::ClientError as CE;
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
            CE::NoFreshPrekey { address } => {
                Self::with_details("no_fresh_prekey", message, json!({ "address": address }))
            }
            CE::Group(msg) => Self::new("group", msg),
            CE::InvalidWallPost(_) | CE::NotYourWallPost => Self::new("wall_invalid", message),
            CE::WallUsernameNotAllowed { username } => Self::with_details(
                "wall_invalid",
                format!(
                    "The username `{username}` cannot post on walls. Wall usernames use only \
                     lowercase letters, digits, dots, dashes and underscores."
                ),
                json!({ "username": username }),
            ),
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
            // No signature at all: something on the network answered in the
            // node's place. Say what to try there; the key is not the cause.
            CE::Net(dnsmesh_net::NetError::UpdateUnsigned {
                name,
                server,
                detail,
            }) => Self::with_details(
                "update_unsigned",
                format!(
                    "The answer from {server} was not signed, and DMP nodes sign every answer. \
                     Something on your network, such as your router or internet provider, is \
                     most likely answering DNS in the node's place. Try again over a VPN or \
                     another network. (What came back: {detail})"
                ),
                json!({ "server": server, "name": name }),
            ),
            CE::Net(_) | CE::Storage(_) => Self::new("io", message),
            CE::Crypto(_)
            | CE::Wall(_)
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
        Self::new("net", err.to_string())
    }
}

/// Convenience alias used by every command.
pub type CommandResult<T> = Result<T, CommandError>;

#[cfg(test)]
mod tests {
    use super::*;
    use dnsmesh_client::ClientError;
    use dnsmesh_net::NetError;

    /// The detail hickory gives for a reply with no TSIG record, as a real
    /// middlebox reply produced it.
    const UNSIGNED: &str = "UDP: unusable reply: protocol error: proto error: missing tsig \
                            from response that must be authenticated; TCP: no response after 5s";

    /// An unsigned answer points at the network, so the message says what
    /// to try there, keeps the server's own words, and does not tell the
    /// user to renew a key that is fine.
    #[test]
    fn an_unsigned_answer_points_at_the_network() {
        let err = CommandError::from(ClientError::Net(NetError::UpdateUnsigned {
            name: "id-x.dmp.example.com".into(),
            server: "192.0.2.1:53".into(),
            detail: UNSIGNED.into(),
        }));
        assert_eq!(err.kind, "update_unsigned");
        assert!(err.message.contains("VPN"), "{}", err.message);
        assert!(err.message.contains("192.0.2.1:53"), "{}", err.message);
        assert!(err.message.contains("missing tsig"), "{}", err.message);
        assert!(
            !err.message.to_lowercase().contains("renew"),
            "{}",
            err.message
        );
        let details = err.details.expect("details");
        assert_eq!(details["server"], "192.0.2.1:53");
        assert_eq!(details["name"], "id-x.dmp.example.com");
    }

    /// Other network failures keep their kind.
    #[test]
    fn other_network_failures_stay_io() {
        let err = CommandError::from(ClientError::Net(NetError::UpdateUnauthorized {
            name: "id-x.dmp.example.com".into(),
            server: "192.0.2.1:53".into(),
            detail: "unusable reply over UDP: hmac validation failure".into(),
        }));
        assert_eq!(err.kind, "io");
    }
}
