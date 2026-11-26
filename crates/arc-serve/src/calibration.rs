//! IS1's settings (§2.2.2 IS1 searches the entry points "with a threshold"; the paper gives no
//! value, D8): a calibration file bound to one embedder profile (D67 c, D1). There is no
//! default and no constant: scores from another embedder mean nothing under these values.

use serde::Deserialize;

/// The `format` field of a calibration file.
pub const CALIBRATION_FORMAT: &str = "arc-serve-calibration";

/// The only `version` this build reads.
pub const CALIBRATION_VERSION: u64 = 1;

/// Most bytes of a calibration file; the caller's reader reads at most this (plus one, to
/// refuse a larger file), and [`Calibration::parse`] refuses more.
pub const MAX_CALIBRATION_BYTES: usize = 64 * 1024;

/// Why a calibration file was refused. Nothing here echoes text from the file or the caller
/// except a profile that is 64 lower hex.
#[derive(Debug, thiserror::Error)]
pub enum CalibrationError {
    /// The file is over [`MAX_CALIBRATION_BYTES`].
    #[error("the calibration file is {len} bytes, over its cap of {MAX_CALIBRATION_BYTES}")]
    TooLarge {
        /// Its length in bytes.
        len: usize,
    },
    /// The top level is not a JSON object.
    #[error("the calibration file is not a JSON object")]
    NotAnObject,
    /// Not strict JSON of the expected shape (unknown, missing or duplicate fields included).
    /// Only the place is kept: serde's message can repeat the file's text (a field name).
    #[error("the calibration file is not valid (line {line}, column {column})")]
    Parse {
        /// 1-based line of the error.
        line: usize,
        /// 1-based column of the error.
        column: usize,
    },
    /// `format` is not [`CALIBRATION_FORMAT`].
    #[error("the calibration file's format is not {CALIBRATION_FORMAT:?}")]
    Format,
    /// `version` is not [`CALIBRATION_VERSION`].
    #[error("the calibration file has version {0}; this build reads {CALIBRATION_VERSION}")]
    Version(u64),
    /// `profile` is not 64 lower hex (not echoed).
    #[error("the calibration file's profile is not 64 lower-case hex digits")]
    Profile,
    /// The embedder profile given to [`Calibration::parse`] is not 64 lower hex (not echoed).
    #[error("the embedder profile is not 64 lower-case hex digits")]
    EmbedderProfile,
    /// The file was calibrated for another embedder profile.
    #[error("the calibration file is for embedder profile {file}, not this embedder's {embedder}")]
    ProfileMismatch {
        /// The file's profile (64 lower hex).
        file: String,
        /// The embedder's profile (64 lower hex).
        embedder: String,
    },
    /// `min_score` is outside [-1, 1].
    #[error("min_score {0} is outside [-1, 1]")]
    MinScore(f64),
    /// `min_margin` is outside [0, 2) (as read, or once rounded to `f32`).
    #[error("min_margin {0} is outside [0, 2)")]
    MinMargin(f64),
}

/// IS1's calibrated threshold and margin for one embedder profile (D67 c, D1). Made only by
/// [`Calibration::parse`] (and, in this crate, `new`), so the values are always in range.
#[derive(Debug, Clone, PartialEq)]
pub struct Calibration {
    profile: String,
    min_score: f32,
    min_margin: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: String,
    version: u64,
    profile: String,
    min_score: f64,
    min_margin: f64,
}

fn is_profile(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Calibration {
    /// Checked settings: `profile` 64 lower hex, `min_score` finite in [-1, 1], `min_margin`
    /// finite in [0, 2), both as stored (`f32`, like scores, D10).
    pub(crate) fn new(
        profile: &str,
        min_score: f64,
        min_margin: f64,
    ) -> Result<Self, CalibrationError> {
        if !is_profile(profile) {
            return Err(CalibrationError::Profile);
        }
        if !(-1.0..=1.0).contains(&min_score) {
            return Err(CalibrationError::MinScore(min_score));
        }
        #[allow(
            clippy::cast_possible_truncation,
            reason = "rounding to f32 is the point; the margin is re-checked after it"
        )]
        let (score, margin) = (min_score as f32, min_margin as f32);
        // `1.99999999` rounds to `2.0_f32`: check what is stored.
        if !(0.0..2.0).contains(&min_margin) || margin >= 2.0 {
            return Err(CalibrationError::MinMargin(min_margin));
        }
        Ok(Self {
            profile: profile.to_owned(),
            min_score: score,
            min_margin: margin,
        })
    }

    /// Reads a calibration file's bytes (strict JSON: `{"format": "arc-serve-calibration",
    /// "version": 1, "profile": "<64 hex>", "min_score": x, "min_margin": y}`, every field
    /// required, no other) and binds it to `embedder_profile` (64 lower hex).
    ///
    /// # Errors
    /// Every [`CalibrationError`]: over [`MAX_CALIBRATION_BYTES`] before parsing, then the
    /// embedder profile's form, the shape, format, version, the ranges, and a profile other
    /// than `embedder_profile`.
    pub fn parse(bytes: &[u8], embedder_profile: &str) -> Result<Self, CalibrationError> {
        if bytes.len() > MAX_CALIBRATION_BYTES {
            return Err(CalibrationError::TooLarge { len: bytes.len() });
        }
        if !is_profile(embedder_profile) {
            return Err(CalibrationError::EmbedderProfile);
        }
        // serde reads a struct from an array too (fields by position).
        if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return Err(CalibrationError::NotAnObject);
        }
        let file: File = serde_json::from_slice(bytes).map_err(|e| CalibrationError::Parse {
            line: e.line(),
            column: e.column(),
        })?;
        if file.format != CALIBRATION_FORMAT {
            return Err(CalibrationError::Format);
        }
        if file.version != CALIBRATION_VERSION {
            return Err(CalibrationError::Version(file.version));
        }
        let calibration = Self::new(&file.profile, file.min_score, file.min_margin)?;
        if calibration.profile != embedder_profile {
            return Err(CalibrationError::ProfileMismatch {
                file: calibration.profile,
                embedder: embedder_profile.to_owned(),
            });
        }
        Ok(calibration)
    }

    /// The embedder profile the values were calibrated for (64 lower hex).
    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// IS1's inclusive threshold, compared with [`arc_core::meets_threshold`] (D49).
    pub fn min_score(&self) -> f32 {
        self.min_score
    }

    /// The lead the best entry needs over the best other entry.
    pub fn min_margin(&self) -> f32 {
        self.min_margin
    }
}
