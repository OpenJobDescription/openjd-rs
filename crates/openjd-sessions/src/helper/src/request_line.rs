// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! The size limits on the request lines the cross-user helper reads from its
//! stdin, and the bounded reader that applies them.
//!
//! `std`-only, because it compiles into the standalone helper binary (a
//! nested crate that cannot depend on `openjd-sessions`) and is also
//! `#[path]`-included at the root of `openjd-sessions`, whose
//! `cross_user_helper::encode_request_line` checks each request against
//! [`MAX_REQUEST_LINE_LENGTH`] before writing it. See
//! specs/sessions/embedded-cross-user-helper.md § Request size limits.

use std::io::{BufRead, ErrorKind};

/// Most bytes of one request line, its newline included, that the helper
/// reads between commands: a Run, or a Cancel or Shutdown with no command
/// running.
///
/// A Run request carries the command, its arguments and its whole
/// environment, so the limit covers what an OS lets a process start with.
/// Linux takes at most 6 MiB of arguments and environment together (a
/// quarter of the stack limit, capped at 6 MiB; 2 MiB at the usual 8 MiB
/// stack), counting each string's bytes, its NUL and an 8-byte pointer.
/// The same content in JSON costs no more than that unless it needs
/// escapes, so 8 MiB leaves 2 MiB for escapes at the Linux ceiling. macOS
/// takes 1 MiB, which fits even if every byte became a six-byte `\u00XX`.
/// A Windows command line is at most 32,767 UTF-16 units (at most 96 KiB
/// of UTF-8); Windows sets no limit on the environment block, so this
/// limit is what bounds it.
pub const MAX_REQUEST_LINE_LENGTH: usize = 8 * 1024 * 1024;

/// Most bytes of one line, its newline included, that the Unix runner reads
/// from stdin while its command runs. Only a Cancel is acted on then, and a
/// Cancel line is under 150 bytes.
// openjd-sessions includes this file only for the request limit.
#[allow(dead_code)]
pub const MAX_RUN_TIME_LINE_LENGTH: usize = 4 * 1024;

/// What [`read_request_line`] read.
#[derive(Debug, PartialEq, Eq)]
pub enum RequestLine {
    /// End of input, with nothing read.
    Eof,
    /// A line, in the buffer with its newline; at end of input, a final
    /// line without one.
    Line,
    /// A line longer than the limit. Its first `limit` bytes are in the
    /// buffer and the rest of it, up to and including its newline or end of
    /// input, was skipped without being kept.
    TooLong,
}

/// Read one line from `reader` into `buf`, keeping at most `limit` bytes of
/// it, newline included.
///
/// `buf` is cleared first. A line that reaches `limit` bytes without a
/// newline and has more input after them is [`RequestLine::TooLong`]: the
/// rest of it is read and dropped, so the next call starts at the next
/// line. A final line of exactly `limit` bytes with no newline is a
/// [`RequestLine::Line`], as it fits. `buf` holds at most `limit`
/// bytes, and while it grows to that its old and new allocations are both
/// held, so memory peaks under twice `limit`, plus the reader's own buffer.
/// A read error other than `Interrupted` is returned as is, with the bytes
/// read so far in `buf`; the next call goes on from where the error left
/// the stream.
// openjd-sessions includes this file only for the request limit, and calls
// the reader from its tests.
#[cfg_attr(not(test), allow(dead_code))]
pub fn read_request_line(
    reader: &mut impl BufRead,
    buf: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<RequestLine> {
    buf.clear();
    loop {
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if available.is_empty() {
            return Ok(if buf.is_empty() {
                RequestLine::Eof
            } else {
                RequestLine::Line
            });
        }
        let room = limit - buf.len();
        let newline = available.iter().position(|&b| b == b'\n');
        let wanted = newline.map_or(available.len(), |i| i + 1);
        if wanted <= room {
            buf.extend_from_slice(&available[..wanted]);
            reader.consume(wanted);
            if newline.is_some() {
                return Ok(RequestLine::Line);
            }
        } else {
            buf.extend_from_slice(&available[..room]);
            reader.consume(room);
            skip_line(reader)?;
            return Ok(RequestLine::TooLong);
        }
    }
}

/// Read and drop the rest of the current line, through its newline or to
/// end of input, one reader buffer at a time.
fn skip_line(reader: &mut impl BufRead) -> std::io::Result<()> {
    loop {
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if available.is_empty() {
            return Ok(());
        }
        match available.iter().position(|&b| b == b'\n') {
            Some(i) => {
                reader.consume(i + 1);
                return Ok(());
            }
            None => {
                let n = available.len();
                reader.consume(n);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Read};

    fn read_all(input: &[u8], limit: usize, capacity: usize) -> Vec<(RequestLine, Vec<u8>)> {
        let mut reader = BufReader::with_capacity(capacity, input);
        let mut out = Vec::new();
        loop {
            let mut buf = Vec::new();
            let r = read_request_line(&mut reader, &mut buf, limit).unwrap();
            if r == RequestLine::Eof {
                return out;
            }
            out.push((r, buf));
        }
    }

    /// The limits the spec gives: 8 MiB between commands, 4 KiB during a run.
    #[test]
    fn the_limits_are_8_mib_and_4_kib() {
        assert_eq!(MAX_REQUEST_LINE_LENGTH, 8_388_608);
        assert_eq!(MAX_RUN_TIME_LINE_LENGTH, 4_096);
    }

    /// A line of exactly `limit` bytes, newline included, is read whole; one
    /// byte more is too long. Either way the next line is read whole, at
    /// every reader buffer size around the limit.
    #[test]
    fn the_limit_counts_the_newline() {
        for capacity in [1, 2, 7, 9, 10, 11, 64] {
            let input = b"aaaaaaaaa\nnext\n";
            assert_eq!(
                read_all(input, 10, capacity),
                vec![
                    (RequestLine::Line, b"aaaaaaaaa\n".to_vec()),
                    (RequestLine::Line, b"next\n".to_vec()),
                ],
                "capacity {capacity}"
            );
            let input = b"aaaaaaaaaa\nnext\n";
            assert_eq!(
                read_all(input, 10, capacity),
                vec![
                    (RequestLine::TooLong, b"aaaaaaaaaa".to_vec()),
                    (RequestLine::Line, b"next\n".to_vec()),
                ],
                "capacity {capacity}"
            );
        }
    }

    /// A final line without a newline is a line, also at exactly the limit;
    /// a too-long one at end of input is too long; an empty input is end of
    /// input.
    #[test]
    fn end_of_input() {
        assert_eq!(
            read_all(b"tail", 10, 3),
            vec![(RequestLine::Line, b"tail".to_vec())]
        );
        for capacity in [3, 10, 11] {
            assert_eq!(
                read_all(b"aaaaaaaaaa", 10, capacity),
                vec![(RequestLine::Line, b"aaaaaaaaaa".to_vec())],
                "capacity {capacity}"
            );
            assert_eq!(
                read_all(b"aaaaaaaaaab", 10, capacity),
                vec![(RequestLine::TooLong, b"aaaaaaaaaa".to_vec())],
                "capacity {capacity}"
            );
        }
        assert_eq!(
            read_all(b"aaaaaaaaaaaaaaa", 10, 3),
            vec![(RequestLine::TooLong, b"aaaaaaaaaa".to_vec())]
        );
        assert_eq!(read_all(b"", 10, 3), vec![]);
    }

    /// Only the newline ends a line, and invalid UTF-8 is kept as bytes for
    /// the caller to reject.
    #[test]
    fn bytes_are_kept_as_read() {
        assert_eq!(
            read_all(b"a\rb\xff\n", 10, 2),
            vec![(RequestLine::Line, b"a\rb\xff\n".to_vec())]
        );
    }

    /// A reader that counts how many bytes it hands out, so a test can see
    /// how much of a long line was skipped rather than kept.
    struct Repeat {
        left: usize,
    }

    impl Read for Repeat {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let n = out.len().min(self.left);
            out[..n].fill(b'x');
            self.left -= n;
            Ok(n)
        }
    }

    /// A 64 MiB line with no newline is skipped to its end while `buf` keeps
    /// at most `limit` bytes.
    #[test]
    fn a_long_line_is_skipped_without_being_kept() {
        let mut reader = BufReader::with_capacity(8 * 1024, Repeat { left: 64 << 20 });
        let mut buf = Vec::new();
        let r = read_request_line(&mut reader, &mut buf, 4096).unwrap();
        assert_eq!(r, RequestLine::TooLong);
        assert_eq!(buf.len(), 4096);
        assert!(buf.capacity() <= 2 * 4096, "capacity {}", buf.capacity());
        assert_eq!(reader.get_ref().left, 0);
        assert_eq!(
            read_request_line(&mut reader, &mut buf, 4096).unwrap(),
            RequestLine::Eof
        );
    }

    /// A reader that hands out `steps` in order: `Ok(bytes)` as one read,
    /// `Err(kind)` as an error of that kind.
    struct Scripted {
        steps: std::collections::VecDeque<Result<&'static [u8], ErrorKind>>,
    }

    impl Read for Scripted {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            match self.steps.pop_front() {
                None => Ok(0),
                Some(Err(kind)) => Err(kind.into()),
                Some(Ok(bytes)) => {
                    assert!(bytes.len() <= out.len());
                    out[..bytes.len()].copy_from_slice(bytes);
                    Ok(bytes.len())
                }
            }
        }
    }

    fn script(steps: &[Result<&'static [u8], ErrorKind>]) -> BufReader<Scripted> {
        BufReader::with_capacity(
            8,
            Scripted {
                steps: steps.iter().copied().collect(),
            },
        )
    }

    /// An interrupted read is retried, both while reading a line and while
    /// skipping the rest of a long one.
    #[test]
    fn an_interrupted_read_is_retried() {
        use ErrorKind::Interrupted;
        let mut buf = Vec::new();

        let mut reader = script(&[Err(Interrupted), Ok(b"li"), Err(Interrupted), Ok(b"ne\n")]);
        assert_eq!(
            read_request_line(&mut reader, &mut buf, 10).unwrap(),
            RequestLine::Line
        );
        assert_eq!(buf, b"line\n");

        // The limit is reached in the first read, so the interrupts land in
        // the skip.
        let mut reader = script(&[
            Ok(b"aaaa"),
            Err(Interrupted),
            Ok(b"aa"),
            Err(Interrupted),
            Ok(b"a\nok\n"),
        ]);
        assert_eq!(
            read_request_line(&mut reader, &mut buf, 2).unwrap(),
            RequestLine::TooLong
        );
        assert_eq!(buf, b"aa");
        assert_eq!(
            read_request_line(&mut reader, &mut buf, 10).unwrap(),
            RequestLine::Line
        );
        assert_eq!(buf, b"ok\n");
    }

    /// Any other read error is returned, whether it comes while reading a
    /// line or while skipping the rest of a long one, and the next read goes
    /// on from where the error left the stream.
    #[test]
    fn a_read_error_is_returned_from_the_skip() {
        use ErrorKind::BrokenPipe;
        let mut buf = Vec::new();
        let mut reader = script(&[Ok(b"aaaa"), Err(BrokenPipe), Ok(b"a\nok\n")]);
        let e = read_request_line(&mut reader, &mut buf, 2).unwrap_err();
        assert_eq!(e.kind(), BrokenPipe);
        assert_eq!(buf, b"aa");
        assert_eq!(
            read_request_line(&mut reader, &mut buf, 10).unwrap(),
            RequestLine::Line
        );
        assert_eq!(buf, b"a\n");
    }

    /// Any other read error is returned.
    #[test]
    fn a_read_error_is_returned() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(ErrorKind::BrokenPipe.into())
            }
        }
        let mut buf = Vec::new();
        let e = read_request_line(&mut BufReader::new(Broken), &mut buf, 10).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::BrokenPipe);
    }
}
