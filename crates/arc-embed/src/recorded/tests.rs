//! A3–A6 of spec M5/05 (D63 e, f).

use std::sync::Mutex;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;

use super::*;

/// A deterministic test embedder of `dim` dimensions. A batch of more than one text returns
/// each vector with its first component one ULP up (as D21's batch shapes change low bits), so
/// batch and single results differ. Logs every batch it is asked for.
#[derive(Debug)]
struct Scripted {
    dim: usize,
    calls: Mutex<Vec<Vec<String>>>,
}

impl Scripted {
    fn new(dim: usize) -> Arc<Self> {
        Arc::new(Self {
            dim,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn single(&self, text: &str) -> Embedding {
        let seed = record_key(text);
        let raw: Vec<f32> = (0..self.dim)
            .map(|i| {
                let b = seed.as_bytes()[i % seed.len()];
                f32::from(b) - 80.0 + f32::from(u16::try_from(i % 7).unwrap())
            })
            .collect();
        Embedding::new(raw).unwrap()
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

impl Embedder for Scripted {
    fn dim(&self) -> usize {
        self.dim
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        self.calls
            .lock()
            .unwrap()
            .push(texts.iter().map(|t| (*t).to_owned()).collect());
        Ok(texts
            .iter()
            .map(|t| {
                let e = self.single(t);
                if texts.len() == 1 {
                    return e;
                }
                let mut v = e.as_slice().to_vec();
                v[0] = f32::from_bits(v[0].to_bits() + 1);
                Embedding::from_unit(v).unwrap()
            })
            .collect())
    }
}

fn profile(dim: usize) -> EmbeddingProfile {
    EmbeddingProfile::pinned_gemma(dim).unwrap()
}

fn bits(v: &[Embedding]) -> Vec<Vec<u32>> {
    v.iter()
        .map(|e| e.as_slice().iter().map(|x| x.to_bits()).collect())
        .collect()
}

/// A private temporary directory and its records subdirectory.
fn records_dir() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("embeddings");
    std::fs::create_dir(&dir).unwrap();
    (tmp, dir)
}

fn record_err(e: EmbedError) -> RecordError {
    match e {
        EmbedError::Record(r) => r,
        other => panic!("not a record error: {other:?}"),
    }
}

/// The full message chain of an error.
fn chain(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut src = e.source();
    while let Some(s) = src {
        out.push_str(": ");
        out.push_str(&s.to_string());
        src = s.source();
    }
    out
}

fn mkfifo(path: &Path) {
    let made = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .unwrap();
    assert!(made.success());
}

/// Runs `f` on another thread and fails if it does not return within 10 s.
fn promptly<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(10))
        .expect("blocked: did not return within 10 s")
}

#[test]
fn record_key_is_domain_tagged_and_length_prefixed() {
    let key = record_key("abc");
    assert_eq!(key.len(), 64);
    assert_ne!(key, crate::pins::sha256_hex(b"abc"));
    let mut manual = KEY_DOMAIN.to_vec();
    manual.extend_from_slice(&3_u64.to_le_bytes());
    manual.extend_from_slice(b"abc");
    assert_eq!(key, crate::pins::sha256_hex(&manual));
    assert_eq!(record_file_name("abc"), format!("{key}.json"));
    assert_ne!(record_key(""), record_key("\0"));
}

/// A3: recording returns the inner vectors unchanged for new texts; replay gives the same bits
/// in caller order, duplicates included.
#[test]
fn record_then_replay_is_bit_identical() {
    let (_tmp, dir) = records_dir();
    let p = profile(128);
    let inner = Scripted::new(128);
    let rec = RecordingEmbedder::new(inner.clone(), &p, &dir).unwrap();
    let texts = ["beta", "alpha", "beta", "", "gamma ✓"];
    let recorded = rec.embed(&texts).unwrap();
    // The inner embedder saw each distinct text once, in first-occurrence order.
    assert_eq!(inner.calls(), [vec!["beta", "alpha", "", "gamma ✓"]]);
    let direct = inner.embed(&["beta", "alpha", "", "gamma ✓"]).unwrap();
    assert_eq!(
        bits(&recorded),
        bits(&[
            direct[0].clone(),
            direct[1].clone(),
            direct[0].clone(),
            direct[2].clone(),
            direct[3].clone()
        ])
    );
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        4,
        "one file per text"
    );

    let replay = RecordedEmbedder::open(&dir, &p).unwrap();
    assert_eq!(replay.dim(), 128);
    assert_eq!(replay.profile_id(), &p.id());
    let order = ["gamma ✓", "beta", "beta", "alpha", "", "beta"];
    let got = replay.embed(&order).unwrap();
    let want: Vec<Embedding> = order
        .iter()
        .map(|t| recorded[texts.iter().position(|x| x == t).unwrap()].clone())
        .collect();
    assert_eq!(bits(&got), bits(&want));
    assert_eq!(replay.embed(&[]).unwrap(), Vec::<Embedding>::new());
    assert_eq!(
        bits(&[replay.embed_one("alpha").unwrap()]),
        bits(&recorded[1..2])
    );
}

/// A3: a text with a record (this run, or from before) gets the recorded bits, also when the
/// inner embedder would now return different ones (batch vs single differ by one ULP).
#[test]
fn recorded_vector_wins_over_a_fresh_one() {
    let (_tmp, dir) = records_dir();
    let p = profile(128);
    let inner = Scripted::new(128);
    let rec = RecordingEmbedder::new(inner.clone(), &p, &dir).unwrap();
    let batch = rec.embed(&["x", "y"]).unwrap();
    let fresh_single = inner.single("x");
    assert_ne!(
        bits(&batch[..1]),
        bits(std::slice::from_ref(&fresh_single)),
        "the test embedder must differ between batch and single"
    );
    // This run: alone, `x` gets its batch bits, and the inner embedder is not asked again.
    let alone = rec.embed(&["x"]).unwrap();
    assert_eq!(bits(&alone), bits(&batch[..1]));
    assert_eq!(inner.calls().len(), 1);
    // A mixed call computes only the new text (alone, so unperturbed) and records it.
    let mixed = rec.embed(&["y", "z", "x"]).unwrap();
    assert_eq!(inner.calls()[1], vec!["z"]);
    assert_eq!(
        bits(&[mixed[0].clone(), mixed[2].clone()]),
        bits(&[batch[1].clone(), batch[0].clone()])
    );
    assert_eq!(bits(&mixed[1..2]), bits(&[inner.single("z")]));
    // From before: a new recorder over the same directory.
    let inner2 = Scripted::new(128);
    let again = RecordingEmbedder::new(inner2.clone(), &p, &dir).unwrap();
    assert_eq!(bits(&again.embed(&["x"]).unwrap()), bits(&batch[..1]));
    assert_eq!(inner2.calls().len(), 0);
    // Replay agrees.
    let replay = RecordedEmbedder::open(&dir, &p).unwrap();
    assert_eq!(
        bits(&replay.embed(&["x", "y", "z"]).unwrap()),
        bits(&[batch[0].clone(), batch[1].clone(), mixed[1].clone()])
    );
}

/// The record of `text` in `dir`, as JSON.
fn read_json(dir: &Path, text: &str) -> Value {
    serde_json::from_slice(&std::fs::read(dir.join(record_file_name(text))).unwrap()).unwrap()
}

fn write_json(dir: &Path, text: &str, v: &Value) {
    std::fs::write(
        dir.join(record_file_name(text)),
        serde_json::to_vec(v).unwrap(),
    )
    .unwrap();
}

/// The vector of a record, decoded.
fn vector_of(v: &Value) -> Vec<f32> {
    hex::decode(v["vector"].as_str().unwrap())
        .unwrap()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

fn encode(values: &[f32]) -> String {
    hex::encode(
        values
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect::<Vec<u8>>(),
    )
}

/// A4: every malformed record is refused by replay and by recording, with a typed error naming
/// the file escaped (the directory name has a newline).
#[test]
#[allow(clippy::too_many_lines)] // one table of refusals
fn each_malformed_record_is_refused() {
    type Edit = Box<dyn Fn(&mut Value)>;
    type Case<'a> = (&'a str, Edit, fn(&RecordError) -> bool);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("emb\nrecords");
    std::fs::create_dir(&dir).unwrap();
    let p = profile(128);
    RecordingEmbedder::new(Scripted::new(128), &p, &dir)
        .unwrap()
        .embed(&["t"])
        .unwrap();
    let good = read_json(&dir, "t");
    assert_eq!(good["format"], RECORD_FORMAT);
    assert_eq!(good["version"], RECORD_VERSION);
    assert_eq!(good["profile"], p.id().as_str());
    assert_eq!(good["text_bytes"], 1);
    assert_eq!(good["dim"], 128);
    let unit = vector_of(&good);

    let set =
        |k: &'static str, v: Value| -> Edit { Box::new(move |j: &mut Value| j[k] = v.clone()) };
    let with_vector = |f: fn(&mut Vec<f32>)| -> Edit {
        let mut v = unit.clone();
        f(&mut v);
        let hex = encode(&v);
        Box::new(move |j: &mut Value| j["vector"] = Value::from(hex.clone()))
    };
    let other_profile = profile(256).id().to_string();
    let cases: Vec<Case> = vec![
        (
            "other profile",
            set("profile", Value::from(other_profile.clone())),
            |e| matches!(e, RecordError::ProfileMismatch { .. }),
        ),
        ("dimension", set("dim", Value::from(256)), |e| {
            matches!(
                e,
                RecordError::Invalid {
                    problem: RecordProblem::Dimension {
                        expected: 128,
                        got: 256
                    },
                    ..
                }
            )
        }),
        (
            "short vector",
            with_vector(|v| {
                v.pop();
            }),
            |e| {
                matches!(
                    e,
                    RecordError::Invalid {
                        problem: RecordProblem::VectorLength {
                            expected: 1024,
                            got: 1016
                        },
                        ..
                    }
                )
            },
        ),
        ("long vector", with_vector(|v| v.push(0.0)), |e| {
            matches!(
                e,
                RecordError::Invalid {
                    problem: RecordProblem::VectorLength {
                        expected: 1024,
                        got: 1032
                    },
                    ..
                }
            )
        }),
        ("NaN", with_vector(|v| v[3] = f32::NAN), |e| {
            matches!(
                e,
                RecordError::Invalid {
                    problem: RecordProblem::NonFinite,
                    ..
                }
            )
        }),
        ("infinity", with_vector(|v| v[127] = f32::INFINITY), |e| {
            matches!(
                e,
                RecordError::Invalid {
                    problem: RecordProblem::NonFinite,
                    ..
                }
            )
        }),
        (
            "norm 0.9995",
            with_vector(|v| v.iter_mut().for_each(|x| *x *= 0.9995)),
            |e| {
                matches!(
                    e,
                    RecordError::Invalid {
                        problem: RecordProblem::NotUnit { .. },
                        ..
                    }
                )
            },
        ),
        (
            "norm 1.0005",
            with_vector(|v| v.iter_mut().for_each(|x| *x *= 1.0005)),
            |e| {
                matches!(
                    e,
                    RecordError::Invalid {
                        problem: RecordProblem::NotUnit { .. },
                        ..
                    }
                )
            },
        ),
        (
            "not hex",
            set("vector", Value::from("zz".repeat(512))),
            |e| {
                matches!(
                    e,
                    RecordError::Invalid {
                        problem: RecordProblem::Hex,
                        ..
                    }
                )
            },
        ),
        ("unknown field", set("text", Value::from("x")), |e| {
            matches!(
                e,
                RecordError::Invalid {
                    problem: RecordProblem::Parse(_),
                    ..
                }
            )
        }),
        (
            "missing field",
            Box::new(|j: &mut Value| {
                j.as_object_mut().unwrap().remove("dim");
            }),
            |e| {
                matches!(
                    e,
                    RecordError::Invalid {
                        problem: RecordProblem::Parse(_),
                        ..
                    }
                )
            },
        ),
        ("wrong type", set("dim", Value::from("128")), |e| {
            matches!(
                e,
                RecordError::Invalid {
                    problem: RecordProblem::Parse(_),
                    ..
                }
            )
        }),
        (
            "format tag",
            set("format", Value::from("arc-embedding-recorx")),
            |e| {
                matches!(
                    e,
                    RecordError::Invalid {
                        problem: RecordProblem::Format { .. },
                        ..
                    }
                )
            },
        ),
        ("version", set("version", Value::from(2)), |e| {
            matches!(
                e,
                RecordError::Invalid {
                    problem: RecordProblem::Format { version: 2, .. },
                    ..
                }
            )
        }),
        ("text length", set("text_bytes", Value::from(2)), |e| {
            matches!(
                e,
                RecordError::Invalid {
                    problem: RecordProblem::TextLength {
                        expected: 1,
                        got: 2
                    },
                    ..
                }
            )
        }),
    ];
    let shown = format!(
        "{:?}",
        dir.join(record_file_name("t")).display().to_string()
    );
    for (what, edit, expected) in cases {
        let mut j = good.clone();
        edit(&mut j);
        write_json(&dir, "t", &j);
        let replay = RecordedEmbedder::open(&dir, &p).unwrap();
        let recording = RecordingEmbedder::new(Scripted::new(128), &p, &dir).unwrap();
        for (side, err) in [
            ("replay", replay.embed(&["t"]).unwrap_err()),
            ("record", recording.embed(&["t"]).unwrap_err()),
        ] {
            let msg = chain(&err);
            let err = record_err(err);
            assert!(expected(&err), "{what} ({side}): {err:?}");
            assert!(
                msg.contains(&shown[1..shown.len() - 1]),
                "{what} ({side}): {msg}"
            );
            assert!(
                !msg.contains("emb\nrecords"),
                "{what} ({side}): unescaped: {msg}"
            );
        }
    }
    // The good record is accepted again, and the profile mismatch names both ids.
    write_json(&dir, "t", &good);
    assert!(
        RecordedEmbedder::open(&dir, &p)
            .unwrap()
            .embed(&["t"])
            .is_ok()
    );
    let mut j = good.clone();
    j["profile"] = Value::from(other_profile.clone());
    write_json(&dir, "t", &j);
    let msg = RecordedEmbedder::open(&dir, &p)
        .unwrap()
        .embed(&["t"])
        .unwrap_err()
        .to_string();
    assert!(
        msg.contains(&other_profile) && msg.contains(p.id().as_str()),
        "{msg}"
    );
}

/// A4: at the cap a record is read, one byte over it is refused; a symlink, FIFO (without
/// blocking) or directory at a record's name is refused; a records directory that is a
/// symlink, a file or missing is refused.
#[test]
fn cap_edge_and_non_regular_entries() {
    let (tmp, dir) = records_dir();
    let p = profile(768);
    RecordingEmbedder::new(Scripted::new(768), &p, &dir)
        .unwrap()
        .embed(&["t"])
        .unwrap();
    let path = dir.join(record_file_name("t"));
    let mut bytes = std::fs::read(&path).unwrap();
    assert!(bytes.len() < 6400, "{} bytes", bytes.len());
    bytes.resize(usize::try_from(RECORD_MAX_BYTES).unwrap(), b' ');
    std::fs::write(&path, &bytes).unwrap();
    let replay = RecordedEmbedder::open(&dir, &p).unwrap();
    assert!(replay.embed(&["t"]).is_ok(), "at the cap");
    bytes.push(b' ');
    std::fs::write(&path, &bytes).unwrap();
    let err = record_err(replay.embed(&["t"]).unwrap_err());
    assert!(
        matches!(&err, RecordError::File { problem: ModelFileProblem::TooLarge { size, max }, .. }
            if *size == RECORD_MAX_BYTES + 1 && *max == RECORD_MAX_BYTES),
        "{err:?}"
    );
    assert_eq!(RECORD_MAX_BYTES, 8192);

    let non_regular = |make: &dyn Fn(&Path), want: ModelFileProblem| {
        std::fs::remove_file(&path)
            .or_else(|_| std::fs::remove_dir(&path))
            .unwrap();
        make(&path);
        for side in ["replay", "record"] {
            let (d, p2) = (dir.clone(), p.clone());
            let err = promptly(move || {
                if side == "replay" {
                    RecordedEmbedder::open(&d, &p2).unwrap().embed(&["t"])
                } else {
                    RecordingEmbedder::new(Scripted::new(768), &p2, &d)
                        .unwrap()
                        .embed(&["t"])
                }
                .unwrap_err()
            });
            let err = record_err(err);
            assert!(
                matches!(&err, RecordError::File { problem, .. } if *problem == want),
                "{side}: {err:?}"
            );
        }
    };
    let target = tmp.path().join("elsewhere.json");
    std::fs::write(&target, &bytes[..bytes.len() - 1]).unwrap();
    #[cfg(unix)]
    non_regular(
        &|p| std::os::unix::fs::symlink(&target, p).unwrap(),
        ModelFileProblem::Symlink,
    );
    #[cfg(unix)]
    non_regular(&|p| mkfifo(p), ModelFileProblem::NotRegular);
    non_regular(
        &|p| std::fs::create_dir(p).unwrap(),
        ModelFileProblem::NotRegular,
    );

    // The records directory itself.
    let dir_problem = |d: &Path| match RecordedEmbedder::open(d, &p).map(|_| ()).unwrap_err() {
        EmbedError::Record(RecordError::Directory { problem, .. }) => problem,
        other => panic!("{other:?}"),
    };
    #[cfg(unix)]
    {
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert_eq!(dir_problem(&link), DirProblem::Symlink);
        assert!(matches!(
            RecordingEmbedder::new(Scripted::new(768), &p, &link).map(|_| ()),
            Err(EmbedError::Record(RecordError::Directory {
                problem: DirProblem::Symlink,
                ..
            }))
        ));
    }
    assert_eq!(dir_problem(&target), DirProblem::NotADirectory);
    assert_eq!(dir_problem(&tmp.path().join("absent")), DirProblem::Missing);
}

/// A4: a record of another profile is a distinct error naming both ids, not a miss; an empty
/// directory is a miss naming only the key and the byte length.
#[test]
fn profile_mismatch_is_not_a_miss() {
    let (_tmp, dir) = records_dir();
    let p768 = profile(768);
    RecordingEmbedder::new(Scripted::new(768), &p768, &dir)
        .unwrap()
        .embed(&["question"])
        .unwrap();
    let p256 = profile(256);
    let err = record_err(
        RecordedEmbedder::open(&dir, &p256)
            .unwrap()
            .embed(&["question"])
            .unwrap_err(),
    );
    match &err {
        RecordError::ProfileMismatch {
            expected, found, ..
        } => {
            assert_eq!(expected, p256.id().as_str());
            assert_eq!(found, p768.id().as_str());
        }
        other => panic!("{other:?}"),
    }
    // Recording under the other profile refuses it too, and writes nothing.
    let err = record_err(
        RecordingEmbedder::new(Scripted::new(256), &p256, &dir)
            .unwrap()
            .embed(&["question"])
            .unwrap_err(),
    );
    assert!(
        matches!(err, RecordError::ProfileMismatch { .. }),
        "{err:?}"
    );
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);

    let (_tmp2, empty) = records_dir();
    let err = record_err(
        RecordedEmbedder::open(&empty, &p768)
            .unwrap()
            .embed(&["question"])
            .unwrap_err(),
    );
    assert_eq!(
        err,
        RecordError::Missing {
            key: record_key("question"),
            text_bytes: 8
        }
    );
}

/// A4: replay and recording refuse `max_batch + 1` texts before reading anything, and accept
/// `max_batch`, duplicates allowed.
#[test]
fn batch_limit_matches_live() {
    let (_tmp, dir) = records_dir();
    let mut p = profile(128);
    p.max_batch = 3;
    let inner = Scripted::new(128);
    let rec = RecordingEmbedder::new(inner.clone(), &p, &dir).unwrap();
    assert!(rec.embed(&["a", "a", "b"]).is_ok());
    let err = record_err(rec.embed(&["c", "d", "e", "f"]).unwrap_err());
    assert_eq!(err, RecordError::BatchTooLarge { got: 4, max: 3 });
    assert_eq!(inner.calls().len(), 1, "refused before the inner embedder");
    let replay = RecordedEmbedder::open(&dir, &p).unwrap();
    assert_eq!(replay.embed(&["a", "b", "a"]).unwrap().len(), 3);
    // Unrecorded texts: refused for the batch size, before any read (else a miss).
    let err = record_err(replay.embed(&["x", "y", "z", "a"]).unwrap_err());
    assert_eq!(err, RecordError::BatchTooLarge { got: 4, max: 3 });
    let err = record_err(replay.embed(&["a", "a", "a", "a"]).unwrap_err());
    assert_eq!(err, RecordError::BatchTooLarge { got: 4, max: 3 });
    // The pinned profile keeps the live embedder's limit.
    assert_eq!(profile(768).max_batch, 256);
}

/// A5: a replay of recorded texts succeeds with unrelated and malformed files beside them.
#[test]
fn unrelated_files_are_not_read() {
    let (_tmp, dir) = records_dir();
    let p = profile(128);
    let recorded = RecordingEmbedder::new(Scripted::new(128), &p, &dir)
        .unwrap()
        .embed(&["one", "two"])
        .unwrap();
    std::fs::write(dir.join("notes.txt"), b"not a record").unwrap();
    std::fs::write(dir.join(record_file_name("other")), b"{ malformed").unwrap();
    std::fs::write(
        dir.join("huge.json"),
        vec![b' '; usize::try_from(RECORD_MAX_BYTES * 4).unwrap()],
    )
    .unwrap();
    std::fs::create_dir(dir.join("sub")).unwrap();
    #[cfg(unix)]
    mkfifo(&dir.join(record_file_name("fifo")));
    let d = dir.clone();
    let got = promptly(move || {
        RecordedEmbedder::open(&d, &p)
            .unwrap()
            .embed(&["two", "one"])
            .unwrap()
    });
    assert_eq!(
        bits(&got),
        bits(&[recorded[1].clone(), recorded[0].clone()])
    );
}

/// A6: no record and no error contains the embedded text.
#[test]
fn records_and_errors_hold_no_text() {
    let (_tmp, dir) = records_dir();
    let p = profile(128);
    // Secret-shaped, assembled at run time so the secret scan does not flag the source.
    let secret = &format!("{}-{}-SENTINEL-do-not-leak-0123456789", "sk-ant", "api03");
    let rec = RecordingEmbedder::new(Scripted::new(128), &p, &dir).unwrap();
    rec.embed(&[secret, "plain"]).unwrap();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        assert!(!name.contains("SENTINEL"), "{name}");
        let bytes = std::fs::read(entry.path()).unwrap();
        assert!(
            !bytes.windows(8).any(|w| w == b"SENTINEL"),
            "{name} holds the text"
        );
        assert!(u64::try_from(bytes.len()).unwrap() <= RECORD_MAX_BYTES);
    }
    let missed = format!("{secret}-missed");
    let (_tmp2, empty) = records_dir();
    let err = RecordedEmbedder::open(&empty, &p)
        .unwrap()
        .embed(&[&missed])
        .unwrap_err();
    let msg = format!("{} {err:?}", chain(&err));
    assert!(!msg.contains("SENTINEL"), "{msg}");
    assert!(msg.contains(&record_key(&missed)), "{msg}");
    assert!(msg.contains(&missed.len().to_string()), "{msg}");
    // Every refusal of a recorded text leaves the text out too.
    write_json(&dir, secret, &Value::from("garbage"));
    for err in [
        RecordedEmbedder::open(&dir, &p)
            .unwrap()
            .embed(&[secret])
            .unwrap_err(),
        rec.embed(&[secret]).unwrap_err(),
    ] {
        let msg = format!("{} {err:?}", chain(&err));
        assert!(!msg.contains("SENTINEL"), "{msg}");
    }
}

/// A4/f: recording over a FIFO at a record's name returns an error at once, and so does a
/// publish over one (the no-clobber rename refuses it, and the re-read refuses the FIFO).
#[cfg(unix)]
#[test]
fn recording_over_a_fifo_returns_promptly() {
    let (_tmp, dir) = records_dir();
    let p = profile(128);
    mkfifo(&dir.join(record_file_name("piped")));
    let d = dir.clone();
    let err = promptly(move || {
        RecordingEmbedder::new(Scripted::new(128), &p, &d)
            .unwrap()
            .embed(&["piped"])
            .unwrap_err()
    });
    assert!(matches!(
        record_err(err),
        RecordError::File {
            problem: ModelFileProblem::NotRegular,
            ..
        }
    ));
}

/// D63 f: a publish never replaces an existing record; when one appears between the read and
/// the publish, that record is used.
#[test]
fn publish_never_replaces_an_existing_record() {
    let (_tmp, dir) = records_dir();
    let p = profile(128);
    let first = RecordingEmbedder::new(Scripted::new(128), &p, &dir).unwrap();
    let x = first.embed(&["x", "y"]).unwrap();
    let records = Records::open(dir.clone(), &p).unwrap();
    let other = Scripted::new(128).single("x");
    assert_ne!(bits(std::slice::from_ref(&other)), bits(&x[..1]));
    let used = records.write("x", other).unwrap();
    assert_eq!(bits(&[used]), bits(&x[..1]));
    assert_eq!(bits(&[records.read("x").unwrap().unwrap()]), bits(&x[..1]));
    // No temporary file is left behind.
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
}

#[test]
fn recording_checks_the_inner_dimension() {
    let (_tmp, dir) = records_dir();
    assert!(matches!(
        RecordingEmbedder::new(Scripted::new(256), &profile(128), &dir).map(|_| ()),
        Err(EmbedError::DimensionMismatch {
            expected: 128,
            got: 256
        })
    ));
}
