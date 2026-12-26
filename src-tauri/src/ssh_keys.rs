//! SSH private keys held in memory (Devdy-managed keys live in the Keychain, never as files).
//!
//! Pure helpers: derive the public key and whether the key is passphrase-protected from the
//! private key bytes, without writing them anywhere and without `ssh-keygen`. The OpenSSH
//! format (`-----BEGIN OPENSSH PRIVATE KEY-----`) stores the public key unencrypted in its
//! header, so it is read even from a passphrase-protected key. A legacy PEM key (PKCS#1 /
//! SEC1 / PKCS#8) is recognised but its public key is left unknown: callers derive it from the
//! ssh-agent they load the key into (`ssh-add -L`), which also handles encrypted PEM keys.
//!
//! Nothing here ever returns, logs or formats the private key material itself.

use ssh_key::{HashAlg, PrivateKey, PublicKey};

/// What can be said about a private key without decrypting it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInfo {
    /// `<algo> <base64>` (OpenSSH one-line form, no comment). `None`: not derivable in-process
    /// (legacy PEM, or an OpenSSH key of a type this parser does not know).
    pub public_key: Option<String>,
    /// Whether the key needs a passphrase. `None`: unknown (unparsed OpenSSH key).
    pub encrypted: Option<bool>,
}

/// The bytes are not a private key ssh could load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotAPrivateKey;

impl std::fmt::Display for NotAPrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the selected file is not an SSH private key")
    }
}

/// Upper bound for a private key file (RSA-16384 in OpenSSH format is ~12 KiB).
pub const MAX_KEY_BYTES: usize = 64 * 1024;

const OPENSSH_HEADER: &str = "-----BEGIN OPENSSH PRIVATE KEY-----";

/// Inspect private key bytes. Errors only when they clearly are not a private key.
pub fn inspect(data: &[u8]) -> Result<KeyInfo, NotAPrivateKey> {
    if data.is_empty() || data.len() > MAX_KEY_BYTES {
        return Err(NotAPrivateKey);
    }
    let text = std::str::from_utf8(data).map_err(|_| NotAPrivateKey)?;
    if text.contains(OPENSSH_HEADER) {
        return Ok(match PrivateKey::from_openssh(text.trim()) {
            Ok(key) => KeyInfo {
                public_key: public_line(key.public_key()),
                encrypted: Some(key.is_encrypted()),
            },
            // An OpenSSH key type the parser does not support (e.g. DSA): still loadable by
            // ssh-add, so accept it and let the agent tell the public key.
            Err(_) => KeyInfo {
                public_key: None,
                encrypted: None,
            },
        });
    }
    if is_pem_private_key(text) {
        return Ok(KeyInfo {
            public_key: None,
            // Legacy OpenSSL encryption ("Proc-Type: 4,ENCRYPTED") or encrypted PKCS#8.
            encrypted: Some(text.contains("ENCRYPTED")),
        });
    }
    Err(NotAPrivateKey)
}

fn is_pem_private_key(text: &str) -> bool {
    text.lines().any(|l| {
        let l = l.trim();
        l.starts_with("-----BEGIN ") && l.ends_with("PRIVATE KEY-----")
    })
}

/// `<algo> <base64>` without the comment (a comment is often an e-mail address).
fn public_line(key: &PublicKey) -> Option<String> {
    let mut key = key.clone();
    key.set_comment("");
    key.to_openssh().ok().map(|s| s.trim().to_string())
}

/// Normalize a public key line (`<algo> <base64> [comment]`, e.g. from `ssh-add -L`) to the
/// stored form, or `None` when it does not parse.
pub fn normalize_public_key(line: &str) -> Option<String> {
    PublicKey::from_openssh(line.trim())
        .ok()
        .as_ref()
        .and_then(public_line)
}

/// `SHA256:<base64>` fingerprint of a stored public key line (what `ssh-keygen -l` prints).
pub fn fingerprint(public_key: &str) -> Option<String> {
    PublicKey::from_openssh(public_key.trim())
        .ok()
        .map(|k| k.fingerprint(HashAlg::Sha256).to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// A throwaway dir for generated test keys.
    pub(crate) fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "devdy-sshkeys-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Generate a key with ssh-keygen (`extra`: e.g. `["-m", "PEM"]`); returns (private, public line).
    pub(crate) fn keygen(
        dir: &Path,
        name: &str,
        kind: &str,
        bits: Option<&str>,
        pass: &str,
        extra: &[&str],
    ) -> (Vec<u8>, String) {
        let path = dir.join(name);
        let mut cmd = Command::new("ssh-keygen");
        cmd.args([
            "-q",
            "-t",
            kind,
            "-N",
            pass,
            "-C",
            "someone@example.com",
            "-f",
        ])
        .arg(&path);
        if let Some(b) = bits {
            cmd.args(["-b", b]);
        }
        cmd.args(extra);
        assert!(
            cmd.status().expect("ssh-keygen").success(),
            "ssh-keygen {kind}"
        );
        let private = std::fs::read(&path).unwrap();
        let public = std::fs::read_to_string(path.with_extension("pub")).unwrap();
        (private, public)
    }

    fn algo_and_body(line: &str) -> String {
        line.split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn openssh_keys_give_their_public_key_with_and_without_passphrase() {
        let dir = temp_dir("parse");
        for (kind, bits) in [
            ("ed25519", None),
            ("rsa", Some("2048")),
            ("ecdsa", Some("256")),
            ("ecdsa", Some("384")),
        ] {
            for pass in ["", "correct horse"] {
                let name = format!("{kind}-{}-{}", bits.unwrap_or("x"), pass.len());
                let (private, public) = keygen(&dir, &name, kind, bits, pass, &[]);
                let info = inspect(&private).unwrap();
                assert_eq!(info.encrypted, Some(!pass.is_empty()), "{name}");
                let derived = info.public_key.expect("public key");
                assert_eq!(derived, algo_and_body(&public), "{name}");
                assert!(!derived.contains("example.com"), "comment dropped");
                // Same fingerprint as ssh-keygen -l.
                let out = Command::new("ssh-keygen")
                    .args(["-l", "-E", "sha256", "-f"])
                    .arg(dir.join(format!("{name}.pub")))
                    .output()
                    .unwrap();
                let fp = String::from_utf8_lossy(&out.stdout)
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .to_string();
                assert_eq!(fingerprint(&derived).unwrap(), fp, "{name}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_pem_keys_are_accepted_without_a_public_key() {
        let dir = temp_dir("pem");
        let (plain, _) = keygen(&dir, "rsa-pem", "rsa", Some("2048"), "", &["-m", "PEM"]);
        assert_eq!(
            inspect(&plain).unwrap(),
            KeyInfo {
                public_key: None,
                encrypted: Some(false)
            }
        );
        let (locked, _) = keygen(
            &dir,
            "rsa-pem-pw",
            "rsa",
            Some("2048"),
            "pw-pw-pw",
            &["-m", "PEM"],
        );
        assert_eq!(
            inspect(&locked).unwrap(),
            KeyInfo {
                public_key: None,
                encrypted: Some(true)
            }
        );
        let (ec, _) = keygen(&dir, "ec-pem", "ecdsa", Some("256"), "", &["-m", "PEM"]);
        assert_eq!(inspect(&ec).unwrap().encrypted, Some(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_keys_are_rejected() {
        assert_eq!(inspect(b""), Err(NotAPrivateKey));
        assert_eq!(inspect(b"ssh-ed25519 AAAA user@host"), Err(NotAPrivateKey));
        assert_eq!(inspect(&[0xff, 0xfe, 0x00]), Err(NotAPrivateKey));
        assert_eq!(inspect(&vec![b'a'; MAX_KEY_BYTES + 1]), Err(NotAPrivateKey));
    }

    #[test]
    fn public_keys_normalize_and_fingerprint() {
        let dir = temp_dir("norm");
        let (_, public) = keygen(&dir, "k", "ed25519", None, "", &[]);
        let norm = normalize_public_key(&public).unwrap();
        assert_eq!(norm, algo_and_body(&public));
        assert!(fingerprint(&norm).unwrap().starts_with("SHA256:"));
        assert_eq!(normalize_public_key("garbage"), None);
        assert_eq!(fingerprint("garbage"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
