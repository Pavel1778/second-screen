//! Splitting an H.264 Annex B byte stream into access units.
//!
//! Media Foundation wants one sample per access unit, while a file or the wire
//! carries one flat byte stream with start codes. The splitter follows the
//! rules from ITU-T H.264 Annex B closely enough for single-layer streams:
//!
//! * an access unit delimiter (type 9) always starts a new unit;
//! * SPS/PPS/SEI (types 7, 8, 6) that follow a coded slice start a new unit;
//! * a coded slice (types 1..5) whose `first_mb_in_slice` is 0 starts a new
//!   picture, which is how streams without access unit delimiters (x264
//!   default) are split.
//!
//! This module is platform independent on purpose: it is unit tested on Linux.

use thiserror::Error;

/// NAL unit types that carry coded slice data.
const fn is_vcl(nal_type: u8) -> bool {
    matches!(nal_type, 1..=5)
}

const NAL_TYPE_SEI: u8 = 6;
const NAL_TYPE_SPS: u8 = 7;
const NAL_TYPE_PPS: u8 = 8;
const NAL_TYPE_AUD: u8 = 9;
const NAL_TYPE_IDR: u8 = 5;

/// One access unit, start codes preserved so it can be fed to a decoder as is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnit {
    pub data: Vec<u8>,
    /// True when the unit contains an IDR slice.
    pub keyframe: bool,
}

impl AccessUnit {
    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AnnexBError {
    #[error("stream does not start with an Annex B start code")]
    NoStartCode,
    #[error("NAL unit of type {nal_type} at offset {offset} is empty")]
    EmptyNal { offset: usize, nal_type: u8 },
}

/// Splits `stream` into access units.
pub fn split_access_units(stream: &[u8]) -> Result<Vec<AccessUnit>, AnnexBError> {
    let nals = find_nals(stream)?;

    let mut units: Vec<AccessUnit> = Vec::new();
    let mut current_start: Option<usize> = None;
    let mut current_end = 0usize;
    let mut current_has_vcl = false;
    let mut current_keyframe = false;

    for nal in &nals {
        let starts_new_unit = match current_start {
            None => true,
            Some(_) => {
                if nal.nal_type == NAL_TYPE_AUD {
                    true
                } else if matches!(nal.nal_type, NAL_TYPE_SPS | NAL_TYPE_PPS | NAL_TYPE_SEI) {
                    current_has_vcl
                } else if is_vcl(nal.nal_type) {
                    current_has_vcl && starts_picture(stream, nal)?
                } else {
                    false
                }
            }
        };

        if starts_new_unit {
            if let Some(start) = current_start {
                units.push(AccessUnit {
                    data: stream[start..current_end].to_vec(),
                    keyframe: current_keyframe,
                });
            }
            current_start = Some(nal.start);
            current_has_vcl = false;
            current_keyframe = false;
        }

        if is_vcl(nal.nal_type) {
            current_has_vcl = true;
        }
        if nal.nal_type == NAL_TYPE_IDR {
            current_keyframe = true;
        }
        current_end = nal.end;
    }

    if let Some(start) = current_start {
        units.push(AccessUnit {
            data: stream[start..current_end].to_vec(),
            keyframe: current_keyframe,
        });
    }

    Ok(units)
}

/// Returns true when the slice header declares `first_mb_in_slice == 0`.
fn starts_picture(stream: &[u8], nal: &NalRef) -> Result<bool, AnnexBError> {
    if nal.header >= nal.end {
        return Err(AnnexBError::EmptyNal {
            offset: nal.start,
            nal_type: nal.nal_type,
        });
    }
    // The slice header starts right after the one byte NAL header.
    let rbsp = rbsp_prefix(&stream[nal.header + 1..nal.end], 8);
    let mut reader = BitReader::new(&rbsp);
    Ok(reader.read_ue()? == 0)
}

/// Removes emulation prevention bytes (0x03 after 0x00 0x00) for the first
/// `max_bytes` output bytes; the slice header fields used here live at the
/// start of the NAL.
fn rbsp_prefix(payload: &[u8], max_bytes: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(max_bytes.min(payload.len()));
    let mut zeros = 0u8;
    for &byte in payload {
        if out.len() >= max_bytes {
            break;
        }
        if zeros >= 2 && byte == 0x03 {
            zeros = 0;
            continue;
        }
        out.push(byte);
        zeros = if byte == 0 {
            zeros.saturating_add(1)
        } else {
            0
        };
    }
    out
}

struct NalRef {
    /// Offset of the start code, so access units keep their leading start code.
    start: usize,
    /// Offset of the NAL header byte.
    header: usize,
    /// Offset of the next start code (or the end of the stream).
    end: usize,
    nal_type: u8,
}

fn find_nals(stream: &[u8]) -> Result<Vec<NalRef>, AnnexBError> {
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut index = 0usize;
    while index + 3 <= stream.len() {
        if stream[index] == 0 && stream[index + 1] == 0 {
            if stream[index + 2] == 1 {
                starts.push((index, index + 3));
                index += 3;
                continue;
            }
            if stream[index + 2] == 0 && index + 4 <= stream.len() && stream[index + 3] == 1 {
                starts.push((index, index + 4));
                index += 4;
                continue;
            }
        }
        index += 1;
    }

    let Some(&(first_start, _)) = starts.first() else {
        return Err(AnnexBError::NoStartCode);
    };
    if first_start != 0 {
        return Err(AnnexBError::NoStartCode);
    }

    let mut nals = Vec::with_capacity(starts.len());
    for (position, (start, header)) in starts.iter().enumerate() {
        let end = starts
            .get(position + 1)
            .map(|(next_start, _)| *next_start)
            .unwrap_or(stream.len());
        if *header >= end {
            return Err(AnnexBError::EmptyNal {
                offset: *start,
                nal_type: 0,
            });
        }
        nals.push(NalRef {
            start: *start,
            header: *header,
            end,
            nal_type: stream[*header] & 0x1f,
        });
    }
    Ok(nals)
}

struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit: 0 }
    }

    fn read_bit(&mut self) -> Result<u32, AnnexBError> {
        let byte = self.data.get(self.bit / 8).ok_or(AnnexBError::EmptyNal {
            offset: 0,
            nal_type: 0,
        })?;
        let shift = 7 - (self.bit % 8);
        self.bit += 1;
        Ok(u32::from((byte >> shift) & 1))
    }

    /// Reads an unsigned Exp-Golomb code (ue(v)).
    fn read_ue(&mut self) -> Result<u32, AnnexBError> {
        let mut leading_zeros = 0u32;
        while self.read_bit()? == 0 {
            leading_zeros += 1;
            if leading_zeros > 31 {
                return Err(AnnexBError::EmptyNal {
                    offset: 0,
                    nal_type: 0,
                });
            }
        }
        let mut value = 0u32;
        for _ in 0..leading_zeros {
            value = (value << 1) | self.read_bit()?;
        }
        Ok((1u32 << leading_zeros) - 1 + value)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn start_code() -> [u8; 4] {
        [0, 0, 0, 1]
    }

    fn nal(nal_type: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = start_code().to_vec();
        out.push(0x60 | nal_type); // nal_ref_idc = 3
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn splits_aud_delimited_stream() {
        let mut stream = Vec::new();
        stream.extend(nal(NAL_TYPE_AUD, &[0x09]));
        stream.extend(nal(NAL_TYPE_SPS, &[0x64, 0x00]));
        stream.extend(nal(NAL_TYPE_PPS, &[0x00]));
        stream.extend(nal(5, &[0x88]));
        stream.extend(nal(NAL_TYPE_AUD, &[0x09]));
        stream.extend(nal(1, &[0x88]));
        let units = split_access_units(&stream).unwrap();
        assert_eq!(units.len(), 2);
        assert!(units[0].keyframe);
        assert!(!units[1].keyframe);
    }

    #[test]
    fn splits_on_slice_boundaries_without_aud() {
        // x264 without AUD: SPS PPS IDR-slice P-slice P-slice.
        let mut stream = Vec::new();
        stream.extend(nal(NAL_TYPE_SPS, &[0x64, 0x00]));
        stream.extend(nal(NAL_TYPE_PPS, &[0x00]));
        stream.extend(nal(NAL_TYPE_IDR, &[0x88]));
        stream.extend(nal(1, &[0x88]));
        stream.extend(nal(1, &[0x88]));
        let units = split_access_units(&stream).unwrap();
        assert_eq!(units.len(), 3);
        assert_eq!(units.iter().filter(|unit| unit.keyframe).count(), 1);
        assert!(units[0].data.starts_with(&start_code()));
        assert!(units[1].data.starts_with(&start_code()));
    }

    #[test]
    fn keeps_multiple_slices_of_one_picture_together() {
        // first_mb_in_slice = 0 opens the picture, 0b1000... is a non-zero value
        // for the second slice, so both slices stay in one access unit.
        let mut stream = Vec::new();
        stream.extend(nal(NAL_TYPE_SPS, &[0x64, 0x00]));
        stream.extend(nal(NAL_TYPE_PPS, &[0x00]));
        stream.extend(nal(NAL_TYPE_IDR, &[0x88]));
        stream.extend(nal(NAL_TYPE_IDR, &[0x48]));
        let units = split_access_units(&stream).unwrap();
        assert_eq!(units.len(), 1);
        assert!(units[0].keyframe);
    }

    #[test]
    fn rejects_stream_without_start_code() {
        assert_eq!(
            split_access_units(&[1, 2, 3, 4, 5]),
            Err(AnnexBError::NoStartCode)
        );
        assert_eq!(split_access_units(&[]), Err(AnnexBError::NoStartCode));
    }

    #[test]
    fn accepts_three_byte_start_codes() {
        let stream = vec![0, 0, 1, 0x67, 0x64, 0, 0, 1, 0x68, 0x00];
        let units = split_access_units(&stream).unwrap();
        assert_eq!(units.len(), 1);
        assert!(!units[0].keyframe);
    }

    #[test]
    fn strips_emulation_prevention_bytes() {
        // 00 00 03 08 becomes 00 00 08 in the RBSP.
        assert_eq!(rbsp_prefix(&[0x00, 0x00, 0x03, 0x08], 8), vec![0, 0, 8]);
        assert_eq!(rbsp_prefix(&[0x00, 0x00, 0x01], 8), vec![0, 0, 1]);
        assert_eq!(rbsp_prefix(&[0x65, 0x88], 8), vec![0x65, 0x88]);
    }

    #[test]
    fn exp_golomb_decodes_known_values() {
        // ue(v): 1 -> 0, 010 -> 1, 011 -> 2, 00100 -> 3
        let cases: [(&[u8], u32); 4] = [
            (&[0b1000_0000], 0),
            (&[0b0100_0000], 1),
            (&[0b0110_0000], 2),
            (&[0b0010_0000], 3),
        ];
        for (bytes, expected) in cases {
            let mut reader = BitReader::new(bytes);
            assert_eq!(reader.read_ue().unwrap(), expected);
        }
    }
}
