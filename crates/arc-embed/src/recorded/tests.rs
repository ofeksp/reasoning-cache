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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        // Private whatever the umask: a recorder refuses a shared-writable directory.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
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
    // One literal name under the D63 key format, so a change to it cannot go unnoticed.
    assert_eq!(
        record_file_name("abc"),
        "b7848be269ee42f4be6b0cfe96c3d78f6330c815706e1ef9c3c93e7af987758f.json"
    );
}

/// A3: recording returns the inner vectors unchanged for new texts; replay gives the same bits
/// in caller order, duplicates included.
#[test]
fn record_then_replay_is_bit_identical() {
    let (_tmp, dir) = records_dir();
    let p = profile(128);
    let inner = Scripted::new(128);
    let rec = RecordingEmbedder::with_profile(inner.clone(), &p, &dir).unwrap();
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
        5,
        "one file per text, and the marker"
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
    let rec = RecordingEmbedder::with_profile(inner.clone(), &p, &dir).unwrap();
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
    let again = RecordingEmbedder::with_profile(inner2.clone(), &p, &dir).unwrap();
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
    RecordingEmbedder::with_profile(Scripted::new(128), &p, &dir)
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
        (
            "positional array",
            Box::new(|j: &mut Value| {
                let o = j.as_object().unwrap();
                let order = [
                    "format",
                    "version",
                    "profile",
                    "key",
                    "text_bytes",
                    "dim",
                    "vector",
                ];
                *j = Value::Array(order.iter().map(|k| o[*k].clone()).collect());
            }),
            |e| {
                matches!(
                    e,
                    RecordError::Invalid {
                        problem: RecordProblem::NotAnObject,
                        ..
                    }
                )
            },
        ),
        (
            "profile not hex",
            set("profile", Value::from("Z".repeat(64))),
            |e| {
                matches!(
                    e,
                    RecordError::Invalid {
                        problem: RecordProblem::ProfileId,
                        ..
                    }
                )
            },
        ),
        (
            "key of another text",
            set("key", Value::from(record_key("u"))),
            |e| {
                matches!(
                    e,
                    RecordError::Invalid {
                        problem: RecordProblem::Key,
                        ..
                    }
                )
            },
        ),
        ("unknown field", set("text", Value::from("x")), |e| {
            matches!(
                e,
                RecordError::Invalid {
                    problem: RecordProblem::Parse { .. },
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
                        problem: RecordProblem::Parse { .. },
                        ..
                    }
                )
            },
        ),
        ("wrong type", set("dim", Value::from("128")), |e| {
            matches!(
                e,
                RecordError::Invalid {
                    problem: RecordProblem::Parse { .. },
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
                        problem: RecordProblem::Format,
                        ..
                    }
                )
            },
        ),
        ("version", set("version", Value::from(2)), |e| {
            matches!(
                e,
                RecordError::Invalid {
                    problem: RecordProblem::Format,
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
        let recording = RecordingEmbedder::with_profile(Scripted::new(128), &p, &dir).unwrap();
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
    RecordingEmbedder::with_profile(Scripted::new(768), &p, &dir)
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
                    RecordingEmbedder::with_profile(Scripted::new(768), &p2, &d)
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
            RecordingEmbedder::with_profile(Scripted::new(768), &p, &link).map(|_| ()),
            Err(EmbedError::Record(RecordError::Directory {
                problem: DirProblem::Symlink,
                ..
            }))
        ));
    }
    assert_eq!(dir_problem(&target), DirProblem::NotADirectory);
    assert_eq!(dir_problem(&tmp.path().join("absent")), DirProblem::Missing);
}

/// A4: a directory or record of another profile is a distinct error naming both ids, not a
/// miss; an empty directory is a miss naming only the key and the byte length.
#[test]
fn profile_mismatch_is_not_a_miss() {
    let (_tmp, dir) = records_dir();
    let p768 = profile(768);
    RecordingEmbedder::with_profile(Scripted::new(768), &p768, &dir)
        .unwrap()
        .embed(&["question"])
        .unwrap();
    let p256 = profile(256);
    let both_ids = |err: RecordError| match err {
        RecordError::ProfileMismatch {
            expected, found, ..
        } => {
            assert_eq!(expected, p256.id().as_str());
            assert_eq!(found, p768.id().as_str());
        }
        other => panic!("{other:?}"),
    };
    // The marker binds the directory: both readers refuse it when they open it.
    both_ids(record_err(
        RecordedEmbedder::open(&dir, &p256).map(drop).unwrap_err(),
    ));
    both_ids(record_err(
        RecordingEmbedder::with_profile(Scripted::new(256), &p256, &dir)
            .map(drop)
            .unwrap_err(),
    ));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    // Without the marker, the record itself is refused, by replay and by recording.
    std::fs::remove_file(dir.join(PROFILE_MARKER)).unwrap();
    both_ids(record_err(
        RecordedEmbedder::open(&dir, &p256)
            .unwrap()
            .embed(&["question"])
            .unwrap_err(),
    ));
    // A recorder does not bind a directory of records without a marker at all.
    let err = record_err(
        RecordingEmbedder::with_profile(Scripted::new(256), &p256, &dir)
            .map(drop)
            .unwrap_err(),
    );
    assert!(matches!(err, RecordError::UnboundRecords { .. }), "{err:?}");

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

/// Codex r1 M2: one profile per directory holds for disjoint texts too: a recorder of another
/// profile is refused before it adds anything.
#[test]
fn disjoint_texts_cannot_mix_profiles() {
    let (_tmp, dir) = records_dir();
    let p768 = profile(768);
    RecordingEmbedder::with_profile(Scripted::new(768), &p768, &dir)
        .unwrap()
        .embed(&["alpha"])
        .unwrap();
    let marker = std::fs::read_to_string(dir.join(PROFILE_MARKER)).unwrap();
    assert_eq!(marker, format!("{}\n", p768.id()));
    let err = record_err(
        RecordingEmbedder::with_profile(Scripted::new(256), &profile(256), &dir)
            .map(drop)
            .unwrap_err(),
    );
    assert!(
        matches!(err, RecordError::ProfileMismatch { .. }),
        "{err:?}"
    );
    assert!(!dir.join(record_file_name("beta")).exists());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    // A malformed or oversized marker is refused, not taken as unbound.
    for bad in [b"not hex\n".to_vec(), vec![b'a'; 64], vec![b'a'; 200]] {
        std::fs::write(dir.join(PROFILE_MARKER), &bad).unwrap();
        for err in [
            RecordedEmbedder::open(&dir, &p768).map(drop).unwrap_err(),
            RecordingEmbedder::with_profile(Scripted::new(768), &p768, &dir)
                .map(drop)
                .unwrap_err(),
        ] {
            assert!(
                matches!(
                    record_err(err),
                    RecordError::Invalid {
                        problem: RecordProblem::ProfileId,
                        ..
                    } | RecordError::File {
                        problem: ModelFileProblem::TooLarge { .. },
                        ..
                    }
                ),
                "{bad:?}"
            );
        }
    }
}

/// Codex r1 M3: a record moved to another text's name (same byte length) is refused, by replay
/// and by recording.
#[test]
fn swapped_equal_length_records_are_refused() {
    let (_tmp, dir) = records_dir();
    let p = profile(128);
    RecordingEmbedder::with_profile(Scripted::new(128), &p, &dir)
        .unwrap()
        .embed(&["cat", "dog"])
        .unwrap();
    let (cat, dog) = (
        dir.join(record_file_name("cat")),
        dir.join(record_file_name("dog")),
    );
    let tmp = dir.join("swap");
    std::fs::rename(&cat, &tmp).unwrap();
    std::fs::rename(&dog, &cat).unwrap();
    std::fs::rename(&tmp, &dog).unwrap();
    for err in [
        RecordedEmbedder::open(&dir, &p)
            .unwrap()
            .embed(&["cat"])
            .unwrap_err(),
        RecordingEmbedder::with_profile(Scripted::new(128), &p, &dir)
            .unwrap()
            .embed(&["dog"])
            .unwrap_err(),
    ] {
        assert!(matches!(
            record_err(err),
            RecordError::Invalid {
                problem: RecordProblem::Key,
                ..
            }
        ));
    }
}

/// Codex r1 blocker: after the directory is renamed and its path replaced by a symlink, the
/// recorder and the replayer keep using the directory they opened; the symlink's target gets
/// nothing.
#[cfg(unix)]
#[test]
fn recording_stays_in_opened_directory() {
    let (tmp, dir) = records_dir();
    let p = profile(128);
    let rec = RecordingEmbedder::with_profile(Scripted::new(128), &p, &dir).unwrap();
    let first = rec.embed(&["before"]).unwrap();
    let replay = RecordedEmbedder::open(&dir, &p).unwrap();
    let moved = tmp.path().join("moved");
    std::fs::rename(&dir, &moved).unwrap();
    let target = tmp.path().join("target");
    std::fs::create_dir(&target).unwrap();
    std::os::unix::fs::symlink(&target, &dir).unwrap();
    rec.embed(&["after"]).unwrap();
    assert!(moved.join(record_file_name("after")).exists());
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
    // The replayer reads from the opened directory too (the target is empty, yet it finds both).
    assert_eq!(bits(&replay.embed(&["before"]).unwrap()), bits(&first));
    assert!(replay.embed(&["after"]).is_ok());
}

/// Codex r1 M4: a profile whose records would not fit the cap cannot record; and the writer
/// refuses an oversize record before writing anything.
#[test]
fn oversize_profile_cannot_publish() {
    let (_tmp, dir) = records_dir();
    let mut p = profile(768);
    p.dim = 1024;
    let err = record_err(
        RecordingEmbedder::with_profile(Scripted::new(1024), &p, &dir)
            .map(drop)
            .unwrap_err(),
    );
    assert!(matches!(err, RecordError::UnsupportedProfile(_)), "{err:?}");
    let mut zero = profile(128);
    zero.max_batch = 0;
    assert!(matches!(
        RecordedEmbedder::open(&dir, &zero).map(drop),
        Err(EmbedError::Record(RecordError::UnsupportedProfile(_)))
    ));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    // The writer's own cap check: a 1024-d record (8192 hex digits plus metadata).
    let records = Records {
        shown: dir.clone(),
        handle: RecordDir::open(&dir).unwrap(),
        profile: p.id(),
        dim: 1024,
        max_batch: 1,
    };
    let err = records
        .write("big", Scripted::new(1024).single("big"))
        .unwrap_err();
    assert!(
        matches!(
            err,
            RecordError::Oversize {
                max: RECORD_MAX_BYTES,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        0,
        "nothing written"
    );
}

/// Security r1 m2: a record file with a second hard link is refused (it could be some other
/// file of the same file system).
#[cfg(unix)]
#[test]
fn hard_linked_records_are_refused() {
    let (tmp, dir) = records_dir();
    let p = profile(128);
    RecordingEmbedder::with_profile(Scripted::new(128), &p, &dir)
        .unwrap()
        .embed(&["t"])
        .unwrap();
    std::fs::hard_link(dir.join(record_file_name("t")), tmp.path().join("other")).unwrap();
    let err = record_err(
        RecordedEmbedder::open(&dir, &p)
            .unwrap()
            .embed(&["t"])
            .unwrap_err(),
    );
    assert!(
        matches!(
            err,
            RecordError::File {
                problem: ModelFileProblem::HardLinked { links: 2 },
                ..
            }
        ),
        "{err:?}"
    );
}

/// Tests r1 m3: a records path that cannot be inspected (its parent is a regular file) is a
/// distinct error, not "missing".
#[test]
fn uninspectable_dir_is_not_missing() {
    let (tmp, _dir) = records_dir();
    let file = tmp.path().join("plain");
    std::fs::write(&file, b"x").unwrap();
    match record_err(
        RecordedEmbedder::open(file.join("embeddings"), &profile(128))
            .map(drop)
            .unwrap_err(),
    ) {
        RecordError::Directory { problem, .. } => {
            assert!(matches!(problem, DirProblem::Io(_)), "{problem:?}");
        }
        other => panic!("{other:?}"),
    }
}

/// Tests r1 m2: the recorder reports the profile's dimension and refuses wrong inner output
/// without writing a record.
#[test]
fn recording_reports_dim_and_refuses_bad_inner_output() {
    #[derive(Debug)]
    struct Bad(usize, usize);
    impl Embedder for Bad {
        fn dim(&self) -> usize {
            128
        }
        fn embed(&self, _texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
            (0..self.0)
                .map(|_| Embedding::new(vec![1.0; self.1]))
                .collect()
        }
    }
    for (count, dim) in [(1, 128), (3, 128), (2, 64)] {
        let (_tmp, dir) = records_dir();
        let rec = RecordingEmbedder::with_profile(Arc::new(Bad(count, dim)), &profile(128), &dir)
            .unwrap();
        assert_eq!(rec.dim(), 128);
        let err = rec.embed(&["a", "b"]).unwrap_err();
        if dim == 64 {
            assert!(
                matches!(
                    err,
                    EmbedError::DimensionMismatch {
                        expected: 128,
                        got: 64
                    }
                ),
                "{err:?}"
            );
        } else {
            assert!(
                matches!(err, EmbedError::BadOutputCount { expected: 2, got } if got == count),
                "{err:?}"
            );
        }
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert_eq!(names.len(), 1, "{count} {dim}: only the marker");
    }
}

/// Tests r1 nit: every file the records code opens is close-on-exec.
#[cfg(unix)]
#[test]
fn record_handles_are_close_on_exec() {
    let (_tmp, dir) = records_dir();
    let handle = RecordDir::open(&dir).unwrap();
    let flags = rustix::io::fcntl_getfd(handle.fd()).unwrap();
    assert!(flags.contains(rustix::io::FdFlags::CLOEXEC), "{flags:?}");
}

/// A4: replay and recording refuse `max_batch + 1` texts before reading anything, and accept
/// `max_batch`, duplicates allowed.
#[test]
fn batch_limit_matches_live() {
    let (_tmp, dir) = records_dir();
    let mut p = profile(128);
    p.max_batch = 3;
    let inner = Scripted::new(128);
    let rec = RecordingEmbedder::with_profile(inner.clone(), &p, &dir).unwrap();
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
    let recorded = RecordingEmbedder::with_profile(Scripted::new(128), &p, &dir)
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
    let rec = RecordingEmbedder::with_profile(Scripted::new(128), &p, &dir).unwrap();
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
    // Every refusal of a recorded text leaves the text out too, and no refusal echoes what a
    // record file says: a sentinel (with a newline and an escape) as the profile id, as an
    // unknown field's name, as a mistyped value, and as the whole file.
    let good = read_json(&dir, secret);
    let hostile = format!("{secret}\n\u{1b}[2Kerror: forged");
    let mut as_profile = good.clone();
    as_profile["profile"] = Value::from(hostile.clone());
    let mut as_field = good.clone();
    as_field[hostile.as_str()] = Value::from(1);
    let mut as_value = good.clone();
    as_value["dim"] = Value::from(hostile.clone());
    for corrupt in [
        Value::from("garbage"),
        as_profile,
        as_field,
        as_value,
        Value::from(hostile),
    ] {
        write_json(&dir, secret, &corrupt);
        for err in [
            RecordedEmbedder::open(&dir, &p)
                .unwrap()
                .embed(&[secret])
                .unwrap_err(),
            rec.embed(&[secret]).unwrap_err(),
        ] {
            let msg = format!("{} {err:?}", chain(&err));
            assert!(!msg.contains("SENTINEL"), "{msg}");
            assert!(!msg.contains("forged") && !msg.contains('\u{1b}'), "{msg}");
        }
    }
}

/// A4/f: recording over a FIFO at a record's name returns an error at once, and so does a
/// publish over one (the no-clobber rename refuses it, and the re-read refuses the FIFO).
#[cfg(unix)]
#[test]
fn recording_over_a_fifo_returns_promptly() {
    let (_tmp, dir) = records_dir();
    let p = profile(128);
    let rec = RecordingEmbedder::with_profile(Scripted::new(128), &p, &dir).unwrap();
    mkfifo(&dir.join(record_file_name("piped")));
    let err = promptly(move || rec.embed(&["piped"]).unwrap_err());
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
    let first = RecordingEmbedder::with_profile(Scripted::new(128), &p, &dir).unwrap();
    let x = first.embed(&["x", "y"]).unwrap();
    let records = Records::open(dir.clone(), &p, true).unwrap();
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
    assert_eq!(names.len(), 3, "{names:?} (two records, the marker)");
}

#[test]
fn recording_checks_the_inner_dimension() {
    let (_tmp, dir) = records_dir();
    assert!(matches!(
        RecordingEmbedder::with_profile(Scripted::new(256), &profile(128), &dir).map(|_| ()),
        Err(EmbedError::DimensionMismatch {
            expected: 128,
            got: 256
        })
    ));
}

/// Tests r2 m2: recorders of different profiles racing to bind one empty directory: only the
/// winning profile opens it (the marker re-check after losing the publish).
#[test]
fn racing_recorders_bind_one_profile() {
    for _ in 0..20 {
        let (_tmp, dir) = records_dir();
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let (dir, barrier) = (dir.clone(), Arc::clone(&barrier));
                std::thread::spawn(move || {
                    let dim = MATRYOSHKA_DIMS[i % 4];
                    barrier.wait();
                    RecordingEmbedder::with_profile(Scripted::new(dim), &profile(dim), &dir)
                        .map(|_| dim)
                })
            })
            .collect();
        let mut opened: Vec<usize> = handles
            .into_iter()
            .filter_map(|h| h.join().unwrap().ok())
            .collect();
        opened.sort_unstable();
        opened.dedup();
        assert_eq!(
            opened.len(),
            1,
            "profiles that opened one directory: {opened:?}"
        );
    }
}

/// Tests r2 m3: a replayer never writes: an unbound directory stays unbound, so a replay does
/// not lock out a later recorder of another profile.
#[test]
fn replay_does_not_bind() {
    let (_tmp, dir) = records_dir();
    let replay = RecordedEmbedder::open(&dir, &profile(128)).unwrap();
    assert!(replay.embed(&["x"]).is_err());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    assert!(RecordingEmbedder::with_profile(Scripted::new(256), &profile(256), &dir).is_ok());
}

/// Spec r2 m2: a recorder refuses to bind a directory that holds records but no marker; a
/// replayer may still read it (each record checked); other files do not count as records.
#[test]
fn recorder_refuses_markerless_records() {
    let (_tmp, dir) = records_dir();
    let p = profile(128);
    let recorded = RecordingEmbedder::with_profile(Scripted::new(128), &p, &dir)
        .unwrap()
        .embed(&["t"])
        .unwrap();
    std::fs::remove_file(dir.join(PROFILE_MARKER)).unwrap();
    for q in [profile(128), profile(256)] {
        let err = record_err(
            RecordingEmbedder::with_profile(Scripted::new(q.dim), &q, &dir)
                .map(drop)
                .unwrap_err(),
        );
        assert!(matches!(err, RecordError::UnboundRecords { .. }), "{err:?}");
    }
    assert!(!dir.join(PROFILE_MARKER).exists());
    let replayed = RecordedEmbedder::open(&dir, &p)
        .unwrap()
        .embed(&["t"])
        .unwrap();
    assert_eq!(bits(&replayed), bits(&recorded));
    // Non-record names do not block binding.
    let (_tmp2, other) = records_dir();
    std::fs::write(other.join("notes.json"), b"{}").unwrap();
    std::fs::write(other.join(format!("{}.txt", record_key("t"))), b"x").unwrap();
    assert!(RecordingEmbedder::with_profile(Scripted::new(128), &p, &other).is_ok());
}

/// Tests r2 m5: the temporary file is opened with `O_EXCL | O_NOFOLLOW | O_CLOEXEC | O_NOCTTY`,
/// write-only; records end up mode 0600.
#[cfg(unix)]
#[test]
fn temp_file_flags() {
    use rustix::fs::OFlags;
    use std::os::unix::fs::PermissionsExt;
    for flag in [
        OFlags::WRONLY,
        OFlags::CREATE,
        OFlags::EXCL,
        OFlags::NOFOLLOW,
        OFlags::CLOEXEC,
        OFlags::NOCTTY,
    ] {
        assert!(dir::TEMP_FLAGS.contains(flag), "{flag:?}");
    }
    let (_tmp, d) = records_dir();
    RecordingEmbedder::with_profile(Scripted::new(128), &profile(128), &d)
        .unwrap()
        .embed(&["t"])
        .unwrap();
    let mode = std::fs::metadata(d.join(record_file_name("t")))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// Tests r2 n2: a parse refusal names its category.
#[test]
fn parse_category_is_named() {
    let (_tmp, dir) = records_dir();
    let p = profile(128);
    RecordingEmbedder::with_profile(Scripted::new(128), &p, &dir)
        .unwrap()
        .embed(&["t"])
        .unwrap();
    let path = dir.join(record_file_name("t"));
    for (bytes, want) in [
        (&br#"{"format":"#[..], "eof"),
        (&br#"{"format" 1}"#[..], "syntax"),
        (&br#"{"format":1}"#[..], "data"),
    ] {
        std::fs::write(&path, bytes).unwrap();
        match record_err(
            RecordedEmbedder::open(&dir, &p)
                .unwrap()
                .embed(&["t"])
                .unwrap_err(),
        ) {
            RecordError::Invalid {
                problem: RecordProblem::Parse { category, .. },
                ..
            } => assert_eq!(category, want),
            other => panic!("{other:?}"),
        }
    }
}

/// Tests r2 n3: a records directory that exists but cannot be opened (no permission) is
/// `DirProblem::Io`, not missing and not "not a directory".
#[cfg(unix)]
#[test]
fn unopenable_dir_is_io() {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, dir) = records_dir();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    let got = RecordedEmbedder::open(&dir, &profile(128)).map(drop);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    // Root ignores the mode; then there is nothing to check.
    if !rustix::process::geteuid().is_root() {
        let e = got.unwrap_err();
        assert!(matches!(
            record_err(e),
            RecordError::Directory {
                problem: DirProblem::Io(_),
                ..
            }
        ));
    }
}

/// The directory problem of a recorder over `dir`, or `None` if it opened.
fn recorder_dir_problem(dir: &Path) -> Option<DirProblem> {
    match RecordingEmbedder::with_profile(Scripted::new(768), &profile(768), dir) {
        Ok(_) => None,
        Err(EmbedError::Record(RecordError::Directory { problem, .. })) => Some(problem),
        Err(other) => panic!("{other:?}"),
    }
}

/// Codex r1 B1: a recorder refuses a records directory writable by its group or by others
/// (checked on the opened handle), before writing anything; replaying it stays allowed.
#[cfg(unix)]
#[test]
fn live_recording_refuses_shared_writable_records() {
    use std::os::unix::fs::PermissionsExt as _;
    let (_tmp, dir) = records_dir();
    for mode in [0o770, 0o702, 0o777, 0o720] {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(
            recorder_dir_problem(&dir),
            Some(DirProblem::SharedWritable { mode }),
            "{mode:o}"
        );
        assert!(
            !dir.join(PROFILE_MARKER).exists(),
            "{mode:o}: nothing written"
        );
        assert!(
            RecordedEmbedder::open(&dir, &profile(768)).is_ok(),
            "{mode:o}"
        );
    }
    for mode in [0o700, 0o755, 0o750] {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(recorder_dir_problem(&dir), None, "{mode:o}");
    }
    let e = DirProblem::SharedWritable { mode: 0o770 }.to_string();
    assert!(e.contains("mode 770") && e.contains("chmod go-w"), "{e}");
}

/// Codex r1 B2: `link/` and `link/.` (a symlink to a directory with a trailing separator or
/// `.`) are refused like `link`, by the recorder and the replayer, and the target gets
/// nothing; a path ending in `..` is refused.
#[cfg(unix)]
#[test]
fn a_symlink_with_a_trailing_separator_is_still_a_symlink() {
    let (tmp, target) = records_dir();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let base = link.to_str().unwrap().to_owned();
    for spelling in [
        base.clone(),
        format!("{base}/"),
        format!("{base}/."),
        format!("{base}//./"),
    ] {
        let path = Path::new(&spelling);
        assert_eq!(
            recorder_dir_problem(path),
            Some(DirProblem::Symlink),
            "{spelling}"
        );
        match RecordedEmbedder::open(path, &profile(768))
            .map(|_| ())
            .unwrap_err()
        {
            EmbedError::Record(RecordError::Directory { problem, .. }) => {
                assert_eq!(problem, DirProblem::Symlink, "{spelling}");
            }
            other => panic!("{spelling}: {other:?}"),
        }
    }
    assert_eq!(
        std::fs::read_dir(&target).unwrap().count(),
        0,
        "the target is untouched"
    );
    let up = format!("{}/..", target.join("sub").display());
    std::fs::create_dir(target.join("sub")).unwrap();
    assert_eq!(
        recorder_dir_problem(Path::new(&up)),
        Some(DirProblem::ParentComponent)
    );
    // A plain directory with a trailing separator still opens.
    let plain = format!("{}/", target.display());
    std::fs::remove_dir(target.join("sub")).unwrap();
    assert_eq!(recorder_dir_problem(Path::new(&plain)), None);
    assert!(target.join(PROFILE_MARKER).is_file());
}

/// Codex r1 M3: binding a markerless directory scans at most `MAX_UNBOUND_SCAN_ENTRIES`
/// entries: at the limit (none a record) it binds, one more is refused, typed.
#[test]
fn the_unbound_scan_is_bounded() {
    let (_tmp, dir) = records_dir();
    for i in 0..MAX_UNBOUND_SCAN_ENTRIES {
        std::fs::write(dir.join(format!("other-{i}")), b"").unwrap();
    }
    std::fs::write(dir.join("extra"), b"").unwrap();
    assert_eq!(
        recorder_dir_problem(&dir),
        Some(DirProblem::TooManyEntries {
            max: MAX_UNBOUND_SCAN_ENTRIES
        })
    );
    assert!(!dir.join(PROFILE_MARKER).exists());
    std::fs::remove_file(dir.join("extra")).unwrap();
    assert_eq!(recorder_dir_problem(&dir), None, "at the limit");
    assert_eq!(MAX_UNBOUND_SCAN_ENTRIES, 4096);
}

/// An embedder that gives each text another text's vector (so its records are valid but hold
/// other bits than [`Scripted`]'s).
#[derive(Debug)]
struct Shifted(Arc<Scripted>);

impl Embedder for Shifted {
    fn dim(&self) -> usize {
        self.0.dim
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        Ok(texts
            .iter()
            .map(|t| self.0.single(&format!("{t} shifted")))
            .collect())
    }
}

/// A valid record of `text` under the 768-d profile, with [`Shifted`]'s vector, written in a
/// directory of its own; returns that directory (kept alive) and the record's path.
fn planted_record(text: &str) -> (tempfile::TempDir, PathBuf) {
    let (tmp, dir) = records_dir();
    RecordingEmbedder::with_profile(Arc::new(Shifted(Scripted::new(768))), &profile(768), &dir)
        .unwrap()
        .embed(&[text])
        .unwrap();
    let path = dir.join(record_file_name(text));
    (tmp, path)
}

fn write_only(inner: Arc<dyn Embedder>, dir: &Path) -> Result<RecordingEmbedder, EmbedError> {
    RecordingEmbedder::with_profile_write_only(inner, &profile(768), dir)
}

/// Round 2 (D63 f amended): a write-only recorder (a live build) refuses a directory holding
/// a valid record or a profile marker, typed, before writing anything; an empty one (or one
/// with unrelated files) is bound by its marker.
#[test]
fn write_only_recorder_refuses_a_directory_with_records_or_marker() {
    let (_keep, record) = planted_record("t");
    let (_tmp, dir) = records_dir();
    std::fs::copy(&record, dir.join(record_file_name("t"))).unwrap();
    let err = record_err(
        write_only(Scripted::new(768), &dir)
            .map(|_| ())
            .unwrap_err(),
    );
    assert!(matches!(err, RecordError::NotEmpty { .. }), "{err:?}");
    assert!(!dir.join(PROFILE_MARKER).exists(), "nothing written");

    let (_tmp, dir) = records_dir();
    let marker = format!("{}\n", profile(768).id());
    std::fs::write(dir.join(PROFILE_MARKER), &marker).unwrap();
    let err = record_err(
        write_only(Scripted::new(768), &dir)
            .map(|_| ())
            .unwrap_err(),
    );
    assert!(matches!(err, RecordError::NotEmpty { .. }), "{err:?}");
    assert!(
        err.to_string().contains("a live build records only into"),
        "{err}"
    );

    let (_tmp, dir) = records_dir();
    std::fs::write(dir.join("notes.txt"), b"x").unwrap();
    write_only(Scripted::new(768), &dir).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join(PROFILE_MARKER)).unwrap(),
        marker
    );
    // The owner and mode checks still apply.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let (_tmp, dir) = records_dir();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o770)).unwrap();
        let err = record_err(
            write_only(Scripted::new(768), &dir)
                .map(|_| ())
                .unwrap_err(),
        );
        assert!(
            matches!(
                err,
                RecordError::Directory {
                    problem: DirProblem::SharedWritable { .. },
                    ..
                }
            ),
            "{err:?}"
        );
    }
}

/// An embedder that plants a valid record of `text` (other bits) into the records directory
/// the first time it is asked, then answers as [`Scripted`].
#[derive(Debug)]
struct Planting {
    inner: Arc<Scripted>,
    record: PathBuf,
    into: PathBuf,
}

impl Embedder for Planting {
    fn dim(&self) -> usize {
        self.inner.dim
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        if !self.into.exists() {
            std::fs::copy(&self.record, &self.into).unwrap();
        }
        self.inner.embed(texts)
    }
}

/// Round 2 (D63 f amended): a write-only recorder never reads a record. One planted at a
/// text's name while the run computes it is left alone, and the run keeps its own vector, also
/// on a later call (from memory, not recomputed).
#[test]
fn write_only_recorder_never_reads_a_record_planted_mid_run() {
    let (_keep, record) = planted_record("t");
    let (_tmp, dir) = records_dir();
    let scripted = Scripted::new(768);
    let planting = Arc::new(Planting {
        inner: Arc::clone(&scripted),
        record: record.clone(),
        into: dir.join(record_file_name("t")),
    });
    let recorder = write_only(planting, &dir).unwrap();
    let own = scripted.single("t");
    let first = recorder.embed(&["t"]).unwrap();
    assert_eq!(bits(&first), bits(std::slice::from_ref(&own)));
    assert_eq!(
        std::fs::read(dir.join(record_file_name("t"))).unwrap(),
        std::fs::read(&record).unwrap(),
        "the planted record was not replaced"
    );
    let again = recorder.embed(&["t", "t"]).unwrap();
    assert_eq!(bits(&again), bits(&[own.clone(), own]));
    assert_eq!(
        scripted.calls(),
        vec![vec!["t".to_owned()]],
        "computed once"
    );
    // A text without a planted record is published.
    recorder.embed(&["u"]).unwrap();
    let replay = RecordedEmbedder::open(&dir, &profile(768)).unwrap();
    assert_eq!(
        bits(&replay.embed(&["u"]).unwrap()),
        bits(&[scripted.single("u")])
    );
}

/// Rust r2 m2: an empty records path is missing, never the working directory.
#[test]
fn an_empty_records_path_is_missing() {
    for result in [
        RecordedEmbedder::open("", &profile(768)).map(|_| ()),
        RecordingEmbedder::with_profile(Scripted::new(768), &profile(768), "").map(|_| ()),
        write_only(Scripted::new(768), Path::new("")).map(|_| ()),
    ] {
        match result.unwrap_err() {
            EmbedError::Record(RecordError::Directory { problem, .. }) => {
                assert_eq!(problem, DirProblem::Missing);
            }
            other => panic!("{other:?}"),
        }
    }
}
