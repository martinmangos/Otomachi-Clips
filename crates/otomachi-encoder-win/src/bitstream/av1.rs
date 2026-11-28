//! AV1 OBU walking and the IVF framing some MFTs add.

/// Walks the OBUs of an AV1 temporal unit (low-overhead format) and returns
/// `(obu_type, obu_bytes_with_size_field)`; stops at the first malformed OBU.
pub(crate) fn av1_obus(data: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        let first = data[pos];
        let header_len = if first & 0x04 != 0 { 2 } else { 1 };
        let mut cursor = pos + header_len;
        let len = if first & 0x02 != 0 {
            let mut value = 0usize;
            let mut shift = 0;
            loop {
                let Some(&byte) = data.get(cursor) else {
                    return out;
                };
                cursor += 1;
                value |= usize::from(byte & 0x7f) << shift;
                shift += 7;
                if byte & 0x80 == 0 || shift > 28 {
                    break;
                }
            }
            value
        } else {
            data.len().saturating_sub(cursor)
        };
        let Some(end) = cursor.checked_add(len).filter(|&e| e <= data.len()) else {
            return out;
        };
        // Header + size field + payload, exactly as in the stream.
        out.push(((first >> 3) & 0x0f, data[pos..end].to_vec()));
        pos = end;
    }
    out
}

/// Length of the IVF framing in front of an AV1 output sample (0 if none).
/// The Intel AV1 MFT wraps its output in IVF: each temporal unit follows a
/// 12-byte frame header (payload size as u32 LE, then a u64 timestamp), and the
/// first sample also starts with the `DKIF` file header.
pub(crate) fn ivf_prefix_len(data: &[u8]) -> usize {
    let file_header = match data {
        // The file header stores its own length at offset 6.
        [b'D', b'K', b'I', b'F', _, _, lo, hi, ..] => usize::from(u16::from_le_bytes([*lo, *hi])),
        _ => 0,
    };
    let frame = data.get(file_header..).unwrap_or_default();
    match frame.split_first_chunk::<12>() {
        // Only when the declared size matches exactly what follows.
        Some(([a, b, c, d, ..], unit))
            if usize::try_from(u32::from_le_bytes([*a, *b, *c, *d])) == Ok(unit.len()) =>
        {
            file_header + 12
        }
        _ => 0,
    }
}
