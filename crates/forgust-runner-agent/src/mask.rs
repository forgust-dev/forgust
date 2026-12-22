//! Replaces secrets with `[MASKED]` in output read in pieces of any size: a
//! secret split across two reads is still caught.

pub const MASKED: &[u8] = b"[MASKED]";

/// The shortest line of a secret masked on its own (what a masked variable needs).
const MIN_LINE: usize = 8;

/// The values to mask, longest first, so a secret containing another is
/// masked whole.
#[derive(Debug, Clone, Default)]
pub struct Secrets {
    values: Vec<Vec<u8>>,
    starts: Starts,
}

/// The two bytes secrets start with, a bit for each pair: nearly all of a
/// log is passed over on this alone, however many secrets there are.
#[derive(Debug, Clone)]
struct Starts(Box<[u64; 1024]>);

impl Default for Starts {
    fn default() -> Self {
        Self(Box::new([0; 1024]))
    }
}

impl Starts {
    fn add(&mut self, secret: &[u8]) {
        match *secret {
            [a, b, ..] => self.set(a, b),
            // whatever follows it
            [a] => (0..=255).for_each(|b| self.set(a, b)),
            [] => {}
        }
    }

    fn set(&mut self, a: u8, b: u8) {
        let pair = usize::from(u16::from_be_bytes([a, b]));
        self.0[pair / 64] |= 1 << (pair % 64);
    }

    fn has(&self, a: u8, b: u8) -> bool {
        let pair = usize::from(u16::from_be_bytes([a, b]));
        self.0[pair / 64] & (1 << (pair % 64)) != 0
    }
}

impl Secrets {
    pub fn new(values: impl IntoIterator<Item = String>) -> Self {
        let mut s = Self::default();
        for v in values {
            s.add(v);
        }
        s
    }

    /// Masked from now on, whole and each of its lines (a key may be printed
    /// indented, or in part); an empty value is ignored.
    pub fn add(&mut self, value: String) {
        self.add_one(value.trim());
        if value.trim().contains('\n') {
            // a shorter line (a brace, a word) would mask what is no secret
            value.lines().map(str::trim).filter(|l| l.len() >= MIN_LINE).for_each(|l| self.add_one(l));
        }
        self.add_one(&value);
    }

    fn add_one(&mut self, value: &str) {
        let v = value.as_bytes().to_vec();
        if v.is_empty() || self.values.contains(&v) {
            return;
        }
        self.starts.add(&v);
        let at = self.values.partition_point(|s| s.len() >= v.len());
        self.values.insert(at, v);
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
        // what is shown goes to `out` in runs: `held[shown..i]` is still to
        let (mut shown, mut i) = (0, 0);
        while i < self.held.len() {
            let rest = &self.held[i..];
            if let [a, b, ..] = *rest
                && !self.secrets.starts.has(a, b)
            {
                i += 1;
                continue;
            }
            // more output may complete a longer secret: wait for it
            if !end && self.secrets.values.iter().take_while(|s| s.len() > rest.len()).any(|s| s.starts_with(rest)) {
                break;
            }
            match self.secrets.values.iter().find(|s| rest.starts_with(s)) {
                Some(s) => {
                    out.extend_from_slice(&self.held[shown..i]);
                    out.extend_from_slice(MASKED);
                    i += s.len();
                    shown = i;
                }
                None => i += 1,
            }
        }
        out.extend_from_slice(&self.held[shown..i]);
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

    #[test]
    fn a_secret_of_several_lines_is_masked_in_part_too() {
        let key = "-----BEGIN KEY-----\nMIIBVgIBADANBg\nkqhkiG9w0BAQEF\n}\n-----END KEY-----\n";
        let mask = |text: &str| {
            let mut m = Masker::new(Secrets::new([key.to_string(), "short\n".to_string()]));
            let mut out = m.push(text.as_bytes());
            out.extend(m.finish());
            String::from_utf8(out).unwrap()
        };
        assert_eq!(mask(key), "[MASKED]");
        assert_eq!(mask("  MIIBVgIBADANBg\r\n  kqhkiG9w0BAQEF\r\n"), "  [MASKED]\r\n  [MASKED]\r\n");
        assert_eq!(mask("fn x() {} short"), "fn x() {} [MASKED]");
    }

    /// What masking means, a byte and a secret at a time.
    fn plainly(secrets: &[&str], text: &[u8]) -> Vec<u8> {
        let mut secrets: Vec<&[u8]> = secrets.iter().map(|s| s.as_bytes()).filter(|s| !s.is_empty()).collect();
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        let (mut out, mut i) = (Vec::new(), 0);
        while i < text.len() {
            match secrets.iter().find(|s| text[i..].starts_with(s)) {
                Some(s) => {
                    out.extend_from_slice(MASKED);
                    i += s.len();
                }
                None => {
                    out.push(text[i]);
                    i += 1;
                }
            }
        }
        out
    }

    #[test]
    fn however_the_output_is_cut_the_same_is_masked() {
        // xorshift: the same cases every time
        let mut x = 0x2545_f491_4f6c_dd1d_u64;
        let mut below = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as usize % n
        };
        // few letters, so secrets start, contain and follow each other
        let sets: [&[&str]; 6] =
            [&["a"], &["ab", "abab", "ba"], &["aab", "ab", "b"], &["abcabcab", "bca", "ca"], &["c", "cc", "ccc"], &["", "abc\nab", "é"]];
        for _ in 0..4000 {
            let secrets = sets[below(sets.len())];
            let text: Vec<u8> = (0..below(60)).flat_map(|_| ["a", "b", "c", "\n", "é"][below(5)].bytes()).collect();
            let mut m = Masker::new(Secrets::new(secrets.iter().map(ToString::to_string)));
            let (mut out, mut rest) = (Vec::new(), &text[..]);
            while !rest.is_empty() {
                let (piece, after) = rest.split_at(1 + below(rest.len()));
                out.extend(m.push(piece));
                rest = after;
            }
            out.extend(m.finish());
            assert_eq!(out, plainly(secrets, &text), "{secrets:?} in {:?}", String::from_utf8_lossy(&text));
        }
    }
}
