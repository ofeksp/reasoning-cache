//! 08e2 r2: serves through [`ServeSession::open`] on signed stores (lead triage item 1, 3, 4).
//!
//! arc-serve cannot reach arc-build's store fixtures (crate-private; `test_support` is
//! compiled only for arc-build's own tests), so a store is made in two steps: the real
//! [`CacheStore::save`] writes the signed manifest of an empty cache with the real provenance,
//! then the key's owner adds the guest component and its one entry and re-signs it (as
//! arc-build's store tests edit a manifest). Every load check (MAC, schema, the source gate,
//! the narration check, D67 b's entry rules, the component digests) runs on open.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use arc_build::EntryPoints;
use arc_host::Executor;
use arc_host::function_build::component_file_name;
use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest as _, Sha256};

use super::*;

/// A source the loader's gate and narration check accept (the gsm8k helper); the component
/// is not built from it (the loader never compiles a source), so each fixture appends its
/// package name to get its own component file name.
const SOURCE: &str = include_str!("../../../../../guests/gsm8k/add.rs");

/// One embedder for IS1 and the guest's loads (the loader registers both with the session's
/// embedder): a text about a "capital" is `e1`, any other question or template (ending in `?`
/// or `.`) is `e0`, so IS1's scores are exact (1 or 0); any other text (a description) is
/// [`FakeEmbedder`]'s, so a guest's `load` matches its own input only. `hook` runs once, on
/// the first embedding (the loader's, after it has read the manifest).
pub(super) struct Keyed {
    inner: FakeEmbedder,
    hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl std::fmt::Debug for Keyed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Keyed")
    }
}

impl Keyed {
    pub(super) fn new() -> Self {
        Self {
            inner: FakeEmbedder::new(64).unwrap(),
            hook: Mutex::new(None),
        }
    }

    fn with_hook(hook: impl FnOnce() + Send + 'static) -> Self {
        let keyed = Self::new();
        *keyed.hook.lock().unwrap() = Some(Box::new(hook));
        keyed
    }
}

impl Embedder for Keyed {
    fn dim(&self) -> usize {
        64
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        if let Some(hook) = self.hook.lock().unwrap().take() {
            hook();
        }
        (texts.iter())
            .map(|t| {
                let axis = if t.contains("capital") {
                    Some(1)
                } else if t.ends_with('?') || t.ends_with('.') {
                    Some(0)
                } else {
                    None
                };
                match axis {
                    Some(k) => {
                        let mut v = vec![0.0; 64];
                        v[k] = 1.0;
                        Embedding::from_unit(v)
                    }
                    None => Ok(self.inner.embed(&[t])?.remove(0)),
                }
            })
            .collect()
    }
}

/// A session environment whose embedder is [`Keyed`].
pub(super) fn opened_env(client: &Arc<LlmClient>, cap: MaxServeCost) -> ServeEnv {
    let mut e = env(client, cap);
    e.embedder = Arc::new(Keyed::new());
    e
}

/// A signed store of one fixture, in its own private directories, with its own key.
pub(super) struct Signed {
    _keys: tempfile::TempDir,
    _dir: tempfile::TempDir,
    pub(super) store: CacheStore,
    key: [u8; 32],
    label: Vec<u8>,
}

/// `body` signed as the store signs a manifest: `<label><hex HMAC-SHA256>\n<body>`.
fn sign(key: &[u8; 32], label: &[u8], body: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256>>::new_from_slice(key).unwrap();
    mac.update(body);
    let mut out = label.to_vec();
    out.extend_from_slice(hex::encode(mac.finalize().into_bytes()).as_bytes());
    out.push(b'\n');
    out.extend_from_slice(body);
    out
}

/// Rewrites the signed manifest at `path` after `change`, re-signed with `key`.
fn edit_manifest(path: &Path, key: &[u8; 32], label: &[u8], change: impl FnOnce(&mut Value)) {
    let file = fs::read(path).unwrap();
    let newline = file.iter().position(|&b| b == b'\n').unwrap();
    let mut manifest: Value = serde_json::from_slice(&file[newline + 1..]).unwrap();
    change(&mut manifest);
    let mut body = serde_json::to_vec_pretty(&manifest).unwrap();
    body.push(b'\n');
    fs::write(path, sign(key, label, &body)).unwrap();
}

impl Signed {
    fn manifest_path(&self) -> PathBuf {
        self.store.dir().join(arc_build::store::MANIFEST_FILE)
    }

    /// The manifest rewrite `change`, to run later (e.g. from an embedder hook).
    pub(super) fn editor(
        &self,
        change: impl FnOnce(&mut Value) + Send + 'static,
    ) -> impl FnOnce() + Send + 'static {
        let (path, key, label) = (self.manifest_path(), self.key, self.label.clone());
        move || edit_manifest(&path, &key, &label, change)
    }
}

/// A temporary directory only its owner can use (0700), whatever the umask: the store key
/// and the guard's ledger refuse a group- or world-writable directory.
pub(super) fn private_tempdir() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.permissions(fs::Permissions::from_mode(0o700));
    builder.tempdir().unwrap()
}

/// `f`'s cache as a signed store built (per its manifest) by `built`.
pub(super) fn signed(f: Fixture, e: &ServeEnv, built: &Provenance) -> Signed {
    let keys = private_tempdir();
    let key_path = keys.path().join("store.key");
    let store_key = StoreKey::at(&key_path).unwrap();
    let dir = private_tempdir();
    let store = CacheStore::new(dir.path().join("cache"), store_key);
    let exec = Executor::new(&e.host).unwrap();
    let library = FunctionLibrary::new(Arc::clone(&e.embedder), &e.host).unwrap();
    let none = EntryPoints::new(Arc::clone(&e.embedder), 0.5).unwrap();
    store.save(&library, &none, &exec, built).unwrap();
    let key: [u8; 32] = fs::read(&key_path).unwrap().try_into().unwrap();
    let file = fs::read(store.dir().join(arc_build::store::MANIFEST_FILE)).unwrap();
    let newline = file.iter().position(|&b| b == b'\n').unwrap();
    let label = file[..newline - 64].to_vec();
    let signed = Signed {
        _keys: keys,
        _dir: dir,
        store,
        key,
        label,
    };

    let bytes = guest(f.package);
    let source = format!("{SOURCE}\n// serve fixture: {}\n", f.package);
    let name = component_file_name(&source);
    let path = signed.store.dir().join(&name);
    fs::write(&path, &bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let digest = hex::encode(Sha256::digest(&bytes));
    let mut record = f.record;
    record.root = f.root.to_owned();
    let query = seed_query(&record);
    let (root, inputs, outputs) = (f.root, f.inputs, f.outputs);
    signed.editor(move |m| {
        m["functions"] = json!([{
            "description": root, "source": source, "inputs": inputs, "outputs": outputs,
            "component": name, "digest": digest,
        }]);
        m["entry_points"] = json!([{
            "template": record.template, "query": query, "root": root, "component": name,
            "digest": digest, "parameters": record.parameters, "contracts": record.contracts,
            "answer_output": record.answer_output, "tested": record.tested,
        }]);
    })();
    signed
}

/// `f`'s signed cache built by `client`'s roles (S declared), primitives as given, opened on
/// `env`: the store (kept alive) and the session.
pub(super) async fn open_with(
    f: Fixture,
    mut e: ServeEnv,
    primitives: bool,
) -> (Signed, Result<TestSession, OpenError>) {
    let built = Provenance::new(Some(S_MODEL), &e.client, &e.client, &identity(), primitives);
    let signed = signed(f, &e, &built.unwrap());
    let tmp = logging(&mut e);
    let log = e.log.as_ref().map(|l| l.log.clone());
    let r = ServeSession::open(signed.store.clone(), e, |_| None).await;
    let r = r.map(|s| TestSession { s, keep: tmp, log });
    (signed, r)
}

/// `f`'s signed cache (no primitives), opened on [`opened_env`] with `client` and a roomy cap.
pub(super) async fn opened(f: Fixture, client: &Arc<LlmClient>) -> (Signed, TestSession) {
    let (signed, s) = open_with(f, opened_env(client, roomy()), false).await;
    (signed, s.unwrap())
}

// ---- E1: opening a signed store ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signed_store_opens_and_serves_with_primitives_off_and_on() {
    for primitives in [false, true] {
        let fake = Arc::new(FakeTransport::new());
        let client = free_client(&fake);
        let e = opened_env(&client, roomy());
        let (_store, s) = open_with(apples(), e, primitives).await;
        let s = s.unwrap_or_else(|e| panic!("primitives {primitives}: {e:?}"));
        assert!(!s.source_differs());
        assert_eq!(fake.calls(), 0, "opening sends nothing");
        fake.push_raw(extraction(json!([7, 4])));
        fake.push_raw(verdict(true, &[]));
        let served = s.serve(REWORDED).await.unwrap();
        let hit = hit(&served);
        assert_eq!(hit.answer, json!(11), "primitives {primitives}");
        assert_eq!(hit.root, "add two numbers");
        assert_eq!(roles(&fake), (2, 0));
        fake.push_raw(s_reply("The answer is Paris.", "end_turn"));
        let served = s.serve(UNRELATED).await.unwrap();
        assert_eq!(source(&served).fallback.reason, Reason::BelowThreshold);
        assert_eq!(roles(&fake), (2, 1));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cache_built_without_primitives_serves_with_none() {
    // `lm-once`'s `lm` is unsupported: the root fails (`run-failed`), nothing is sent for it.
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let (_store, s) = open_with(lm_once(), opened_env(&client, roomy()), false).await;
    let s = s.unwrap();
    fake.push_raw(extraction(json!([30])));
    fake.push_raw(s_reply("The answer is hi.", "end_turn"));
    let served = s.serve("Ask the model about 30.").await.unwrap();
    assert_eq!(source(&served).fallback.reason, Reason::RunFailed);
    assert_eq!(roles(&fake), (1, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cache_changed_between_the_two_loads_is_refused() {
    // The manifest is replaced (validly signed, another S) while the first load embeds:
    // a cache built with primitives is loaded twice, and the second load sees the change.
    for primitives in [true, false] {
        let fake = Arc::new(FakeTransport::new());
        let client = free_client(&fake);
        let mut e = opened_env(&client, roomy());
        let built = Provenance::new(Some(S_MODEL), &client, &client, &identity(), primitives);
        let store = signed(apples(), &e, &built.unwrap());
        let swap =
            store.editor(|m| m["provenance"]["models"]["source"]["model"] = json!("other-s"));
        e.embedder = Arc::new(Keyed::with_hook(swap));
        let r = ServeSession::open(store.store.clone(), e, |_| None).await;
        if primitives {
            assert!(matches!(r, Err(OpenError::Changed)), "{r:?}");
        } else {
            // Loaded once: the change comes after the only load.
            assert!(!r.unwrap().source_differs());
        }
        assert_eq!(fake.calls(), 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_store_built_with_another_t_is_refused_after_the_load() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Target).model = "claude-sonnet-5-5".to_owned();
    let other_t = Arc::new(LlmClient::fake(roles, Arc::clone(&fake)));
    let e = opened_env(&client, roomy());
    let built = Provenance::new(Some(S_MODEL), &other_t, &other_t, &identity(), false);
    let store = signed(apples(), &e, &built.unwrap());
    let r = ServeSession::open(store.store.clone(), e, |_| None).await;
    assert!(matches!(r, Err(OpenError::TargetMismatch)), "{r:?}");
    assert_eq!(fake.calls(), 0);
}

// ---- (10): a primitive exhausts the cache share ----

/// The `lm-once` root as "Ask the model about {{1}}." (seed 21), answering with the model's text.
fn lm_once() -> Fixture {
    Fixture {
        package: "lm-once",
        root: "ask the model about a number",
        inputs: &["the number"],
        outputs: vec!["the answer"],
        record: record(
            "Ask the model about {{1}}.",
            &["the number"],
            vec![whole()],
            (
                contract(Kind::Text, Shape::Scalar, None, None),
                "the answer",
            ),
            vec![json!(21)],
        ),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_primitive_over_the_cache_share_is_cache_cap_after_the_extraction() {
    let q = "Ask the model about 30.";
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    // On a roomy cap the primitive is sent and the root answers; the probe also gives the
    // extraction's reservation.
    let (_probe_store, probe) = open_with(lm_once(), opened_env(&client, roomy()), true).await;
    let probe = probe.unwrap();
    fake.push_raw(extraction(json!([30])));
    fake.push_raw(t_text("hi"));
    let served = probe.serve(q).await.unwrap();
    // The question is the template on its values: D5's fast accept, no equivalence call.
    assert_eq!(hit(&served).answer, json!("hi"), "the primitive ran");
    assert_eq!(roles(&fake), (2, 0));
    let one_call = PriceTable::bundled()
        .unwrap()
        .max_cost(&fake.requests()[0])
        .unwrap();
    // The share is exactly the extraction's reservation (priced at the dearer tier); the
    // extraction settles one micro-dollar under it (100 input tokens keep the cheaper tier, the
    // rest is output at $0.50 per million), leaving less than any primitive's worst case. The
    // output count is over T's `max_tokens`: no reply within it can settle that close to a
    // reservation priced at the dearer tier (Codex r2 finding 3, rejected in the PR).
    let cap = MaxServeCost::new(worst(&client, q).saturating_add(one_call)).unwrap();
    let (_store, s) = open_with(lm_once(), opened_env(&client, cap), true).await;
    let s = s.unwrap();
    let output = (one_call.0 - price(T_MODEL, 100, 0).0 - 1) * 2;
    let t_cost = price(T_MODEL, 100, output);
    assert_eq!(t_cost.0, one_call.0 - 1);
    let values = r#"{"values": [30]}"#;
    fake.push_raw(priced_reply(T_MODEL, values, 100, output));
    fake.push_raw(priced_reply(S_MODEL, "The answer is hi.", 100, 50));
    let before = fake.calls();
    let served = s.serve(q).await.unwrap();
    assert_eq!(source(&served).fallback.reason, Reason::CacheCap);
    assert_eq!(
        fake.calls() - before,
        2,
        "one extraction, no primitive, one S"
    );
    let sent = &fake.requests()[before..];
    let models = (sent[0].model.as_str(), sent[1].model.as_str());
    assert_eq!(models, (T_MODEL, S_MODEL));
    let want = t_cost.saturating_add(price(S_MODEL, 100, 50));
    assert_eq!(served.cost, want);
}

/// T's reply `text` to a primitive call.
fn t_text(text: &str) -> String {
    priced_reply(T_MODEL, text, 10, 5)
}
