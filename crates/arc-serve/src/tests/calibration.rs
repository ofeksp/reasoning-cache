//! D1: the calibration file.

use super::PROFILE;
use crate::{Calibration, CalibrationError, MAX_CALIBRATION_BYTES};

fn file(profile: &str, min_score: &str, min_margin: &str) -> String {
    format!(
        r#"{{"format": "arc-serve-calibration", "version": 1, "profile": "{profile}", "min_score": {min_score}, "min_margin": {min_margin}}}"#
    )
}

fn parse(text: &str) -> Result<Calibration, CalibrationError> {
    Calibration::parse(text.as_bytes(), PROFILE)
}

#[test]
fn a_valid_file_is_read_and_bound_to_its_profile() {
    let c = parse(&file(PROFILE, "0.82", "0.05")).unwrap();
    assert_eq!(c.profile(), PROFILE);
    assert!((c.min_score() - 0.82).abs() < 1e-7);
    assert!((c.min_margin() - 0.05).abs() < 1e-7);
}

#[test]
fn range_boundaries_are_inclusive_except_the_margin_top() {
    for (score, margin) in [("-1", "0"), ("1", "0"), ("1.0", "1.999")] {
        assert!(
            parse(&file(PROFILE, score, margin)).is_ok(),
            "{score} {margin}"
        );
    }
    for score in ["1.0000001", "-1.0000001", "1.5", "-2"] {
        let err = parse(&file(PROFILE, score, "0.1")).unwrap_err();
        assert!(
            matches!(err, CalibrationError::MinScore(_)),
            "{score}: {err}"
        );
    }
    for margin in ["2", "2.0", "-0.0001", "5"] {
        let err = parse(&file(PROFILE, "0.5", margin)).unwrap_err();
        assert!(
            matches!(err, CalibrationError::MinMargin(_)),
            "{margin}: {err}"
        );
    }
}

#[test]
fn a_file_for_another_profile_is_refused() {
    let other = "f".repeat(64);
    let err = parse(&file(&other, "0.8", "0.1")).unwrap_err();
    let CalibrationError::ProfileMismatch { file, embedder } = err else {
        panic!("{err}")
    };
    assert_eq!(
        (file.as_str(), embedder.as_str()),
        (other.as_str(), PROFILE)
    );
}

#[test]
fn a_profile_that_is_not_64_lower_hex_is_refused_unechoed() {
    let upper = PROFILE.to_uppercase();
    let short = &PROFILE[..63];
    let long = format!("{PROFILE}0");
    let secretish = format!("sk-ant-{}", &PROFILE[7..]);
    for bad in [upper.as_str(), short, long.as_str(), secretish.as_str()] {
        let err = parse(&file(bad, "0.8", "0.1")).unwrap_err();
        assert!(matches!(err, CalibrationError::Profile), "{bad}: {err}");
        assert!(!err.to_string().contains(bad));
    }
}

#[test]
fn format_and_version_are_checked() {
    let wrong_format = file(PROFILE, "0.8", "0.1").replace("arc-serve-calibration", "arc-other");
    assert!(matches!(
        parse(&wrong_format),
        Err(CalibrationError::Format)
    ));
    let v2 = file(PROFILE, "0.8", "0.1").replace("\"version\": 1", "\"version\": 2");
    assert!(matches!(parse(&v2), Err(CalibrationError::Version(2))));
    let float = file(PROFILE, "0.8", "0.1").replace("\"version\": 1", "\"version\": 1.0");
    assert!(matches!(parse(&float), Err(CalibrationError::Parse { .. })));
}

#[test]
fn the_json_is_strict() {
    let good = file(PROFILE, "0.8", "0.1");
    let unknown = good.replace('}', r#", "extra": 1}"#);
    let missing = good.replace(r#", "min_margin": 0.1"#, "");
    let duplicate = good.replace('}', r#", "min_score": 0.1}"#);
    let trailing_comma = good.replace('}', ",}");
    let trailing_text = format!("{good} x");
    let nan = good.replace("0.8", "NaN");
    let string = good.replace("0.8", "\"0.8\"");
    for bad in [
        unknown,
        missing,
        duplicate,
        trailing_comma,
        trailing_text,
        nan,
        string,
    ] {
        assert!(
            matches!(parse(&bad), Err(CalibrationError::Parse { .. })),
            "{bad}"
        );
    }
}

#[test]
fn the_size_cap_is_checked_before_parsing() {
    assert_eq!(MAX_CALIBRATION_BYTES, 65_536, "64 KiB (spec Bounds)");
    let good = file(PROFILE, "0.8", "0.1");
    let pad = MAX_CALIBRATION_BYTES - good.len();
    let at_cap = format!("{good}{}", " ".repeat(pad));
    assert_eq!(at_cap.len(), MAX_CALIBRATION_BYTES);
    assert!(parse(&at_cap).is_ok());
    let over = format!("{at_cap} ");
    assert!(matches!(
        parse(&over),
        Err(CalibrationError::TooLarge { len }) if len == MAX_CALIBRATION_BYTES + 1
    ));
    // Garbage over the cap is refused for its size, not parsed.
    let garbage = "x".repeat(MAX_CALIBRATION_BYTES + 1);
    assert!(matches!(
        parse(&garbage),
        Err(CalibrationError::TooLarge { .. })
    ));
}
