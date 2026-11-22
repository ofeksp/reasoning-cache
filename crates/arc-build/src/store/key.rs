//! The per-user key that signs cache store manifests (D45 c).

use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::Sha256;

use super::{FileProblem, StoreError, io_at, open_dir, open_in};

/// The key file's name in its directory.
const KEY_FILE: &str = "store.key";
/// The manifest's first line: this label, the lower-case hex MAC of the rest, a newline.
const MAC_LABEL: &[u8] = b"arc-cache-hmac-sha256 ";

/// This user's 32-byte manifest key (D45 c). It never leaves the process except in its own
/// file; `Debug` does not print it.
#[derive(Clone)]
pub struct StoreKey([u8; 32]);

impl std::fmt::Debug for StoreKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StoreKey(<redacted>)")
    }
}

impl StoreKey {
    /// This user's key at `<state dir>/reasoning-cache/store.key` (the D18 ledger's directory:
    /// `$XDG_STATE_HOME` or `~/.local/state` on Linux, `~/Library/Application Support` on
    /// macOS), created on first use. There is no override.
    ///
    /// # Errors
    /// [`StoreError::NoStateDir`]; the key directory or file is unsafe ([`StoreError::UnsafeDir`],
    /// [`StoreError::UnsafeFile`]); I/O or randomness errors.
    pub fn user() -> Result<Self, StoreError> {
        let dir = dirs::state_dir()
            .or_else(dirs::data_dir)
            .ok_or(StoreError::NoStateDir)?;
        Self::at(&dir.join("reasoning-cache").join(KEY_FILE))
    }

    /// The key at `path` (tests give their own). Its directory is created `0700` (and missing
    /// ancestors) and must pass the store directory's checks. A missing key file is created
    /// with 32 random bytes, `0600`, complete before it becomes visible (temp file + link that
    /// never replaces); if another process created it first, that one is read. The file must be
    /// a regular file (not a symlink), owned by this user, without any group or world bits, and
    /// exactly 32 bytes.
    pub(crate) fn at(path: &Path) -> Result<Self, StoreError> {
        let name = path.file_name().and_then(|n| n.to_str());
        let (Some(parent), Some(name)) = (path.parent(), name) else {
            return Err(io_at(path)(std::io::ErrorKind::InvalidInput.into()));
        };
        (fs::DirBuilder::new().recursive(true).mode(0o700))
            .create(parent)
            .map_err(io_at(parent))?;
        let dir = open_dir(parent, false)?;
        let found = match open_in(&dir, name, 0o077) {
            Err(StoreError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
                create(&dir.path, name)?;
                open_in(&dir, name, 0o077)?
            }
            other => other?,
        };
        let (file, meta) = found;
        let file_path = || dir.path.join(name);
        if meta.len() != 32 {
            let path = file_path();
            return Err(StoreError::UnsafeFile {
                path,
                problem: FileProblem::WrongSize,
            });
        }
        let mut key = [0u8; 32];
        (file.take(32))
            .read_exact(&mut key)
            .map_err(|e| io_at(&file_path())(e))?;
        Ok(Self(key))
    }

    fn mac(&self, body: &[u8]) -> Hmac<Sha256> {
        // A key shorter than the block is zero-padded to it (RFC 2104), so this is exactly
        // HMAC-SHA256 under the 32-byte key, without a fallible constructor.
        let mut padded = hmac::digest::Key::<Hmac<Sha256>>::default();
        for (slot, byte) in padded.iter_mut().zip(self.0) {
            *slot = byte;
        }
        let mut mac = <Hmac<Sha256>>::new(&padded);
        mac.update(body);
        mac
    }

    /// `body` with its MAC line in front.
    pub(super) fn sign(&self, body: &[u8]) -> Vec<u8> {
        let tag = hex::encode(self.mac(body).finalize().into_bytes());
        let mut out = MAC_LABEL.to_vec();
        out.extend_from_slice(tag.as_bytes());
        out.push(b'\n');
        out.extend_from_slice(body);
        out
    }

    /// The body after a valid MAC line, checked in constant time before anything parses it.
    pub(super) fn verify<'a>(&self, file: &'a [u8]) -> Result<&'a [u8], StoreError> {
        let newline = file
            .iter()
            .position(|&b| b == b'\n')
            .ok_or(StoreError::NotSigned)?;
        let (line, rest) = file.split_at(newline);
        let body = rest.get(1..).ok_or(StoreError::NotSigned)?;
        let hex_tag = line.strip_prefix(MAC_LABEL).ok_or(StoreError::NotSigned)?;
        let mut tag = [0u8; 32];
        let lower = hex_tag
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if !lower || hex::decode_to_slice(hex_tag, &mut tag).is_err() {
            return Err(StoreError::NotSigned);
        }
        let ok = self.mac(body).verify_slice(&tag).is_ok();
        ok.then_some(body).ok_or(StoreError::BadSignature)
    }
}

/// Writes 32 random bytes to `<dir>/<name>`, `0600`, unless it exists (then nothing).
fn create(dir: &Path, name: &str) -> Result<(), StoreError> {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(StoreError::Random)?;
    let dest: PathBuf = dir.join(name);
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(io_at(dir))?;
    (tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600)))
    .and_then(|()| tmp.write_all(&key))
    .and_then(|()| tmp.as_file().sync_all())
    .map_err(io_at(tmp.path()))?;
    match tmp.persist_noclobber(&dest) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(io_at(&dest)(e.error)),
    }
}

#[cfg(test)]
mod tests {
    use hmac::{Hmac, KeyInit as _, Mac as _};
    use sha2::Sha256;

    use super::StoreKey;

    /// The padded construction is exactly HMAC-SHA256 under the 32-byte key.
    #[test]
    fn mac_is_hmac_sha256() {
        let key = StoreKey(*b"0123456789abcdef0123456789abcdef");
        let mut reference = <Hmac<Sha256>>::new_from_slice(&key.0).unwrap();
        reference.update(b"body\n");
        let tag = hex::encode(reference.finalize().into_bytes());
        let signed = key.sign(b"body\n");
        let expected = format!("arc-cache-hmac-sha256 {tag}\nbody\n");
        assert_eq!(signed, expected.as_bytes());
        assert_eq!(key.verify(&signed).unwrap(), b"body\n");
    }
}
