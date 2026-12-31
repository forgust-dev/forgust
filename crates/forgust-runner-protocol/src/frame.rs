//! Binary frames: job output, the bulk of the traffic.
//!
//! Layout, big-endian: `kind u8 | job u64 | offset u64 | bytes`.
//! `offset` is where `bytes` start in the job's log, so a resend after a
//! reconnect is idempotent: the server keeps what it already has and appends
//! the rest. The leading kind byte leaves room for other streams (service
//! logs) without a new frame format.

use crate::JobId;

/// Kind byte of a job log frame.
pub const KIND_JOB_LOG: u8 = 1;

const HEADER: usize = 1 + 8 + 8;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FrameError {
    #[error("frame too short: {0} bytes")]
    TooShort(usize),
    #[error("unknown frame kind {0}")]
    UnknownKind(u8),
    #[error("job id out of range")]
    BadJob,
}

/// An owned log frame, as the runner builds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFrame {
    pub job: JobId,
    pub offset: u64,
    pub data: Vec<u8>,
}

/// A decoded frame borrowing the received buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogFrameRef<'a> {
    pub job: JobId,
    pub offset: u64,
    pub data: &'a [u8],
}

impl LogFrame {
    pub fn encode(&self) -> Vec<u8> {
        encode(self.job, self.offset, &self.data)
    }
}

/// Encode a log frame without copying `data` into a [`LogFrame`] first.
pub fn encode(job: JobId, offset: u64, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len().saturating_add(HEADER));
    out.push(KIND_JOB_LOG);
    // job ids are database ids: never negative
    out.extend_from_slice(&(job.0 as u64).to_be_bytes());
    out.extend_from_slice(&offset.to_be_bytes());
    out.extend_from_slice(data);
    out
}

pub fn decode(buf: &[u8]) -> Result<LogFrameRef<'_>, FrameError> {
    let (kind, job, offset, data) = split(buf).ok_or(FrameError::TooShort(buf.len()))?;
    if kind != KIND_JOB_LOG {
        return Err(FrameError::UnknownKind(kind));
    }
    let job = i64::try_from(job).map_err(|_| FrameError::BadJob)?;
    Ok(LogFrameRef { job: JobId(job), offset, data })
}

/// The parts of a frame; None when it is shorter than its header.
fn split(buf: &[u8]) -> Option<(u8, u64, u64, &[u8])> {
    let (kind, rest) = buf.split_first()?;
    let (job, rest) = rest.split_first_chunk()?;
    let (offset, data) = rest.split_first_chunk()?;
    Some((*kind, u64::from_be_bytes(*job), u64::from_be_bytes(*offset), data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let f = LogFrame { job: JobId(42), offset: 1 << 40, data: b"hello\n".to_vec() };
        let bytes = f.encode();
        assert_eq!(bytes.len(), HEADER + 6);
        let d = decode(&bytes).unwrap();
        assert_eq!((d.job, d.offset, d.data), (JobId(42), 1 << 40, &b"hello\n"[..]));
    }

    #[test]
    fn empty_data_is_valid() {
        assert_eq!(decode(&encode(JobId(1), 0, b"")).unwrap().data, b"");
    }

    #[test]
    fn rejects_bad_frames() {
        for short in 0..HEADER {
            assert_eq!(decode(&vec![1; short]), Err(FrameError::TooShort(short)));
        }
        assert_eq!(decode(&encode(JobId(1), u64::MAX, b"x")).unwrap().offset, u64::MAX);
        let mut b = encode(JobId(1), 0, b"x");
        b[0] = 9;
        assert_eq!(decode(&b), Err(FrameError::UnknownKind(9)));
        let mut b = encode(JobId(1), 0, b"x");
        b[1] = 0x80;
        assert_eq!(decode(&b), Err(FrameError::BadJob));
    }
}
