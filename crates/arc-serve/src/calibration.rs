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

/// Why a calibration file was refused. Nothing here echoes a profile that is not 64 lower hex.
#[derive(Debug, thiserror::Error)]
pub enum CalibrationError {
    /// The file is over [`MAX_CALIBRATION_BYTES`].
    #[error("the calibration file is {len} bytes, over its cap of {MAX_CALIBRATION_BYTES}")]
    TooLarge {
        /// Its length in bytes.
        len: usize,
    },
    /// Not strict JSON of the expected shape (unknown, missing or duplicate fields included).
    #[error("the calibration file is not valid: {0}")]
    Parse(#[from] serde_json::Error),
    /// `format` is not [`CALIBRATION_FORMAT`].
    #[error("the calibration file's format is not {CALIBRATION_FORMAT:?}")]
    Format,
    /// `version` is not [`CALIBRATION_VERSION`].
    #[error("the calibration file has version {0}; this build reads {CALIBRATION_VERSION}")]
    Version(u64),
    /// `profile` is not 64 lower hex (not echoed).
    #[error("the calibration file's profile is not 64 lower-case hex digits")]
    Profile,
    /// The file was calibrated for another embedder profile.
    #[error("the calibration file is for embedder profile {file}, not this embedder's {embedder}")]
    ProfileMismatch {
        /// The file's profile (64 lower hex).
        file: String,
        /// The embedder's profile.
        embedder: String,
    },
    /// `min_score` is outside [-1, 1].
    #[error("min_score {0} is outside [-1, 1]")]
    MinScore(f64),
    /// `min_margin` is outside [0, 2).
    #[error("min_margin {0} is outside [0, 2)")]
    MinMargin(f64),
}

/// IS1's calibrated threshold and margin for one embedder profile (D67 c, D1). Made only by
/// [`Calibration::new`] or [`Calibration::parse`], so the values are always in range.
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

impl Calibration {
    /// Checked settings: `profile` 64 lower hex, `min_score` finite in [-1, 1], `min_margin`
    /// finite in [0, 2).
    ///
    /// # Errors
    /// [`CalibrationError::Profile`], [`CalibrationError::MinScore`] or
    /// [`CalibrationError::MinMargin`].
    pub fn new(profile: &str, min_score: f64, min_margin: f64) -> Result<Self, CalibrationError> {
        let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        if profile.len() != 64 || !profile.bytes().all(hex) {
            return Err(CalibrationError::Profile);
        }
        if !(-1.0..=1.0).contains(&min_score) {
            return Err(CalibrationError::MinScore(min_score));
        }
        if !(0.0..2.0).contains(&min_margin) {
            return Err(CalibrationError::MinMargin(min_margin));
        }
        #[allow(
            clippy::cast_possible_truncation,
            reason = "both are within [-2, 2]; scores are f32 (D10)"
        )]
        let (min_score, min_margin) = (min_score as f32, min_margin as f32);
        Ok(Self {
            profile: profile.to_owned(),
            min_score,
            min_margin,
        })
    }

    /// Reads a calibration file's bytes (strict JSON: `{"format": "arc-serve-calibration",
    /// "version": 1, "profile": "<64 hex>", "min_score": x, "min_margin": y}`, every field
    /// required, no other) and binds it to `embedder_profile`.
    ///
    /// # Errors
    /// Every [`CalibrationError`]: over [`MAX_CALIBRATION_BYTES`] before parsing, then the
    /// shape, format, version, the ranges, and a profile other than `embedder_profile`.
    pub fn parse(bytes: &[u8], embedder_profile: &str) -> Result<Self, CalibrationError> {
        if bytes.len() > MAX_CALIBRATION_BYTES {
            return Err(CalibrationError::TooLarge { len: bytes.len() });
        }
        let file: File = serde_json::from_slice(bytes)?;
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
