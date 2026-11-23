//! A read with a byte cap for the workspace crates that read a file into memory; here because
//! `arc-embed` is the lowest crate they all depend on. Opening and checking the file, decoding
//! and error texts stay with each caller.

use std::io::Read;

/// [`read_capped`] refused the input: it is over the cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{size} bytes is over the cap")]
pub struct OverCap {
    /// The size seen: the declared length when that is over the cap, else the bytes read
    /// (at most the cap + 1).
    pub size: u64,
}

/// Reads `reader` to its end, refusing more than `cap` bytes: a `declared` length (a file's
/// metadata) over `cap` without reading, else after reading at most `cap + 1` bytes. The outer
/// error is the reader's.
pub fn read_capped(
    reader: impl Read,
    cap: u64,
    declared: Option<u64>,
) -> std::io::Result<Result<Vec<u8>, OverCap>> {
    if let Some(size) = declared.filter(|&d| d > cap) {
        return Ok(Err(OverCap { size }));
    }
    // Within the cap here, so the declared length bounds the allocation.
    let mut bytes = Vec::with_capacity(declared.and_then(|d| usize::try_from(d).ok()).unwrap_or(0));
    reader.take(cap.saturating_add(1)).read_to_end(&mut bytes)?;
    let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    Ok(if size > cap {
        Err(OverCap { size })
    } else {
        Ok(bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reader that fails the test if it is read at all.
    struct Unread;

    impl Read for Unread {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("read although the declared size is over the cap")
        }
    }

    /// A reader that counts the bytes it hands out (an endless stream of 7s).
    struct Counted(u64);

    impl Read for Counted {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            buf.fill(7);
            self.0 += buf.len() as u64;
            Ok(buf.len())
        }
    }

    /// A declared length within the cap sizes the buffer up front: it ends below twice the
    /// length, where growing an empty buffer by doubling would land (2048 for 1000 bytes).
    #[test]
    fn declared_length_preallocates() {
        let bytes = read_capped(&[7u8; 1000][..], 4096, Some(1000))
            .unwrap()
            .unwrap();
        assert_eq!(bytes.len(), 1000);
        assert!(bytes.capacity() < 2 * 1000, "{}", bytes.capacity());
    }

    #[test]
    fn exact_fit_is_read_whole() {
        let ok = |declared| {
            read_capped(&[7u8; 100][..], 100, declared)
                .unwrap()
                .unwrap()
        };
        assert_eq!(ok(Some(100)), vec![7u8; 100]);
        assert_eq!(ok(None), vec![7u8; 100]);
        assert_eq!(
            read_capped(&[][..], 0, Some(0)).unwrap().unwrap(),
            Vec::<u8>::new()
        );
    }

    #[test]
    fn declared_over_the_cap_is_refused_without_reading() {
        assert_eq!(
            read_capped(Unread, 100, Some(101)).unwrap(),
            Err(OverCap { size: 101 })
        );
        assert_eq!(
            read_capped(Unread, 0, Some(u64::MAX)).unwrap(),
            Err(OverCap { size: u64::MAX })
        );
    }

    /// An input that grows past the cap (declared within it, or not declared) is cut at
    /// `cap + 1` bytes read and refused with that size.
    #[test]
    fn growth_past_the_cap_is_refused_at_cap_plus_one() {
        for declared in [Some(10), Some(100), None] {
            let mut endless = Counted(0);
            assert_eq!(
                read_capped(&mut endless, 100, declared).unwrap(),
                Err(OverCap { size: 101 }),
                "{declared:?}"
            );
            assert_eq!(
                endless.0, 101,
                "{declared:?}: at most cap + 1 bytes are read"
            );
        }
        assert_eq!(
            read_capped(&[7u8; 101][..], 100, None).unwrap(),
            Err(OverCap { size: 101 })
        );
    }

    #[test]
    fn a_read_error_is_the_outer_error() {
        struct Failing;
        impl Read for Failing {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("boom"))
            }
        }
        let e = read_capped(Failing, 100, Some(1)).unwrap_err();
        assert_eq!(e.to_string(), "boom");
    }
}
