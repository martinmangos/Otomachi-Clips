//! The frame number drawn as a strip of black and white cells across the top of
//! the window, readable again from a recorded clip at any scale.
//!
//! Cells, left to right: white, black (calibration), 24 bits of the frame
//! number (most significant first), 8 check bits, white, black.

/// Cells in the strip.
pub const CELLS: usize = 36;
/// Frame numbers wrap here.
pub const FRAME_MODULO: u32 = 1 << 24;
/// Height of the strip as a fraction of the window height.
pub const HEIGHT_FRACTION: f64 = 1.0 / 20.0;

const CHECK_SALT: u8 = 0x5A;

fn check_bits(frame: u32) -> u8 {
    let [a, b, c, _] = frame.to_le_bytes();
    a ^ b.rotate_left(3) ^ c.rotate_left(5) ^ CHECK_SALT
}

/// The cells of `frame` as a bit mask: bit `i` set means cell `i` is white.
#[must_use]
pub fn encode(frame: u32) -> u64 {
    let frame = frame % FRAME_MODULO;
    let payload = (u64::from(frame) << 8) | u64::from(check_bits(frame));
    let mut cells = 0u64;
    let mut set = |cell: usize| cells |= 1 << cell;
    set(0);
    set(CELLS - 2);
    for bit in 0..32 {
        if payload >> (31 - bit) & 1 == 1 {
            set(2 + bit);
        }
    }
    cells
}

/// Reads a frame number from the luminance at the centre of each cell. `None`
/// when the calibration cells or the check bits do not match.
#[must_use]
pub fn decode(luma: &[u8; CELLS]) -> Option<u32> {
    let white = u16::from(luma[0].min(luma[CELLS - 2]));
    let black = u16::from(luma[1].max(luma[CELLS - 1]));
    // Needs real contrast: compression must not have flattened the strip.
    if white < black + 60 {
        return None;
    }
    let threshold = (white + black) / 2;
    let payload = (0..32).fold(0u64, |acc, bit| {
        (acc << 1) | u64::from(u16::from(luma[2 + bit]) > threshold)
    });
    let frame = u32::try_from(payload >> 8).ok()?;
    (check_bits(frame) == (payload & 0xFF) as u8).then_some(frame)
}

/// The centre x of `cell` in a strip `width` pixels wide.
#[must_use]
pub fn cell_centre(cell: usize, width: usize) -> usize {
    (cell * 2 + 1) * width / (CELLS * 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint(cells: u64, black: u8, white: u8) -> [u8; CELLS] {
        std::array::from_fn(|i| if cells >> i & 1 == 1 { white } else { black })
    }

    #[test]
    fn every_frame_number_reads_back_even_with_washed_out_levels() {
        for frame in [0, 1, 59, 3600, 0x00AB_CDEF, FRAME_MODULO - 1] {
            assert_eq!(decode(&paint(encode(frame), 0, 255)), Some(frame));
            assert_eq!(decode(&paint(encode(frame), 50, 180)), Some(frame));
        }
        assert_eq!(decode(&paint(encode(FRAME_MODULO + 7), 16, 235)), Some(7));
    }

    #[test]
    fn a_damaged_or_flat_strip_is_rejected() {
        let mut cells = paint(encode(1234), 16, 235);
        cells[20] = if cells[20] > 128 { 16 } else { 235 };
        assert_eq!(decode(&cells), None);
        assert_eq!(decode(&[128; CELLS]), None);
    }

    #[test]
    fn cell_centres_stay_inside_their_cell() {
        assert_eq!(cell_centre(0, 360), 5);
        assert_eq!(cell_centre(CELLS - 1, 360), 355);
    }
}
