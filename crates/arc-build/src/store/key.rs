//! The per-user key that signs cache store manifests (D45 c).

use std::fs::{self, File};
use std::io::Read as _;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use hmac::{Hmac, KeyInit as _, Mac as _};
use rustix::fs::AtFlags;
use sha2::Sha256;

use super::{FileProblem, StoreError, io_at, open_dir, open_in, parse_digest, private_temp};

/// Most directories walked up from the key's directory to the root (D58 c); `../` this many
/// times stays under every platform's path length limit.
const MAX_DEPTH: usize = 256;

/// A directory's identity: device and inode, as `stat` gives them.
type Id = (rustix::fs::Dev, u64);

/// The key file's name in its directory.
const KEY_FILE: &str = "store.key";
/// The manifest's first line: this label, the lower-case hex MAC of the rest, a newline.
const MAC_LABEL: &[u8] = b"arc-cache-hmac-sha256 ";
/// The label the serve log's digest key is derived with (D67 e); a new version of the digest
/// gets a new label.
const DIGEST_LABEL: &[u8] = b"arc-serve-log-question-digest v1";

/// This user's 32-byte manifest key (D45 c), with the directory it was read from. It never
/// leaves the process except in its own file; `Debug` does not print it.
#[derive(Clone)]
pub struct StoreKey {
    key: [u8; 32],
    dir: PathBuf,
    /// The key's directory as opened, so its identity survives a rename (D58 c).
    handle: Arc<File>,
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
    /// (the D18 ledger's directory), whether or not it exists yet.
    pub(crate) fn user_dir() -> Result<PathBuf, StoreError> {
        let base = dirs::state_dir()
            .or_else(dirs::data_dir)
            .ok_or(StoreError::NoStateDir)?;
        Ok(base.join("reasoning-cache"))
    }

    /// The directory this key was read from (its file's parent, as given).
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Refuses `store` as a store directory for this key (D58 c, D57 m): a path with a `..`
    /// component ([`StoreError::ParentTraversal`], nothing after a missing component would be
    /// resolved), or an existing directory (symlinks followed) that is the key's directory or
    /// an ancestor of it ([`StoreError::HoldsKey`]). A store that does not exist is accepted;
    /// any other error looking is a refusal. `arc build`, `build_cache` and
    /// [`crate::CacheStore::save`] call it before creating anything.
    ///
    /// # Errors
    /// As above, or [`StoreError::Io`].
    pub fn check_store_dir(&self, store: &Path) -> Result<(), StoreError> {
        if store.components().any(|c| c == Component::ParentDir) {
            let path = store.to_owned();
            return Err(StoreError::ParentTraversal { path });
        }
        match rustix::fs::stat(store) {
            Ok(st) => self.check_store_id((st.st_dev, st.st_ino), store),
            Err(rustix::io::Errno::NOENT) => Ok(()),
            Err(e) => Err(io_at(store)(e.into())),
        }
    }

    /// [`Self::check_store_dir`]'s identity check for the store directory as opened (`store`,
    /// at `path`), so a path swapped after the first check still fails closed before anything
    /// is written in it.
    pub(crate) fn check_open_store(&self, store: &File, path: &Path) -> Result<(), StoreError> {
        let st = rustix::fs::fstat(store).map_err(|e| io_at(path)(e.into()))?;
        self.check_store_id((st.st_dev, st.st_ino), path)
    }

    /// Walks from the key's directory, as opened (so a rename or replacement of its path does
    /// not matter), up through `..`, `../..`, … to the root, refusing `store` (device, inode) if
    /// it is any of them. Each step is a `stat` relative to the open handle, which needs only
    /// search permission on the ancestors, not read (a `0711` home works). Bounded by
    /// [`MAX_DEPTH`]; deeper is a refusal, as is a failing step, which names the ancestor it could not search.
    fn check_store_id(&self, store: Id, path: &Path) -> Result<(), StoreError> {
        let mut rel = PathBuf::from(".");
        let mut below = None;
        for depth in 0..MAX_DEPTH {
            // A step fails searching the last directory it went through: name that one.
            let at = (self.dir.ancestors().nth(depth.saturating_sub(1)))
                .map_or_else(|| self.dir.join(&rel), Path::to_owned);
            let st = rustix::fs::statat(&*self.handle, &rel, AtFlags::empty())
                .map_err(|e| io_at(&at)(e.into()))?;
            let id = (st.st_dev, st.st_ino);
            if below == Some(id) {
                return Ok(()); // The root: its `..` is itself.
            }
            if id == store {
                return Err(StoreError::HoldsKey {
                    store: path.to_owned(),
                    key_dir: self.dir.clone(),
                });
            }
            below = Some(id);
            rel = if depth == 0 {
                PathBuf::from("..")
            } else {
                rel.join("..")
            };
        }
        let deep = format!("the key directory is more than {MAX_DEPTH} levels below the root");
        Err(io_at(&self.dir)(std::io::Error::other(deep)))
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
        Ok(Self {
            key,
            dir: dir.path,
            handle: Arc::new(dir.fd),
        })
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

    /// The serve log's keyed digest of a question (D67 e, M5/08f1): HMAC-SHA256 of `question`
    /// under a key derived from this store key with the fixed, versioned label
    /// [`DIGEST_LABEL`] (itself HMAC-SHA256(store key, label)), as 64 lower-case hex digits.
    /// Neither the store key nor the derived key leaves this type, so the digest differs per
    /// store key and a guessed question cannot be confirmed offline (unlike a plain hash).
    ///
    /// The derivation uses the same primitive as a manifest's MAC (`sign`); the
    /// two stay separate because a signed body is always a JSON document (it starts with `{`)
    /// and [`DIGEST_LABEL`] does not, so no MAC ever written to disk is the derived key.
    pub fn question_digest(&self, question: &[u8]) -> String {
        let derived = self.mac(DIGEST_LABEL).finalize().into_bytes();
        let mut padded = hmac::digest::Key::<Hmac<Sha256>>::default();
        for (slot, byte) in padded.iter_mut().zip(derived) {
            *slot = byte;
        }
        let mut mac = <Hmac<Sha256>>::new(&padded);
        mac.update(question);
        hex::encode(mac.finalize().into_bytes())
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
            handle: std::sync::Arc::new(std::fs::File::open("/").unwrap()),
        };
        let mut reference = <Hmac<Sha256>>::new_from_slice(&key.key).unwrap();
        reference.update(b"body\n");
        let tag = hex::encode(reference.finalize().into_bytes());
        let signed = key.sign(b"body\n");
        let expected = format!("arc-cache-hmac-sha256 {tag}\nbody\n");
        assert_eq!(signed, expected.as_bytes());
        assert_eq!(key.verify(&signed).unwrap(), b"body\n");
    }

    fn key_of(bytes: [u8; 32]) -> StoreKey {
        StoreKey {
            key: bytes,
            dir: std::path::PathBuf::new(),
            handle: std::sync::Arc::new(std::fs::File::open("/").unwrap()),
        }
    }

    /// The serve log's digest (D67 e) is HMAC-SHA256 of the question under
    /// HMAC-SHA256(store key, the versioned label), in lower-case hex.
    #[test]
    fn question_digest_is_hmac_under_a_derived_key() {
        let key = key_of(*b"0123456789abcdef0123456789abcdef");
        let mut derive = <Hmac<Sha256>>::new_from_slice(&key.key).unwrap();
        derive.update(b"arc-serve-log-question-digest v1");
        let derived = derive.finalize().into_bytes();
        let mut reference = <Hmac<Sha256>>::new_from_slice(&derived).unwrap();
        reference.update("What is 2 + 2?".as_bytes());
        let expected = hex::encode(reference.finalize().into_bytes());
        assert_eq!(key.question_digest(b"What is 2 + 2?"), expected);
        assert_eq!(expected.len(), 64);
        // Not the plain HMAC under the store key itself.
        let mut plain = <Hmac<Sha256>>::new_from_slice(&key.key).unwrap();
        plain.update("What is 2 + 2?".as_bytes());
        assert_ne!(expected, hex::encode(plain.finalize().into_bytes()));
    }

    /// The digest differs per store key and per question, and is stable for both.
    #[test]
    fn question_digest_differs_per_key_and_question() {
        let a = key_of([1; 32]);
        let b = key_of([2; 32]);
        assert_eq!(a.question_digest(b"q"), a.question_digest(b"q"));
        assert_ne!(a.question_digest(b"q"), b.question_digest(b"q"));
        assert_ne!(a.question_digest(b"q"), a.question_digest(b"q2"));
        assert_ne!(a.question_digest(b""), b.question_digest(b""));
    }
}
