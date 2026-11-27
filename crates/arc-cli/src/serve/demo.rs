//! M5/10b2 B7: the questions `arc serve --record-fixtures` may record (D67 d E1's amendment,
//! D69 b; the user's decision, Q1 (a)): exactly the committed showcase variants
//! (`demo/showcase/variants/*.txt`), compiled into the binary. No run-time path, file or
//! environment variable widens the set; a test checks it equals that directory's files.

/// `(file name, bytes)` of one committed variant, compiled in.
macro_rules! variant {
    ($name:literal) => {
        (
            $name,
            include_bytes!(concat!("../../../../demo/showcase/variants/", $name)).as_slice(),
        )
    };
}

/// Each committed variant: its file name and its bytes.
pub(crate) const DEMO_QUESTIONS: [(&str, &[u8]); 7] = [
    variant!("01-same.txt"),
    variant!("02-new-numbers.txt"),
    variant!("03-reworded.txt"),
    variant!("04-both.txt"),
    variant!("05-near-miss-extra.txt"),
    variant!("06-near-miss-unknown.txt"),
    variant!("07-unrelated.txt"),
];

/// Whether `question` is byte for byte one of [`DEMO_QUESTIONS`].
pub(crate) fn is_demo_question(question: &[u8]) -> bool {
    DEMO_QUESTIONS.iter().any(|(_, bytes)| *bytes == question)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeMap;

    use super::*;

    /// The compiled set equals `demo/showcase/variants/`'s files, names and bytes (B7).
    #[test]
    fn serve_record_fixtures_set_equals_the_committed_variants() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../demo/showcase/variants");
        let on_disk: BTreeMap<String, Vec<u8>> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                assert!(e.file_type().unwrap().is_file(), "{:?}", e.path());
                (
                    e.file_name().into_string().unwrap(),
                    std::fs::read(e.path()).unwrap(),
                )
            })
            .collect();
        let compiled: BTreeMap<String, Vec<u8>> = DEMO_QUESTIONS
            .iter()
            .map(|(name, bytes)| ((*name).to_owned(), bytes.to_vec()))
            .collect();
        assert_eq!(compiled.len(), DEMO_QUESTIONS.len(), "a name twice");
        assert_eq!(compiled, on_disk);
    }

    /// Only the exact bytes match: no trimming, no prefix, no trailing newline.
    #[test]
    fn serve_record_fixtures_matches_exact_bytes_only() {
        for (_, bytes) in DEMO_QUESTIONS {
            assert!(is_demo_question(bytes));
            let mut longer = bytes.to_vec();
            longer.push(b'\n');
            assert!(!is_demo_question(&longer));
            assert!(!is_demo_question(&bytes[..bytes.len() - 1]));
        }
        assert!(!is_demo_question(b""));
    }
}
