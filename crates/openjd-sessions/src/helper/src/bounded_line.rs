// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! The bounded line both readers of child output keep a line in: the
//! cross-user helper's `LineFramer` (`framer.rs`) and openjd-sessions'
//! same-user `read_line_capped` (`subprocess.rs`).
//!
//! `std`-only, because it compiles into the standalone helper binary (a
//! nested crate that cannot depend on `openjd-sessions`) and is also
//! `#[path]`-included at the root of `openjd-sessions` and of the fuzz
//! crate, the way `win32_which.rs` is shared. Each crate declares it as
//! `crate::bounded_line`, which `framer.rs` refers to.

/// Max bytes of a raw logical line; the rest of a longer line, up to its
/// newline, is discarded.
pub const MAX_LINE_BYTES: usize = 64 * 1024;

/// A line of child output read so far, at most [`MAX_LINE_BYTES`] of it.
///
/// A reader [`append`](Self::append)s each newline-free segment it reads.
/// Once the line reaches the cap, the rest of it is dropped as it arrives,
/// and the line is [cut](Self::is_cut). At the line's newline, or at EOF
/// when it [is started](Self::is_started), the reader takes its
/// [bytes](Self::bytes) and [clear](Self::clear)s it for the next line. What
/// each reader does with the bytes then differs; see `LineFramer` and
/// `subprocess.rs`'s `take_text`.
#[derive(Default)]
pub struct BoundedLine {
    /// The line's bytes without its newline, at most `MAX_LINE_BYTES`.
    bytes: Vec<u8>,
    /// Set once the line reached `MAX_LINE_BYTES` and a byte past it
    /// arrived: the rest, up to the newline, is dropped.
    cut: bool,
}

impl BoundedLine {
    /// Append a newline-free segment, keeping at most `MAX_LINE_BYTES` of
    /// the line and dropping the rest.
    pub fn append(&mut self, segment: &[u8]) {
        if self.cut {
            return;
        }
        let room = MAX_LINE_BYTES - self.bytes.len();
        if segment.len() <= room {
            self.bytes.extend_from_slice(segment);
        } else {
            self.bytes.extend_from_slice(&segment[..room]);
            self.cut = true;
        }
    }

    /// Whether any of a line has been read since the last
    /// [`clear`](Self::clear).
    pub fn is_started(&self) -> bool {
        self.cut || !self.bytes.is_empty()
    }

    /// Whether bytes past `MAX_LINE_BYTES` were dropped from the line.
    // The helper's framer does not ask; openjd-sessions' reader does.
    #[allow(dead_code)]
    pub fn is_cut(&self) -> bool {
        self.cut
    }

    /// The line's kept bytes, at most `MAX_LINE_BYTES`.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Empty the line for the next one, keeping its buffer's allocation.
    pub fn clear(&mut self) {
        self.bytes.clear();
        self.cut = false;
    }

    /// The buffer's allocated capacity, for tests that bound it.
    #[cfg(test)]
    pub fn capacity(&self) -> usize {
        self.bytes.capacity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cap is 64 KiB, the limit the sessions spec gives for a line.
    #[test]
    fn the_cap_is_64_kib() {
        assert_eq!(MAX_LINE_BYTES, 65_536);
    }

    /// Appending past the cap keeps the first `MAX_LINE_BYTES` and marks the
    /// line cut; later segments are dropped. Exactly `MAX_LINE_BYTES` is not
    /// a cut.
    #[test]
    fn append_keeps_the_first_max_line_bytes() {
        let mut line = BoundedLine::default();
        assert!(!line.is_started());
        line.append(&[b'a'; MAX_LINE_BYTES - 1]);
        line.append(b"b");
        assert_eq!(line.bytes().len(), MAX_LINE_BYTES);
        assert!(!line.is_cut());
        line.append(b"");
        assert!(!line.is_cut());
        line.append(b"c");
        assert!(line.is_cut());
        line.append(b"d");
        assert_eq!(line.bytes().len(), MAX_LINE_BYTES);
        assert_eq!(line.bytes()[MAX_LINE_BYTES - 1], b'b');
    }

    /// A segment that crosses the cap keeps the part that fits.
    #[test]
    fn append_splits_a_segment_at_the_cap() {
        let mut line = BoundedLine::default();
        line.append(&[b'a'; MAX_LINE_BYTES - 2]);
        line.append(b"bcde");
        assert!(line.is_cut());
        assert_eq!(&line.bytes()[MAX_LINE_BYTES - 3..], b"abc");
    }

    /// An empty segment starts nothing; any byte does, and `clear` ends the
    /// line.
    #[test]
    fn is_started_tracks_bytes_and_cut() {
        let mut line = BoundedLine::default();
        line.append(b"");
        assert!(!line.is_started());
        line.append(b"x");
        assert!(line.is_started());
        line.clear();
        assert!(!line.is_started());
        line.append(&[b'a'; MAX_LINE_BYTES + 1]);
        assert!(line.is_started() && line.is_cut());
    }

    /// `clear` empties the line and resets the cut, keeping the allocation,
    /// and the buffer never allocates more than twice the cap.
    #[test]
    fn clear_keeps_the_allocation() {
        let mut line = BoundedLine::default();
        for _ in 0..1024 {
            line.append(&[b'a'; 1024]);
        }
        assert!(line.is_cut());
        assert!(line.capacity() >= MAX_LINE_BYTES);
        assert!(line.capacity() <= 2 * MAX_LINE_BYTES);
        line.clear();
        assert!(!line.is_started() && !line.is_cut());
        assert!(line.bytes().is_empty());
        assert!(line.capacity() >= MAX_LINE_BYTES);
        line.append(b"next");
        assert_eq!(line.bytes(), b"next");
        assert!(!line.is_cut());
    }
}
