//! Replaces secrets with `[MASKED]` in output read in pieces of any size: a
//! secret split across two reads is still caught.

pub const MASKED: &[u8] = b"[MASKED]";

/// The values to mask, longest first, so a secret containing another is
/// masked whole.
#[derive(Debug, Clone, Default)]
pub struct Secrets(Vec<Vec<u8>>);

impl Secrets {
    pub fn new(values: impl IntoIterator<Item = String>) -> Self {
        let mut s = Self::default();
        for v in values {
            s.add(v);
        }
        s
    }

    /// Masked from now on; an empty value is ignored.
    pub fn add(&mut self, value: String) {
        let v = value.into_bytes();
        if v.is_empty() || self.0.contains(&v) {
            return;
        }
        let at = self.0.partition_point(|s| s.len() >= v.len());
        self.0.insert(at, v);
    }
}

pub struct Masker {
    secrets: Secrets,
    held: Vec<u8>,
}

impl Masker {
    pub fn new(secrets: Secrets) -> Self {
        Self { secrets, held: Vec::new() }
    }

    /// Masks `value` from now on, in what is still held too.
    pub fn add(&mut self, value: String) {
        self.secrets.add(value);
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
            if !end && self.secrets.0.iter().any(|s| s.len() > rest.len() && s.starts_with(rest)) {
                break;
            }
            for s in self.secrets.0.iter() {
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
        let mut m = Masker::new(Secrets::new(["s3cr3t".to_string(), "s3cr3t-long".to_string(), String::new()]));
        let mut out = Vec::new();
        for piece in ["a s3", "cr", "3t b s3cr3t-lo", "ng c s3cr3t-l"] {
            out.extend(m.push(piece.as_bytes()));
        }
        out.extend(m.finish());
        assert_eq!(String::from_utf8(out).unwrap(), "a [MASKED] b [MASKED] c [MASKED]-l");
    }

    #[test]
    fn a_mask_added_later_applies_to_what_follows() {
        let mut m = Masker::new(Secrets::default());
        let mut out = m.push(b"tok-1 ");
        m.add("tok-1".into());
        m.add("tok-1-longer".into());
        out.extend(m.push(b"tok-1 tok-1-longer"));
        out.extend(m.finish());
        assert_eq!(String::from_utf8(out).unwrap(), "tok-1 [MASKED] [MASKED]");
    }
}
