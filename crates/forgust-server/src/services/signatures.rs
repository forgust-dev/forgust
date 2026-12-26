//! Signed commits: the OpenPGP or SSH signature in a commit's
//! `gpgsig` header, checked against the keys users registered (GPG keys, and
//! their SSH keys whose `usage_type` includes signing, as in GitLab).
//!
//! A commit is **verified** when the signature is good, the key belongs to a
//! user, and the committer email is that user's confirmed address (and, for
//! OpenPGP, one of the key's own user IDs).

use forgust_db::users::User;
use serde::Serialize;
use utoipa::ToSchema;

use crate::state::AppState;

/// What a commit's signature says.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq)]
pub struct Verification {
    /// `PGP`, `SSH` or `X509`.
    pub signature_type: String,
    /// `verified`; `unverified` (good signature, but the committer email is not
    /// the key owner's confirmed address, or the key was revoked, or had expired
    /// when it signed); `unknown_key` (no user registered
    /// the key for signing); `bad_signature`; `unsupported` (X.509).
    pub verification_status: String,
    /// The key's fingerprint (OpenPGP: primary key, hex; SSH: `SHA256:...`).
    pub key_fingerprint: Option<String>,
    /// The key owner's username, when the key is registered.
    pub signer: Option<String>,
    /// Forgust made the commit (a merge, an edit in the browser) and signed it.
    pub by_forgust: bool,
    /// The key has expired. What it signed stays verified, but a push rule
    /// requiring signed commits no longer takes it: a signature carries no
    /// trusted time (SSH's none, OpenPGP's the signer's word) that would tell
    /// the commits signed before from those after.
    #[serde(skip)]
    pub key_expired: bool,
    /// The OpenPGP key was revoked by its owner.
    #[serde(skip)]
    pub key_revoked: bool,
}

impl Verification {
    pub fn verified(&self) -> bool {
        self.verification_status == "verified"
    }
}

/// A commit object split for verification.
struct Signed {
    kind: &'static str,
    signature: String,
    /// The commit as signed: without its `gpgsig` header.
    payload: Vec<u8>,
    committer_email: String,
}

/// Find the signature header (and the committer) in a raw commit object.
fn split(raw: &[u8]) -> Option<Signed> {
    let header_end = raw.windows(2).position(|w| w == b"\n\n").map(|i| i + 1).unwrap_or(raw.len());
    let (headers, rest) = raw.split_at(header_end);
    let mut payload = Vec::with_capacity(raw.len());
    let mut signature: Option<String> = None;
    let mut committer_email = String::new();
    // git reads the signature of the repository's hash: `gpgsig` in SHA-1,
    // `gpgsig-sha256` in SHA-256, told here by the commit's tree id. A commit
    // may hold both (git's interop mode): neither is signed.
    let tree_id = headers.strip_prefix(b"tree ").and_then(|t| t.split(|b| *b == b'\n').next()).unwrap_or_default();
    let sha256 = forgust_storage::ObjectFormat::of_oid(&String::from_utf8_lossy(tree_id)) == Some(forgust_storage::ObjectFormat::Sha256);
    let (ours, other): (&[u8], &[u8]) = if sha256 { (b"gpgsig-sha256 ", b"gpgsig ") } else { (b"gpgsig ", b"gpgsig-sha256 ") };
    // in a signature header (its lines are not signed): Some(true) in the one checked
    let mut in_sig: Option<bool> = None;
    for line in headers.split_inclusive(|b| *b == b'\n') {
        if let Some(ours) = in_sig
            && line.first() == Some(&b' ')
        {
            if ours && let Some(s) = signature.as_mut() {
                s.push_str(&String::from_utf8_lossy(&line[1..]));
            }
            continue;
        }
        in_sig = None;
        if let Some(sig) = line.strip_prefix(ours) {
            signature = Some(String::from_utf8_lossy(sig).into_owned());
            in_sig = Some(true);
            continue;
        }
        if line.starts_with(other) {
            in_sig = Some(false);
            continue;
        }
        if let Some(c) = line.strip_prefix(b"committer ") {
            let c = String::from_utf8_lossy(c);
            if let (Some(a), Some(b)) = (c.find('<'), c.find('>')) {
                committer_email = c[a + 1..b].trim().to_string();
            }
        }
        payload.extend_from_slice(line);
    }
    payload.extend_from_slice(rest);
    let signature = signature?;
    let kind = if signature.contains("BEGIN PGP SIGNATURE") {
        "PGP"
    } else if signature.contains("BEGIN SSH SIGNATURE") {
        "SSH"
    } else {
        "X509"
    };
    Some(Signed { kind, signature, payload, committer_email })
}

/// The committer's address is a confirmed one of `user` (its own or an
/// extra one). Unsure (the database did not answer): no.
async fn owns_email(state: &AppState, user: Option<&User>, email: &str) -> bool {
    match user {
        // most commits carry the account's own address: no query for those
        Some(u) if u.email_verified() && u.email.eq_ignore_ascii_case(email) => true,
        Some(u) => forgust_db::user_emails::owns(&state.db, u.id, email).await.unwrap_or(false),
        None => false,
    }
}

/// The keys Forgust signed commits with, read once for all the commits to check.
pub struct ForgustKeys(std::collections::HashSet<String>);

impl ForgustKeys {
    pub async fn load(state: &AppState) -> ForgustKeys {
        // unsure (the database did not answer): none
        ForgustKeys(forgust_db::commit_signing_keys::all(&state.db).await.unwrap_or_default().into_iter().collect())
    }
}

/// Check a raw commit's signature. None: the commit is not signed.
pub async fn verify(state: &AppState, ours: &ForgustKeys, raw: &[u8]) -> Option<Verification> {
    let s = split(raw)?;
    let mut v = Verification {
        signature_type: s.kind.to_string(),
        verification_status: "bad_signature".into(),
        key_fingerprint: None,
        signer: None,
        by_forgust: false,
        key_expired: false,
        key_revoked: false,
    };
    match s.kind {
        "PGP" => verify_pgp(state, &s, &mut v).await,
        "SSH" => verify_ssh(state, ours, &s, &mut v).await,
        _ => v.verification_status = "unsupported".into(),
    }
    Some(v)
}

/// When an OpenPGP key ends (seconds since 1970), and whether it was revoked. The library checks
/// that signatures match, not what they say of the key. `subkey`: the one that signed, if not the
/// primary key; it ends with the primary key at the latest.
fn pgp_validity(key: &pgp::composed::SignedPublicKey, subkey: Option<&pgp::composed::SignedPublicSubKey>) -> (Option<u64>, bool) {
    use pgp::packet::{Signature, SignatureType};
    use pgp::types::{KeyDetails, Timestamp};
    // the newest of a key's own signatures says when it ends
    fn end<'a>(created: Timestamp, signatures: impl Iterator<Item = &'a Signature>) -> Option<u64> {
        let newest = signatures.max_by_key(|s| s.created().map(|t| t.as_secs()))?;
        let lasts = newest.key_expiration_time()?.as_secs()?;
        Some(u64::from(created.as_secs()) + u64::from(lasts))
    }
    let details = &key.details;
    let own = details.users.iter().flat_map(|u| &u.signatures).chain(&details.direct_signatures);
    let own = own.filter(|s| s.typ() != Some(SignatureType::CertRevocation));
    let mut ends = end(key.primary_key.created_at(), own);
    let mut revoked = !details.revocation_signatures.is_empty();
    if let Some(k) = subkey {
        let bindings = k.signatures.iter().filter(|s| s.typ() == Some(SignatureType::SubkeyBinding));
        ends = [ends, end(k.key.created_at(), bindings)].into_iter().flatten().min();
        revoked |= k.signatures.iter().any(|s| s.typ() == Some(SignatureType::SubkeyRevocation));
    }
    (ends, revoked)
}

async fn verify_pgp(state: &AppState, s: &Signed, v: &mut Verification) {
    use pgp::composed::{Deserializable, DetachedSignature, SignedPublicKey};
    use pgp::types::KeyDetails;
    let Ok((sig, _)) = DetachedSignature::from_armor_single(std::io::Cursor::new(s.signature.as_bytes())) else { return };
    let mut issuers: Vec<String> = sig.signature.issuer_key_id().iter().map(|k| hex::encode_upper(k.as_ref())).collect();
    for fp in sig.signature.issuer_fingerprint() {
        let b = fp.as_bytes();
        if b.len() >= 8 {
            issuers.push(hex::encode_upper(&b[b.len() - 8..]));
        }
    }
    v.verification_status = "unknown_key".into();
    for issuer in issuers {
        let Ok(Some(row)) = forgust_db::gpg_keys::by_key_id(&state.db, &issuer).await else { continue };
        let Ok((key, _)) = SignedPublicKey::from_armor_single(std::io::Cursor::new(row.armored.as_bytes())) else { continue };
        v.key_fingerprint = Some(row.fingerprint.clone());
        let by = if hex::encode_upper(key.primary_key.legacy_key_id().as_ref()) == issuer {
            sig.verify(&key.primary_key, &s.payload).is_ok().then_some(None)
        } else {
            key.public_subkeys
                .iter()
                .filter(|k| hex::encode_upper(k.key.legacy_key_id().as_ref()) == issuer)
                .find(|k| sig.verify(&k.key, &s.payload).is_ok())
                .map(Some)
        };
        let Some(subkey) = by else {
            v.verification_status = "bad_signature".into();
            return;
        };
        let (ends, revoked) = pgp_validity(&key, subkey);
        v.key_revoked = revoked;
        v.key_expired = ends.is_some_and(|t| t as i64 <= chrono::Utc::now().timestamp());
        // (a signature that does not say when it was made: as if made now)
        let in_time = match (ends, sig.signature.created()) {
            (Some(end), Some(at)) => u64::from(at.as_secs()) < end,
            _ => !v.key_expired,
        };
        let user = forgust_db::users::find(&state.db, row.user_id).await.ok().flatten();
        v.signer = user.as_ref().map(|u| u.username.clone());
        let email = s.committer_email.to_ascii_lowercase();
        let theirs = row.emails.contains(&email) && owns_email(state, user.as_ref(), &email).await;
        v.verification_status = if theirs && in_time && !revoked { "verified" } else { "unverified" }.into();
        return;
    }
}

async fn verify_ssh(state: &AppState, ours: &ForgustKeys, s: &Signed, v: &mut Verification) {
    use russh::keys::ssh_key::{HashAlg, PublicKey, SshSig};
    let Ok(sig) = SshSig::from_pem(s.signature.trim()) else { return };
    let key = PublicKey::from(sig.public_key().clone());
    let fp = key.fingerprint(HashAlg::Sha256).to_string();
    v.key_fingerprint = Some(fp.clone());
    if key.verify(super::commit_signing::NAMESPACE, &s.payload, &sig).is_err() {
        return;
    }
    // before the users' keys: nobody takes Forgust's for theirs by adding it to their profile
    if ours.0.contains(&fp) {
        v.by_forgust = true;
        v.verification_status = "verified".into();
        return;
    }
    let row = forgust_db::ssh_keys::find_including_expired(&state.db, &fp).await.ok().flatten().filter(|k| k.for_signing());
    let Some((user_id, expires_at)) = row.and_then(|k| Some((k.user_id?, k.expires_at))) else {
        v.verification_status = "unknown_key".into();
        return;
    };
    v.key_expired = expires_at.is_some_and(|t| t <= chrono::Utc::now());
    let user = forgust_db::users::find(&state.db, user_id).await.ok().flatten();
    v.signer = user.as_ref().map(|u| u.username.clone());
    v.verification_status = if owns_email(state, user.as_ref(), &s.committer_email).await { "verified" } else { "unverified" }.into();
}

/// An uploaded OpenPGP public key: (fingerprint, key ids, emails), or why not.
pub fn parse_gpg_key(armored: &str) -> Result<(String, Vec<String>, Vec<String>), String> {
    use pgp::composed::{Deserializable, SignedPublicKey};
    use pgp::types::KeyDetails;
    if armored.contains("PRIVATE KEY BLOCK") {
        return Err("that is a private key: paste the public key (gpg --armor --export <id>)".into());
    }
    let (key, _) = SignedPublicKey::from_armor_single(std::io::Cursor::new(armored.trim().as_bytes()))
        .map_err(|_| "not an armored OpenPGP public key (gpg --armor --export <id>)".to_string())?;
    key.verify_bindings().map_err(|_| "the key's self-signatures do not verify".to_string())?;
    let fingerprint = format!("{:X}", key.primary_key.fingerprint());
    let mut ids = vec![hex::encode_upper(key.primary_key.legacy_key_id().as_ref())];
    ids.extend(key.public_subkeys.iter().map(|k| hex::encode_upper(k.key.legacy_key_id().as_ref())));
    let emails: Vec<String> = key
        .details
        .users
        .iter()
        .filter_map(|u| {
            let id = String::from_utf8_lossy(u.id.id()).into_owned();
            let (a, b) = (id.find('<')?, id.rfind('>')?);
            (a < b).then(|| id[a + 1..b].trim().to_ascii_lowercase())
        })
        .collect();
    Ok((fingerprint, ids, emails))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signature_header_is_cut_out_of_the_payload() {
        let raw = b"tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nauthor A <a@x> 1 +0000\ncommitter C <c@x.org> 1 +0000\ngpgsig -----BEGIN SSH SIGNATURE-----\n U1NI\n -----END SSH SIGNATURE-----\n\nmsg\n\nbody\n";
        let s = split(raw).unwrap();
        assert_eq!(s.kind, "SSH");
        assert_eq!(s.committer_email, "c@x.org");
        assert_eq!(s.signature, "-----BEGIN SSH SIGNATURE-----\nU1NI\n-----END SSH SIGNATURE-----\n");
        assert_eq!(
            String::from_utf8(s.payload).unwrap(),
            "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nauthor A <a@x> 1 +0000\ncommitter C <c@x.org> 1 +0000\n\nmsg\n\nbody\n"
        );
        assert!(split(b"tree x\ncommitter C <c@x> 1 +0000\n\nunsigned\n").is_none());
    }

    #[test]
    fn a_sha256_commit_signs_in_gpgsig_sha256() {
        let tree = "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321";
        let raw = format!(
            "tree {tree}\ncommitter C <c@x.org> 1 +0000\ngpgsig-sha256 -----BEGIN SSH SIGNATURE-----\n U1NI\n -----END SSH SIGNATURE-----\n\nmsg\n"
        );
        let s = split(raw.as_bytes()).unwrap();
        assert_eq!(s.kind, "SSH");
        assert_eq!(s.signature, "-----BEGIN SSH SIGNATURE-----\nU1NI\n-----END SSH SIGNATURE-----\n");
        assert_eq!(String::from_utf8(s.payload).unwrap(), format!("tree {tree}\ncommitter C <c@x.org> 1 +0000\n\nmsg\n"));
        // both headers, the SHA-1 one first: the repository's own is checked, neither is in the payload
        let both =
            raw.replace("\ngpgsig-sha256", "\ngpgsig -----BEGIN SSH SIGNATURE-----\n OTHER\n -----END SSH SIGNATURE-----\ngpgsig-sha256");
        let s = split(both.as_bytes()).unwrap();
        assert_eq!(s.signature, "-----BEGIN SSH SIGNATURE-----\nU1NI\n-----END SSH SIGNATURE-----\n");
        assert_eq!(String::from_utf8(s.payload).unwrap(), format!("tree {tree}\ncommitter C <c@x.org> 1 +0000\n\nmsg\n"));
        // in a SHA-1 commit, a lone `gpgsig-sha256` is not git's signature
        let sha1 = "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\ncommitter C <c@x.org> 1 +0000\ngpgsig-sha256 x\n\nmsg\n";
        assert!(split(sha1.as_bytes()).is_none());
    }
}
