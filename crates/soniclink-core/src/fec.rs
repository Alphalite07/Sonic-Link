use crate::crypto::{CryptoScrambler, MasterKey};
use reedsolomon::ReedSolomon;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum FecError {
    #[error("Reed-Solomon encoding failed: {0}")]
    Encode(String),
    #[error("Too much acoustic noise — packet uncorrectable: {0}")]
    Uncorrectable(String),
}

/// Wraps encrypted bytes in CCSDS RS(255, 223) error correction with an
/// RS-protected 2-byte length prefix inside block 0 (zero unprotected header).
/// Can repair up to 16 completely corrupted bytes ANYWHERE in every 255-byte block.
pub fn fec_encode(encrypted_payload: &[u8]) -> Result<Vec<u8>, FecError> {
    if encrypted_payload.len() > u16::MAX as usize {
        return Err(FecError::Encode("Payload exceeds 64 KiB".into()));
    }
    let rs = ReedSolomon::default();
    let mut framed = Vec::with_capacity(2 + encrypted_payload.len());
    framed.extend_from_slice(&(encrypted_payload.len() as u16).to_le_bytes());
    framed.extend_from_slice(encrypted_payload);
    rs.encode(&framed)
        .map_err(|e| FecError::Encode(format!("{e:?}")))
}

/// Repairs acoustic bit/byte errors across all 255-byte RS blocks and strips length prefix.
pub fn fec_decode(received_bytes: &[u8]) -> Result<Vec<u8>, FecError> {
    let (decoded, _) = fec_decode_with_stats(received_bytes)?;
    Ok(decoded)
}

/// Repairs acoustic bit/byte errors and returns `(decoded_payload, repaired_wire_bytes)`.
pub fn fec_decode_with_stats(received_bytes: &[u8]) -> Result<(Vec<u8>, usize), FecError> {
    if received_bytes.is_empty() || !received_bytes.len().is_multiple_of(255) {
        return Err(FecError::Uncorrectable(format!(
            "Invalid RS block alignment ({} bytes)",
            received_bytes.len()
        )));
    }
    let rs = ReedSolomon::default();
    let num_blocks = received_bytes.len() / 255;
    let max_data_len = num_blocks * 223;
    let corrected = rs
        .decode(received_bytes, max_data_len)
        .map_err(|e| FecError::Uncorrectable(format!("{e:?}")))?;

    if corrected.len() < 2 {
        return Err(FecError::Uncorrectable("Truncated RS payload".into()));
    }
    let real_len = u16::from_le_bytes([corrected[0], corrected[1]]) as usize;
    if 2 + real_len > corrected.len() {
        return Err(FecError::Uncorrectable("Corrupt inner length".into()));
    }

    let payload = corrected[2..2 + real_len].to_vec();
    let repaired = if let Ok(clean) = fec_encode(&payload) {
        if clean.len() == received_bytes.len() {
            clean
                .iter()
                .zip(received_bytes.iter())
                .filter(|(a, b)| a != b)
                .count()
        } else {
            0
        }
    } else {
        0
    };

    Ok((payload, repaired))
}

/// Cryptographically permutes wire bytes before modulation so acoustic burst errors
/// (e.g., coughs or claps) are spread across blocks and frame structure is hidden.
pub fn interleave_wire_bytes(data: &[u8], key: &MasterKey, hop_seed: u16) -> Vec<u8> {
    if data.len() <= 1 {
        return data.to_vec();
    }
    let mut nonce12 = *b"INTERLV00000";
    nonce12[10..12].copy_from_slice(&hop_seed.to_le_bytes());
    let mut scrambler = CryptoScrambler::new(key, &nonce12);
    let perm = scrambler.permutation(data.len());
    let mut out = vec![0u8; data.len()];
    for (dst_idx, &src_idx) in perm.iter().enumerate() {
        out[dst_idx] = data[src_idx];
    }
    out
}

/// Inverse of `interleave_wire_bytes`.
pub fn deinterleave_wire_bytes(data: &[u8], key: &MasterKey, hop_seed: u16) -> Vec<u8> {
    if data.len() <= 1 {
        return data.to_vec();
    }
    let mut nonce12 = *b"INTERLV00000";
    nonce12[10..12].copy_from_slice(&hop_seed.to_le_bytes());
    let mut scrambler = CryptoScrambler::new(key, &nonce12);
    let perm = scrambler.permutation(data.len());
    let mut out = vec![0u8; data.len()];
    for (dst_idx, &src_idx) in perm.iter().enumerate() {
        out[src_idx] = data[dst_idx];
    }
    out
}
