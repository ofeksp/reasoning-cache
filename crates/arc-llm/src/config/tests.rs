use super::*;
use crate::wire::Message;
use std::collections::HashMap;

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let m: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    move |k| m.get(k).cloned()
}

#[test]
fn role_configs_resolve_every_role() {
    let vars = [("ARC_EFFORT_JUDGE", "low")];
    let roles = RoleConfigs::resolve(env(&vars)).unwrap();
    for role in Role::ALL {
        assert_eq!(
            roles.get(role),
            &RoleConfig::resolve(role, env(&vars)).unwrap()
        );
    }
    assert_eq!(roles.get(Role::Judge).effort, Effort::Low);
    assert_eq!(RoleConfigs::default(), RoleConfigs::defaults());
    let bad = RoleConfigs::resolve(env(&[("ARC_MAX_TOKENS_SOURCE", "0")]));
    assert!(matches!(bad, Err(ConfigError::InvalidMaxTokens { .. })));
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Target).max_tokens = NonZeroU32::MIN;
    assert_eq!(roles.get(Role::Target).max_tokens, NonZeroU32::MIN);
}

fn tokens(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap()
}

#[test]
fn defaults_follow_d4_d9() {
    for role in Role::ALL {
        let c = RoleConfig::resolve(role, env(&[])).unwrap();
        assert_eq!(c, RoleConfig::default_for(role));
        assert_eq!(c.thinking_display, ThinkingDisplay::Omitted);
        assert_eq!(c.fallbacks, Vec::<String>::new());
        // Spec 04: only B caches by default (its long transcript prompt is reused).
        let want_ttl = (role == Role::Builder).then_some(CacheTtl::FiveMinutes);
        assert_eq!(c.cache_ttl, want_ttl, "{role}");
        if role == Role::Target {
            assert_eq!(c.model, "claude-haiku-5-5");
            assert_eq!(c.effort, Effort::Low);
            assert_eq!(c.max_tokens, tokens(2048));
        } else {
            assert_eq!(c.model, "claude-opus-5-5");
            assert_eq!(c.effort, Effort::High);
            assert_eq!(c.max_tokens, tokens(16000));
        }
    }
}

#[test]
fn env_overrides_and_invalid_values() {
    let c = RoleConfig::resolve(
        Role::Target,
        env(&[
            ("ARC_MODEL_TARGET", "claude-opus-5-5"),
            ("ARC_EFFORT_TARGET", "xhigh"),
            ("ARC_MAX_TOKENS_TARGET", "4096"),
            ("ARC_EFFORT_SOURCE", "max"),
        ]),
    )
    .unwrap();
    assert_eq!(c.model, "claude-opus-5-5");
    assert_eq!(c.effort, Effort::XHigh);
    assert_eq!(c.max_tokens, tokens(4096));

    for (s, e) in [
        ("low", Effort::Low),
        ("medium", Effort::Medium),
        ("high", Effort::High),
        ("xhigh", Effort::XHigh),
        ("max", Effort::Max),
    ] {
        let c = RoleConfig::resolve(Role::Judge, env(&[("ARC_EFFORT_JUDGE", s)])).unwrap();
        assert_eq!(c.effort, e);
    }

    // Blank values are treated as unset (the default), like ARC_MODEL_*.
    let c = RoleConfig::resolve(
        Role::Judge,
        env(&[("ARC_EFFORT_JUDGE", " "), ("ARC_MAX_TOKENS_JUDGE", "  ")]),
    )
    .unwrap();
    assert_eq!((c.effort, c.max_tokens), (Effort::High, tokens(16000)));

    for bad in ["HIGH", "extreme", "1"] {
        let err =
            RoleConfig::resolve(Role::Source, env(&[("ARC_EFFORT_SOURCE", bad)])).unwrap_err();
        assert!(matches!(err, ConfigError::InvalidEffort { .. }), "{bad}");
        assert!(err.to_string().contains("ARC_EFFORT_SOURCE"));
    }

    for (ok, want) in [("1", 1), (" 4096 ", 4096), ("4294967295", u32::MAX)] {
        let c =
            RoleConfig::resolve(Role::Generator, env(&[("ARC_MAX_TOKENS_GENERATOR", ok)])).unwrap();
        assert_eq!(c.max_tokens, tokens(want), "{ok:?}");
    }
    for bad in ["0", "-1", "lots", "4294967296", "1.5"] {
        let err = RoleConfig::resolve(Role::Builder, env(&[("ARC_MAX_TOKENS_BUILDER", bad)]))
            .unwrap_err();
        let ConfigError::InvalidMaxTokens { var, value } = err else {
            unreachable!("{bad}: {err:?}");
        };
        assert_eq!(
            (var.as_str(), value.as_str()),
            ("ARC_MAX_TOKENS_BUILDER", bad)
        );
    }
}

#[test]
fn haiku_rejects_fallbacks() {
    let msgs = || vec![Message::user("x")];
    let with = |role, vars: &[(&str, &str)]| {
        let mut c = RoleConfig::resolve(role, env(vars)).unwrap();
        c.fallbacks = vec!["claude-sonnet-5".into()];
        c
    };

    assert!(
        RoleConfig::default_for(Role::Target)
            .request(vec![], msgs())
            .is_ok()
    );
    let err = with(Role::Target, &[]).request(vec![], msgs()).unwrap_err();
    assert!(matches!(err, ConfigError::FallbacksUnsupported { .. }));

    // The check is by model, not by role.
    let haiku_s = with(Role::Source, &[("ARC_MODEL_SOURCE", "claude-haiku-5-5")]);
    assert!(haiku_s.request(vec![], msgs()).is_err());
    let opus_t = with(Role::Target, &[("ARC_MODEL_TARGET", "claude-opus-5-5")]);
    assert!(opus_t.request(vec![], msgs()).is_ok());
    let haiku6 = with(Role::Judge, &[("ARC_MODEL_JUDGE", "claude-haiku-6")]);
    assert!(haiku6.request(vec![], msgs()).is_err());

    assert!(with(Role::Source, &[]).request(vec![], msgs()).is_ok());
}
