//! A read with a byte cap, shared by every workspace crate that reads an untrusted file into
//! memory (the host's build outputs and registry files, the cache store, the CLI's inputs and
//! the model loader). It lives here because `arc-embed` is the lowest crate they all depend
//! on. Opening, file-type and owner checks, decoding and error texts stay with each caller.

use std::io::Read;

/// [`read_capped`] refused the input: it is over the cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverCap {
    /// The size seen: the declared length when that is over the cap, else the bytes read
    /// (at most the cap + 1).
    pub size: u64,
}

/// Reads `reader` to its end, refusing more than `cap` bytes. A `declared` length (a file's
/// metadata) over `cap` is refused without reading; otherwise at most `cap + 1` bytes are read,
/// so an input that is longer than it declared, or declared nothing, and runs past the cap is
/// refused with `cap + 1`. The outer error is the reader's.
pub fn read_capped(
    reader: impl Read,
    cap: u64,
    declared: Option<u64>,
) -> std::io::Result<Result<Vec<u8>, OverCap>> {
    if let Some(size) = declared.filter(|&d| d > cap) {
        return Ok(Err(OverCap { size }));
    }
    let mut bytes = Vec::new();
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
