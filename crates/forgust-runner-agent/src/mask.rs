//! Replaces secrets with `[MASKED]` in output read in pieces of any size: a
//! secret split across two reads is still caught.

pub const MASKED: &[u8] = b"[MASKED]";

pub struct Masker {
    secrets: std::sync::Arc<Vec<Vec<u8>>>,
    held: Vec<u8>,
}

impl Masker {
    /// Longest first, so a secret containing another is masked whole.
    pub fn secrets(values: impl IntoIterator<Item = String>) -> std::sync::Arc<Vec<Vec<u8>>> {
        let mut s: Vec<Vec<u8>> = values.into_iter().filter(|v| !v.is_empty()).map(String::into_bytes).collect();
        s.sort_by_key(|v| std::cmp::Reverse(v.len()));
        s.dedup();
        std::sync::Arc::new(s)
    }

    pub fn new(secrets: std::sync::Arc<Vec<Vec<u8>>>) -> Self {
        Self { secrets, held: Vec::new() }
    }

    /// What can be shown of the output so far; keeps back a tail that may be
    /// the start of a secret.
    pub fn push(&mut self, data: &[u8]) -> Vec<u8> {
        self.held.extend_from_slice(data);
        self.scan(false)
    }

    /// The rest, at the end of the output.
    pub fn finish(&mut self) -> Vec<u8> {
        self.scan(true)
    }

    fn scan(&mut self, end: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.held.len());
        let mut i = 0;
        'scan: while i < self.held.len() {
            let rest = &self.held[i..];
            // more output may complete a longer secret: wait for it
            if !end && self.secrets.iter().any(|s| s.len() > rest.len() && s.starts_with(rest)) {
                break;
            }
            for s in self.secrets.iter() {
                if rest.starts_with(s) {
                    out.extend_from_slice(MASKED);
                    i += s.len();
                    continue 'scan;
                }
            }
            out.push(self.held[i]);
            i += 1;
        }
        self.held.drain(..i);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_across_reads() {
        let mut m = Masker::new(Masker::secrets(["s3cr3t".to_string(), "s3cr3t-long".to_string(), String::new()]));
        let mut out = Vec::new();
        for piece in ["a s3", "cr", "3t b s3cr3t-lo", "ng c s3cr3t-l"] {
            out.extend(m.push(piece.as_bytes()));
        }
        out.extend(m.finish());
        assert_eq!(String::from_utf8(out).unwrap(), "a [MASKED] b [MASKED] c [MASKED]-l");
    }
}
