//! Job log lines as the runner writes them and the server stores them, each
//! with its time (the web's `log.ts` parses the same, and `/api/v4` hands it
//! to glab as GitLab's own log format):
//!
//! `<RFC 3339 time, UTC> <stream: 2 hex digits><O|E><' '|'+'><content>`
//!
//! `O` is stdout, `E` stderr. A line written in pieces is closed with a
//! newline after each piece, and each piece after the first is marked `+`
//! (it continues the line before).

/// Standard output.
pub const STDOUT: u8 = b'O';
/// Standard error, also the runner's own diagnostics.
pub const STDERR: u8 = b'E';

/// `data` with a prefix on each line, stamped `time`. `mid_line` carries
/// over between calls: whether the last piece ended without a newline, so
/// that the next one is marked as its continuation.
pub fn encode(data: &[u8], stream: u8, time: &str, mid_line: &mut bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len().saturating_add(40));
    for piece in data.split_inclusive(|b| *b == b'\n') {
        out.extend_from_slice(time.as_bytes());
        out.extend_from_slice(b" 00");
        out.push(stream);
        out.push(if *mid_line { b'+' } else { b' ' });
        out.extend_from_slice(piece);
        *mid_line = !piece.ends_with(b"\n");
        if *mid_line {
            out.push(b'\n');
        }
    }
    out
}

/// A prefixed line, split up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line<'a> {
    pub time: &'a str,
    /// [`STDOUT`] or [`STDERR`].
    pub stream: u8,
    /// It continues the line before (`+`).
    pub continues: bool,
    /// What was written, newline included.
    pub content: &'a str,
}

/// `line` (one line of a log, newline included) split up; None when it has no
/// prefix (a log from before timestamps).
pub fn decode(line: &str) -> Option<Line<'_>> {
    let (time, rest) = line.split_once(' ')?;
    let [a, b, stream @ (STDOUT | STDERR), mark @ (b'+' | b' '), ..] = rest.as_bytes() else { return None };
    let prefixed =
        time.len() >= 20 && time.ends_with('Z') && time.as_bytes().get(10) == Some(&b'T') && a.is_ascii_hexdigit() && b.is_ascii_hexdigit();
    prefixed.then_some(Line { time, stream: *stream, continues: *mark == b'+', content: rest.get(4..)? })
}

/// A log without its prefixes, continued lines joined: the text as written.
pub fn plain(log: &str) -> String {
    let mut out = String::with_capacity(log.len());
    for line in log.split_inclusive('\n') {
        match decode(line) {
            Some(l) => {
                if l.continues && out.ends_with('\n') {
                    out.pop();
                }
                out.push_str(l.content);
            }
            None => out.push_str(line),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: &str = "2026-12-07T19:51:06.000000Z";

    #[test]
    fn lines_are_stamped_and_continued() {
        let mut mid = false;
        let mut out = encode(b"one\ntw", STDOUT, T, &mut mid);
        out.extend(encode(b"o\n", STDOUT, T, &mut mid));
        out.extend(encode(b"oops\n", STDERR, T, &mut mid));
        assert_eq!(String::from_utf8(out).unwrap(), format!("{T} 00O one\n{T} 00O tw\n{T} 00O+o\n{T} 00E oops\n"));
        assert!(!mid);
    }

    #[test]
    fn what_is_encoded_decodes_to_what_was_written() {
        let pieces: [(&[u8], u8); 6] =
            [(b"one\ntw", STDOUT), (b"o\n", STDOUT), (b"", STDOUT), (b"no newline", STDERR), (b" at all", STDERR), (b"\n\nlast", STDOUT)];
        let mut mid = false;
        let mut log = Vec::new();
        let mut written = Vec::new();
        for (data, stream) in pieces {
            log.extend(encode(data, stream, T, &mut mid));
            written.extend_from_slice(data);
        }
        let log = String::from_utf8(log).unwrap();
        // the last piece had no newline: the log closes it, the text doesn't have it
        assert_eq!(plain(&log).strip_suffix('\n'), Some(String::from_utf8(written).unwrap().as_str()));
        assert!(log.lines().all(|l| decode(&format!("{l}\n")).is_some()), "every line is prefixed: {log}");
    }

    #[test]
    fn lines_without_a_prefix_stay_as_they_are() {
        assert_eq!(decode("plain text\n"), None);
        assert_eq!(decode("2026-12-07 not a time\n"), None);
        for cut in ["", "0", "00", "00O", "é0O x", "00é x", "00Oé"] {
            assert_eq!(decode(&format!("{T} {cut}")), None, "{cut}");
        }
        assert_eq!(plain("old log\nline\n"), "old log\nline\n");
        let line = format!("{T} 01E+x\n");
        let l = decode(&line).unwrap();
        assert_eq!((l.stream, l.continues, l.content), (STDERR, true, "x\n"));
    }
}
