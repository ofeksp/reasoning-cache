//! M5/11: the SDK reference's worked example (A3), Phase 5's system prompt under the build's
//! config (A4) and B's Phase 5 cache layout (A5), on the serialized requests.

use arc_llm::wire::CacheTtl;

use super::*;
use crate::test_support::{cache_breakpoints, reference_blocks, reference_example};

const TIMES_DESC: &str = "the product of two numbers";

/// The callee the reference's example calls. It checks that it got both factors but stores
/// [`CALLEE_VALUE`], a value the root cannot compute from its own inputs (tests review nit 3,
/// Codex r1 #5): the root's stored total is the callee's output or the test fails.
const TIMES_RS: &str = r#"use arc_guest::{load, narrate, store};
use serde_json::json;

fn factor(query: &str) -> Result<i64, String> {
    let entry = load(query)?.ok_or_else(|| format!("no {query}"))?;
    entry.value.as_i64().ok_or_else(|| format!("{query} is not an integer"))
}

pub fn run() -> Result<(), String> {
    let (a, b) = (factor("first factor")?, factor("second factor")?);
    narrate(&format!("callee got {a} and {b}"))?;
    store("the product", &json!(4207))?;
    Ok(())
}
"#;

/// What [`TIMES_RS`] stores, whatever its factors.
const CALLEE_VALUE: i64 = 4207;

/// A3: the reference's example, exactly as B reads it, passes the source gate and the guest
/// build Phase 5 uses (`memo_build`: `SourceGate::default()` then `build_component`), passes
/// the narration check under the default config, and run under the host with its callee stores
/// the value it computes.
#[tokio::test]
async fn reference_example_builds_narrates_and_runs() {
    let source = reference_example();
    assert!(source.contains(".get(\"the product\")"), "{source}");
    let problems = narration::check(source, &BuilderConfig::default()).unwrap();
    assert!(problems.is_empty(), "{problems:?}");

    let host = HostConfig::default();
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(256).unwrap());
    let callee: Existing = (
        TIMES_DESC,
        TIMES_RS,
        &["first factor", "second factor"],
        &["the product"],
    );
    let env = env_full(&host, &host, embedder, &[callee]);
    let built = (env.build_fn)(source, &env.gate, &env.cache_dir, &build_config()).unwrap();
    let module = CacheModule::compile(env.executor().engine(), &built.bytes).unwrap();
    let function = PlannedFunction {
        id: "tickets".into(),
        description: "compute the total cost of the tickets".into(),
        inputs: vec![
            "price of one ticket".into(),
            "number of tickets bought".into(),
        ],
        outputs: vec!["total cost of the tickets".into()],
        calls: vec!["times".into()],
    };
    let payload = json!({"price of one ticket": 12, "number of tickets bought": 3});
    let Value::Object(payload) = payload else {
        unreachable!()
    };
    let library = env.library();
    let run = run_function(
        &function,
        &Arc::new(module),
        payload,
        &env.host,
        library.registry(),
        true,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        run.outputs,
        json!({"total cost of the tickets": CALLEE_VALUE})
    );
    assert_eq!(
        run.narration,
        [
            "3 tickets at 12 each".to_owned(),
            "callee got 12 and 3".to_owned(),
            format!("3 × 12 = {CALLEE_VALUE} in total"),
        ]
    );
}

/// Every name the reference's API block imports, at the path its `use` lines state, compiles
/// in a guest (rust review m1: `Loaded` lives at `arc_guest::host::Loaded`, not at the crate
/// root). The candidate is those `use` lines plus a `run` that names each imported type and
/// gives each imported helper its stated signature as a `fn` type (Codex r3 #2: a helper
/// imported from `host` instead, same name, other signature, does not compile).
#[tokio::test]
async fn reference_import_paths_build() {
    let (api, _) = reference_blocks();
    let uses: Vec<&str> = api.lines().filter(|l| l.starts_with("use ")).collect();
    assert!(uses.iter().any(|u| u.contains("host::Loaded")), "{uses:?}");
    let source = format!(
        "{}\n\npub fn run() -> Result<(), String> {{\n    \
         let _: Option<(Entry, Loaded, HostError, Outputs, Error, Value)> = None;\n    \
         let _: fn(&str) -> Result<Option<Entry>, Error> = load;\n    \
         let _: fn(&str, &Value) -> Result<(), Error> = store;\n    \
         let _: fn(&str, &Value) -> Result<Outputs, Error> = call;\n    \
         let _: fn(&str) -> Result<(), Error> = narrate;\n    \
         narrate(\"imports\")?;\n    Ok(())\n}}\n",
        uses.join("\n")
    );
    let host = HostConfig::default();
    let env = env_with(&host, &host, &[]);
    (env.build_fn)(&source, &env.gate, &env.cache_dir, &build_config())
        .unwrap_or_else(|e| panic!("{e}\n{source}"));
}

/// The one breakpoint of a B Phase 5 request: on the system prompt, with TTL `ttl`.
fn system_breakpoint(ttl: Value) -> Vec<(String, Value)> {
    vec![("/system/0/cache_control".to_owned(), ttl)]
}

/// A5, A4: every B Phase 5 request of a build (tries of one function, a re-ask turn, another
/// function) sends the same one-block system prompt, `implement_system` of the build's
/// config, and it is the only content with a cache breakpoint (B's default 5-minute TTL): no
/// top-level `cache_control`, none on the data message or the re-ask turns.
#[tokio::test]
async fn phase5_system_prompt_is_cached_and_stable() {
    // `add`: an unparseable reply (re-asked), a candidate that fails its run, then a pass.
    let add = run(
        "add",
        &["no JSON here", &modal("err"), &add_reply()],
        &[PASS],
        cfg(5, 1),
        &env(),
    )
    .await;
    add.result.unwrap();
    assert_eq!(add.b.len(), 3);
    assert_eq!(texts(&add.b[1]).len(), 3, "the second request is a re-ask");
    // The root, over a library holding its callees.
    let host = HostConfig::default();
    let root_env = env_with(
        &host,
        &host,
        &[(MULTIPLY_DESC, MULTIPLY_RS), (ADD_DESC, ADD_RS)],
    );
    let reply = json!({"source": ENTRY_RS}).to_string();
    let (r, root) = implement("total", &[&reply], cfg(5, 1), &root_env).await;
    r.unwrap();

    let want = prompts::implement_system(BuilderConfig::default().branches_per_narration);
    for req in add.b.iter().chain(&root) {
        assert_eq!(req.cache_control, None);
        assert_eq!(req.system.as_ref().map(Vec::len), Some(1));
        assert_eq!(system_text(req), want);
        assert_eq!(
            cache_breakpoints(req),
            system_breakpoint(json!({"type": "ephemeral"}))
        );
    }
    // J's requests are as before: J's config asks for no caching.
    for req in &add.j {
        assert_eq!(cache_breakpoints(req), vec![]);
    }
}

/// B's requests over `roles` and `cfg` for `add` passing at once, and J's.
async fn add_requests(
    roles: RoleConfigs,
    cfg: BuilderConfig,
) -> (Vec<MessagesRequest>, Vec<MessagesRequest>) {
    let (b_fake, j_fake) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    script(&b_fake, &[&add_reply()]);
    script(&j_fake, &[PASS]);
    let env = env();
    let b = builder_with(&b_fake, roles.clone(), cfg.clone());
    let j_client = Arc::new(LlmClient::fake(roles, Arc::clone(&j_fake)));
    let j = Judge::new(j_client, cfg, Arc::clone(b.budget())).unwrap();
    b.implement(&analysis(), TRANSCRIPT, "add", &env, &j, &mut env.library())
        .await
        .unwrap();
    (b_fake.requests(), j_fake.requests())
}

/// A5, A4: the breakpoint's TTL is B's `cache_ttl` (none at all when it is unset); J keeps
/// its role's top-level caching when its config asks for it (unchanged); the stated narration
/// ratio is the build's `branches_per_narration`.
#[tokio::test]
async fn phase5_prompt_follows_the_config() {
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Builder).cache_ttl = Some(CacheTtl::OneHour);
    roles.get_mut(Role::Judge).cache_ttl = Some(CacheTtl::FiveMinutes);
    let mut c = cfg(5, 0);
    c.branches_per_narration = 3;
    let (b, j) = add_requests(roles, c).await;
    assert_eq!(b.len(), 1);
    assert_eq!(
        cache_breakpoints(&b[0]),
        system_breakpoint(json!({"type": "ephemeral", "ttl": "1h"}))
    );
    let system = system_text(&b[0]);
    assert_eq!(system, prompts::implement_system(3));
    assert!(system.contains("decision_points / 3"), "{system}");
    assert_eq!(
        cache_breakpoints(&j[0]),
        vec![("/cache_control".to_owned(), json!({"type": "ephemeral"}))]
    );

    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Builder).cache_ttl = None;
    let (b, _) = add_requests(roles, cfg(5, 0)).await;
    assert_eq!(cache_breakpoints(&b[0]), vec![]);
    assert_eq!(system_text(&b[0]), prompts::implement_system(2));
}
