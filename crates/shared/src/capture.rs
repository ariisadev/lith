use std::time::Instant;

#[cfg(windows)]
pub mod windows;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub width: u32,
    pub height: u32,
    pub pixel: &'static str,
}

pub enum FrameMessage {
    Format(Format),
    Frame(Instant, Vec<u8>),
    Stop,
}

pub fn packed_frame(
    bytes: &[u8],
    offset: usize,
    size: usize,
    stride: i32,
    width: u32,
    height: u32,
) -> Option<Vec<u8>> {
    let row = (width as usize).checked_mul(4)?;
    let pitch = if stride == 0 {
        row
    } else {
        stride.unsigned_abs() as usize
    };
    if pitch < row
        || height == 0
        || (height as usize - 1).checked_mul(pitch)?.checked_add(row)? > size
    {
        return None;
    }
    let distance = (height as usize - 1).checked_mul(pitch)?;
    let last = if stride < 0 {
        offset.checked_sub(distance)?
    } else {
        offset.checked_add(distance)?
    };
    if offset.max(last).checked_add(row)? > bytes.len() {
        return None;
    }
    let mut out = vec![0; row.checked_mul(height as usize)?];
    for y in 0..height as usize {
        let start = if stride < 0 {
            offset.checked_sub(y.checked_mul(pitch)?)?
        } else {
            offset.checked_add(y.checked_mul(pitch)?)?
        };
        if start.checked_add(row)? > bytes.len() {
            return None;
        }
        out[y * row..(y + 1) * row].copy_from_slice(&bytes[start..start + row]);
    }
    Some(out)
}
