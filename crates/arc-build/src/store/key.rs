//! The per-user key that signs cache store manifests (D45 c).

use std::fs;
use std::io::Read as _;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::Sha256;

use super::{FileProblem, StoreError, io_at, open_dir, open_in, parse_digest, private_temp};

/// The key file's name in its directory.
const KEY_FILE: &str = "store.key";
/// The manifest's first line: this label, the lower-case hex MAC of the rest, a newline.
const MAC_LABEL: &[u8] = b"arc-cache-hmac-sha256 ";

/// This user's 32-byte manifest key (D45 c), with the directory it was read from. It never
/// leaves the process except in its own file; `Debug` does not print it.
#[derive(Clone)]
pub struct StoreKey {
    key: [u8; 32],
    dir: PathBuf,
}

impl std::fmt::Debug for StoreKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StoreKey(<redacted>)")
    }
}

impl StoreKey {
    /// This user's key at `<state dir>/reasoning-cache/store.key` (the D18 ledger's directory:
    /// `$XDG_STATE_HOME` or `~/.local/state` on Linux, `~/Library/Application Support` on
    /// macOS), created on first use. There is no override in production; tests use
    /// [`StoreKey::at`] (feature `test-support` for other crates' tests).
    ///
    /// # Errors
    /// [`StoreError::NoStateDir`]; the key directory or file is unsafe ([`StoreError::UnsafeDir`],
    /// [`StoreError::UnsafeFile`]); I/O or randomness errors.
    pub fn user() -> Result<Self, StoreError> {
        Self::load_or_create(&Self::user_dir()?.join(KEY_FILE))
    }

    /// The directory [`StoreKey::user`] keeps this user's key in: `<state dir>/reasoning-cache`
    /// (the D18 ledger's directory), whether or not it exists yet. The one place it is derived
    /// (D58 c; `arc build` uses it too).
    ///
    /// # Errors
    /// [`StoreError::NoStateDir`].
    pub fn user_dir() -> Result<PathBuf, StoreError> {
        let base = dirs::state_dir()
            .or_else(dirs::data_dir)
            .ok_or(StoreError::NoStateDir)?;
        Ok(base.join("reasoning-cache"))
    }

    /// The directory this key was read from (its file's parent, as given). A [`CacheStore`]
    /// refuses a store directory that is this directory or an ancestor of it (D58 c).
    ///
    /// [`CacheStore`]: crate::CacheStore
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The key at `path` instead of the user's (tests only: this crate's, and other crates'
    /// through the `test-support` feature, so their tests never write the real key).
    ///
    /// # Errors
    /// As [`StoreKey::user`], without `NoStateDir`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn at(path: &Path) -> Result<Self, StoreError> {
        Self::load_or_create(path)
    }

    /// The key at `path`. Its directory is created `0700` (and missing
    /// ancestors) and must pass the store directory's checks. A missing key file is created
    /// with 32 random bytes, `0600`, complete before it becomes visible (temp file + link that
    /// never replaces); if another process created it first, that one is read. The file must be
    /// a regular file (not a symlink), owned by this user, without any group or world bits, and
    /// exactly 32 bytes.
    fn load_or_create(path: &Path) -> Result<Self, StoreError> {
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
        Ok(Self { key, dir: dir.path })
    }

    fn mac(&self, body: &[u8]) -> Hmac<Sha256> {
        // A key shorter than the block is zero-padded to it (RFC 2104), so this is exactly
        // HMAC-SHA256 under the 32-byte key, without a fallible constructor.
        let mut padded = hmac::digest::Key::<Hmac<Sha256>>::default();
        for (slot, byte) in padded.iter_mut().zip(self.key) {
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
        let tag = (std::str::from_utf8(hex_tag).ok())
            .and_then(parse_digest)
            .ok_or(StoreError::NotSigned)?;
        let ok = self.mac(body).verify_slice(&tag.0).is_ok();
        ok.then_some(body).ok_or(StoreError::BadSignature)
    }
}

/// Refuses `store` when it is `key_dir` or an ancestor of it (D58 c, M4/15b K), so a store
/// never contains the signing key, compared by directory identity (device and inode) against
/// the canonical `key_dir` and each of its ancestors, which covers symlinks, `..` and case or
/// Unicode-normalization aliases. A `store` that does not exist is accepted (it is created
/// fresh, so it cannot contain the existing key directory); any other error looking at either
/// is a refusal (fail closed).
pub(crate) fn check_holds_no_key(store: &Path, key_dir: &Path) -> Result<(), StoreError> {
    let store_meta = match fs::metadata(store) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io_at(store)(e)),
    };
    let canonical = key_dir.canonicalize().map_err(io_at(key_dir))?;
    let id = (store_meta.dev(), store_meta.ino());
    for ancestor in canonical.ancestors() {
        let meta = ancestor.metadata().map_err(io_at(ancestor))?;
        if (meta.dev(), meta.ino()) == id {
            return Err(StoreError::HoldsKey {
                store: store.to_owned(),
                key_dir: key_dir.to_owned(),
            });
        }
    }
    Ok(())
}

/// Writes 32 random bytes to `<dir>/<name>`, `0600`, unless it exists (then nothing).
fn create(dir: &Path, name: &str) -> Result<(), StoreError> {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|e| StoreError::Random(std::io::Error::other(e)))?;
    let dest = dir.join(name);
    match private_temp(dir, &key)?.persist_noclobber(&dest) {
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
        let key = StoreKey {
            key: *b"0123456789abcdef0123456789abcdef",
            dir: std::path::PathBuf::new(),
        };
        let mut reference = <Hmac<Sha256>>::new_from_slice(&key.key).unwrap();
        reference.update(b"body\n");
        let tag = hex::encode(reference.finalize().into_bytes());
        let signed = key.sign(b"body\n");
        let expected = format!("arc-cache-hmac-sha256 {tag}\nbody\n");
        assert_eq!(signed, expected.as_bytes());
        assert_eq!(key.verify(&signed).unwrap(), b"body\n");
    }
}
