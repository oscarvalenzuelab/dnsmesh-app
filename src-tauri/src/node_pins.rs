//! Remembering which operator runs the node for a zone.
//!
//! The node an identity signs up with comes from the
//! `_dnsmesh-heartbeat.<zone>` TXT RRset, and nothing authenticates that
//! RRset: whoever can answer the query picks the node that mints the
//! identity's TSIG key and receives every publish. Each heartbeat is
//! signed by its operator's Ed25519 key, so the signature binds an
//! endpoint to a key, but anyone can make a key.
//!
//! So the app remembers the operator key the first time it signs up on a
//! zone, the way SSH remembers a host key, and asks before signing up
//! with a node whose heartbeat is signed by a different key. The first
//! sign-up on a zone is still trust on first use; this does not change
//! that.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// File under the identities root holding every pin.
pub const PINS_FILE: &str = "node_pins.json";

/// The operator remembered for one zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorPin {
    /// Hex of the operator's Ed25519 signing key.
    pub operator_spk_hex: String,
    /// The endpoint last signed up with under this pin.
    pub endpoint: String,
    /// Unix seconds when this pin was written.
    pub pinned_at: i64,
}

/// A verified, fresh heartbeat seen under the zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub endpoint: String,
    pub operator_spk_hex: String,
}

/// How a sign-up target compares with what the app remembers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OperatorStatus {
    /// No pin for this zone yet, and one key vouches for the endpoint.
    New,
    /// A fresh heartbeat signed by the pinned key names the endpoint.
    Same,
    /// The endpoint is vouched for only by a key other than the pinned one.
    Changed,
    /// No single key vouches for the endpoint.
    Unverified,
}

/// The answer the sign-up screens show, and the gate `register_tsig` uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OperatorCheck {
    pub status: OperatorStatus,
    pub zone: String,
    pub endpoint: String,
    /// The key vouching for this endpoint, when exactly one does.
    pub offered_spk_hex: Option<String>,
    pub pinned_spk_hex: Option<String>,
    pub pinned_endpoint: Option<String>,
    /// What the caller passes back as `register_tsig`'s `trust` to go ahead after
    /// a person said yes. Empty when no consent is needed.
    pub trust_token: String,
    /// [`needs_consent`], so the screens do not restate the rule.
    pub needs_consent: bool,
    /// [`consent_sentence`], shown as given.
    pub message: Option<String>,
}

/// Lower-cased, trimmed, without a trailing dot.
pub fn zone_key(zone: &str) -> String {
    zone.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// Trimmed, without a trailing `/`.
pub fn normalize_endpoint(endpoint: &str) -> String {
    endpoint.trim().trim_end_matches('/').to_string()
}

/// Compare a sign-up target against the pin and the zone's heartbeats.
pub fn judge(
    zone: &str,
    endpoint: &str,
    pin: Option<&OperatorPin>,
    candidates: &[Candidate],
) -> OperatorCheck {
    let zone = zone_key(zone);
    let endpoint = normalize_endpoint(endpoint);

    // Distinct keys whose heartbeat names this endpoint, in the order seen.
    let mut keys: Vec<&str> = Vec::new();
    for c in candidates {
        if normalize_endpoint(&c.endpoint) == endpoint
            && !c.operator_spk_hex.is_empty()
            && !keys.contains(&c.operator_spk_hex.as_str())
        {
            keys.push(&c.operator_spk_hex);
        }
    }

    let (status, offered) = match pin {
        Some(p) if keys.contains(&p.operator_spk_hex.as_str()) => {
            (OperatorStatus::Same, Some(p.operator_spk_hex.clone()))
        }
        Some(_) if keys.len() == 1 => (OperatorStatus::Changed, Some(keys[0].to_string())),
        None if keys.len() == 1 => (OperatorStatus::New, Some(keys[0].to_string())),
        _ => (OperatorStatus::Unverified, None),
    };

    let trust_token = match status {
        // Zone, key and address: a yes read about one of them is not a yes
        // for another address the same key claims, nor for another zone
        // offered the same node.
        OperatorStatus::Changed => format!(
            "{zone}|spk:{}|{endpoint}",
            offered.as_deref().unwrap_or_default()
        ),
        OperatorStatus::Unverified => format!("{zone}|endpoint:{endpoint}"),
        OperatorStatus::New | OperatorStatus::Same => String::new(),
    };

    let mut check = OperatorCheck {
        status,
        zone,
        endpoint,
        offered_spk_hex: offered,
        pinned_spk_hex: pin.map(|p| p.operator_spk_hex.clone()),
        pinned_endpoint: pin.map(|p| p.endpoint.clone()),
        trust_token,
        needs_consent: false,
        message: None,
    };
    check.needs_consent = needs_consent(&check);
    check.message = consent_sentence(&check);
    check
}

/// Whether a person has to say yes before signing up.
pub fn needs_consent(check: &OperatorCheck) -> bool {
    matches!(
        check.status,
        OperatorStatus::Changed | OperatorStatus::Unverified
    )
}

/// Whether sign-up may go ahead, given what the caller passed.
pub fn accepted(check: &OperatorCheck, trust_operator: Option<&str>) -> bool {
    if !needs_consent(check) {
        return true;
    }
    !check.trust_token.is_empty() && trust_operator == Some(check.trust_token.as_str())
}

/// The pin to write once sign-up has succeeded, if any.
pub fn pin_after_success(check: &OperatorCheck, now: i64) -> Option<OperatorPin> {
    if check.status == OperatorStatus::Unverified {
        return None;
    }
    check.offered_spk_hex.as_ref().map(|spk| OperatorPin {
        operator_spk_hex: spk.clone(),
        endpoint: check.endpoint.clone(),
        pinned_at: now,
    })
}

/// One sentence for the sign-up screen, or `None` when nothing is wrong.
pub fn consent_sentence(check: &OperatorCheck) -> Option<String> {
    match check.status {
        OperatorStatus::New | OperatorStatus::Same => None,
        OperatorStatus::Changed => Some(format!(
            "The record that points to {} is signed by a different operator key \
             than the one this app signed up with on {} before. That happens when \
             an operator replaces its key, and also when someone answers DNS for {} \
             in its place. Only go ahead if the operator told you the key changed.",
            check.endpoint, check.zone, check.zone
        )),
        OperatorStatus::Unverified => Some(format!(
            "No single operator key vouches for {} under {}, so the app cannot \
             tell who runs it. Only go ahead if you know this address belongs \
             to the operator you mean.",
            check.endpoint, check.zone
        )),
    }
}

/// Pins on disk, keyed by [`zone_key`].
pub struct PinStore {
    path: PathBuf,
}

impl PinStore {
    pub fn at_root(root: &Path) -> Self {
        Self {
            path: root.join(PINS_FILE),
        }
    }

    /// Every pin. A missing file is no pins; an unreadable one is an error,
    /// never "no pins", because no pins would turn every changed operator
    /// into a new one.
    pub fn load(&self) -> std::io::Result<BTreeMap<String, OperatorPin>> {
        let bytes = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(e),
        };
        serde_json::from_slice(&bytes).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{} is not readable: {e}", self.path.display()),
            )
        })
    }

    pub fn get(&self, zone: &str) -> std::io::Result<Option<OperatorPin>> {
        Ok(self.load()?.remove(&zone_key(zone)))
    }

    pub fn put(&self, zone: &str, pin: OperatorPin) -> std::io::Result<()> {
        // One writer at a time: two sign-ups finishing together would each
        // load the same map and the second rename would drop the first's
        // zone, leaving it open to a silent first use again.
        static WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = WRITE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut all = self.load()?;
        all.insert(zone_key(zone), pin);
        let bytes = serde_json::to_vec_pretty(&all).map_err(std::io::Error::other)?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aa";
    const B: &str = "bb";
    const EP: &str = "https://dmp.dnsmesh.io";
    const EP2: &str = "https://evil.example";

    fn cand(endpoint: &str, spk: &str) -> Candidate {
        Candidate {
            endpoint: endpoint.to_string(),
            operator_spk_hex: spk.to_string(),
        }
    }

    fn pin(spk: &str, endpoint: &str) -> OperatorPin {
        OperatorPin {
            operator_spk_hex: spk.to_string(),
            endpoint: endpoint.to_string(),
            pinned_at: 1,
        }
    }

    #[test]
    fn first_sign_up_with_one_key_is_new_and_needs_no_consent() {
        let c = judge("dmp.dnsmesh.io", EP, None, &[cand(EP, A)]);
        assert_eq!(c.status, OperatorStatus::New);
        assert_eq!(c.offered_spk_hex.as_deref(), Some(A));
        assert!(!needs_consent(&c));
        assert!(accepted(&c, None));
        assert_eq!(
            pin_after_success(&c, 7),
            Some(OperatorPin {
                operator_spk_hex: A.into(),
                endpoint: EP.into(),
                pinned_at: 7,
            })
        );
    }

    #[test]
    fn pinned_key_vouching_for_the_endpoint_is_same() {
        let p = pin(A, EP);
        let c = judge("dmp.dnsmesh.io", EP, Some(&p), &[cand(EP, A)]);
        assert_eq!(c.status, OperatorStatus::Same);
        assert!(accepted(&c, None));
    }

    #[test]
    fn a_different_key_for_a_pinned_zone_is_changed_and_refused_without_consent() {
        let p = pin(A, EP);
        let c = judge("dmp.dnsmesh.io", EP2, Some(&p), &[cand(EP2, B)]);
        assert_eq!(c.status, OperatorStatus::Changed);
        assert_eq!(c.offered_spk_hex.as_deref(), Some(B));
        assert_eq!(c.pinned_spk_hex.as_deref(), Some(A));
        assert!(needs_consent(&c));
        assert!(!accepted(&c, None));
        assert!(
            !accepted(&c, Some(&c.trust_token.replace("spk:bb", "spk:aa"))),
            "the old key's token must not unlock the new one"
        );
        assert!(
            !accepted(&c, Some("spk:bb")),
            "a token must name the endpoint too"
        );
        assert!(!accepted(&c, Some("")), "an empty token is not consent");
        assert!(accepted(&c, Some(&c.trust_token)));
        assert_eq!(pin_after_success(&c, 9).unwrap().operator_spk_hex, B);
    }

    #[test]
    fn the_same_endpoint_signed_by_a_new_key_is_changed() {
        // The attack is not only a new address: a forged heartbeat can
        // keep the real address and swap the key, ready to move it later.
        let p = pin(A, EP);
        let c = judge("dmp.dnsmesh.io", EP, Some(&p), &[cand(EP, B)]);
        assert_eq!(c.status, OperatorStatus::Changed);
    }

    #[test]
    fn the_pinned_key_moving_to_a_new_endpoint_is_same_and_repins_the_endpoint() {
        let p = pin(A, EP);
        let c = judge("dmp.dnsmesh.io", EP2, Some(&p), &[cand(EP2, A)]);
        assert_eq!(c.status, OperatorStatus::Same);
        assert_eq!(pin_after_success(&c, 3).unwrap().endpoint, EP2);
    }

    #[test]
    fn the_pinned_endpoint_with_no_heartbeat_is_unverified() {
        // An address is not proof: whoever holds it now may not be the
        // operator who held it when it was pinned. Only a fresh heartbeat
        // signed by the pinned key vouches for it.
        let p = pin(A, EP);
        let c = judge("dmp.dnsmesh.io", "https://dmp.dnsmesh.io/", Some(&p), &[]);
        assert_eq!(c.status, OperatorStatus::Unverified);
        assert_eq!(pin_after_success(&c, 3), None);
    }

    #[test]
    fn a_changed_key_token_does_not_unlock_another_endpoint_of_that_key() {
        let p = pin(A, EP);
        let both = [cand(EP2, B), cand("https://third.example", B)];
        let first = judge("z", EP2, Some(&p), &both);
        let other = judge("z", "https://third.example", Some(&p), &both);
        assert_eq!(other.status, OperatorStatus::Changed);
        assert!(!accepted(&other, Some(&first.trust_token)));
    }

    #[test]
    fn a_token_for_one_zone_does_not_unlock_another() {
        // Two identities on two zones can be offered the same address and
        // the same new key; a yes read for one zone is not a yes for the other.
        let p = pin(A, EP);
        let one = judge("one.example", EP2, Some(&p), &[cand(EP2, B)]);
        let two = judge("two.example", EP2, Some(&p), &[cand(EP2, B)]);
        assert!(!accepted(&two, Some(&one.trust_token)));
        let one = judge("one.example", EP2, None, &[]);
        let two = judge("two.example", EP2, None, &[]);
        assert!(!accepted(&two, Some(&one.trust_token)));
    }

    #[test]
    fn concurrent_puts_keep_every_zone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let root = root.clone();
                std::thread::spawn(move || {
                    PinStore::at_root(&root)
                        .put(&format!("z{i}.example"), pin(A, EP))
                        .unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(PinStore::at_root(&root).load().unwrap().len(), 16);
    }

    #[test]
    fn an_endpoint_no_heartbeat_vouches_for_is_unverified() {
        let c = judge("dmp.dnsmesh.io", EP2, None, &[cand(EP, A)]);
        assert_eq!(c.status, OperatorStatus::Unverified);
        assert!(!accepted(&c, None));
        assert!(accepted(&c, Some(&c.trust_token)));
        assert_eq!(
            pin_after_success(&c, 3),
            None,
            "nothing to pin without a key"
        );

        let p = pin(A, EP);
        let c = judge("dmp.dnsmesh.io", EP2, Some(&p), &[]);
        assert_eq!(c.status, OperatorStatus::Unverified);
    }

    #[test]
    fn two_keys_claiming_one_endpoint_on_a_new_zone_is_unverified() {
        // Pinning either would let the other's holder look like a change,
        // or worse, look like the same operator later.
        let c = judge("dmp.dnsmesh.io", EP, None, &[cand(EP, A), cand(EP, B)]);
        assert_eq!(c.status, OperatorStatus::Unverified);
        assert_eq!(c.offered_spk_hex, None);
    }

    #[test]
    fn a_pinned_key_among_several_for_the_endpoint_is_same() {
        let p = pin(A, EP);
        let c = judge("dmp.dnsmesh.io", EP, Some(&p), &[cand(EP, B), cand(EP, A)]);
        assert_eq!(c.status, OperatorStatus::Same);
        assert_eq!(c.offered_spk_hex.as_deref(), Some(A));
    }

    #[test]
    fn an_unverified_token_names_the_endpoint_so_it_cannot_unlock_another() {
        let c1 = judge("dmp.dnsmesh.io", EP2, None, &[]);
        let c2 = judge("dmp.dnsmesh.io", "https://other.example", None, &[]);
        assert!(!accepted(&c2, Some(&c1.trust_token)));
    }

    #[test]
    fn zone_and_endpoint_compare_loosely() {
        assert_eq!(zone_key(" DMP.dnsmesh.IO. "), "dmp.dnsmesh.io");
        assert_eq!(
            normalize_endpoint(" https://x.example/ "),
            "https://x.example"
        );
        let p = pin(A, EP);
        let c = judge(
            "DMP.dnsmesh.io.",
            "https://dmp.dnsmesh.io/",
            Some(&p),
            &[cand(EP, A)],
        );
        assert_eq!(c.status, OperatorStatus::Same);
        assert_eq!(c.zone, "dmp.dnsmesh.io");
    }

    #[test]
    fn only_changed_and_unverified_have_a_sentence() {
        let p = pin(A, EP);
        assert_eq!(
            consent_sentence(&judge("z", EP, None, &[cand(EP, A)])),
            None
        );
        assert_eq!(
            consent_sentence(&judge("z", EP, Some(&p), &[cand(EP, A)])),
            None
        );
        let changed = consent_sentence(&judge("z", EP2, Some(&p), &[cand(EP2, B)])).unwrap();
        assert!(changed.contains(EP2), "{changed}");
        let unverified = consent_sentence(&judge("z", EP2, None, &[])).unwrap();
        assert!(unverified.contains(EP2), "{unverified}");
        assert_ne!(changed, unverified);
    }

    #[test]
    fn the_check_carries_its_own_verdict_and_sentence_for_the_screens() {
        // The screens show these as given, so the rule lives in one place.
        let p = pin(A, EP);
        for c in [
            judge("z", EP, None, &[cand(EP, A)]),
            judge("z", EP2, Some(&p), &[cand(EP2, B)]),
            judge("z", EP2, None, &[]),
        ] {
            assert_eq!(c.needs_consent, needs_consent(&c));
            assert_eq!(c.message, consent_sentence(&c));
        }
        let changed = judge("z", EP2, Some(&p), &[cand(EP2, B)]);
        let json = serde_json::to_value(&changed).unwrap();
        assert_eq!(json["status"], "changed");
        assert_eq!(json["needs_consent"], true);
        assert!(json["message"].as_str().unwrap().contains(EP2));
    }

    #[test]
    fn store_round_trips_and_keys_by_zone() {
        let dir = tempfile::tempdir().unwrap();
        let store = PinStore::at_root(dir.path());
        assert_eq!(store.get("dmp.dnsmesh.io").unwrap(), None);
        store.put("DMP.dnsmesh.io.", pin(A, EP)).unwrap();
        assert_eq!(store.get("dmp.dnsmesh.io").unwrap(), Some(pin(A, EP)));
        store.put("other.example", pin(B, EP2)).unwrap();
        assert_eq!(store.load().unwrap().len(), 2);
        assert_eq!(store.get("dmp.dnsmesh.io").unwrap(), Some(pin(A, EP)));
    }

    #[test]
    fn a_corrupt_store_is_an_error_not_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(PINS_FILE), b"{not json").unwrap();
        let store = PinStore::at_root(dir.path());
        assert!(store.load().is_err());
        assert!(store.get("dmp.dnsmesh.io").is_err());
    }
}
