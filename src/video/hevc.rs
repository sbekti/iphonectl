//! What the viewer needs to know about the HEVC (H.265) frames the phone sends.
//!
//! Frames arrive in Annex-B form: each NAL unit follows a `00 00 00 01` or `00 00 01` start code. A browser
//! decoder needs to know which frames are keyframes, and needs a codec string such as `hvc1.1.6.L153.B0` that
//! describes the stream's profile, tier and level. Those are in the sequence parameter set (SPS).

/// NAL unit types (ITU-T H.265, table 7-1).
const SPS: u8 = 33;
/// IRAP pictures, the ones a decoder can start from, use types 16 to 23.
const IRAP: std::ops::RangeInclusive<u8> = 16..=23;

/// The NAL units in an Annex-B stream, without their start codes.
pub fn nal_units(stream: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= stream.len() {
        if stream[i..i + 3] == [0, 0, 1] {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut units = Vec::with_capacity(starts.len());
    for (n, &start) in starts.iter().enumerate() {
        let mut end = starts.get(n + 1).map_or(stream.len(), |&next| next - 3);
        // A four-byte start code leaves its leading zero at the end of the unit before it.
        if n + 1 < starts.len() && end > start && stream[end - 1] == 0 {
            end -= 1;
        }
        if end >= start + 2 {
            units.push(&stream[start..end]);
        }
    }
    units
}

fn nal_type(unit: &[u8]) -> u8 {
    (unit[0] >> 1) & 0x3F
}

pub fn is_keyframe(frame: &[u8]) -> bool {
    nal_units(frame).into_iter().any(|unit| IRAP.contains(&nal_type(unit)))
}

/// The codec string WebCodecs expects for the stream, from the SPS in a keyframe.
pub fn codec(frame: &[u8]) -> Option<String> {
    let sps = nal_units(frame).into_iter().find(|unit| nal_type(unit) == SPS)?;
    // Skip the two-byte NAL header, then the byte with the VPS ID, sub-layer count and nesting flag. The
    // profile, tier and level come next, in 12 bytes.
    let rbsp = without_emulation_prevention(&sps[2..]);
    let ptl = rbsp.get(1..13)?;
    let profile_space = ptl[0] >> 6;
    let tier = if ptl[0] & 0x20 != 0 { 'H' } else { 'L' };
    let profile = ptl[0] & 0x1F;
    // The compatibility flags are written first flag first. The codec string wants them as a number with flag
    // 0 in the lowest bit, so the bits are reversed.
    let compatibility = u32::from_be_bytes([ptl[1], ptl[2], ptl[3], ptl[4]]).reverse_bits();
    let constraints = &ptl[5..11];
    let level = ptl[11];

    let space = match profile_space {
        1 => "A",
        2 => "B",
        3 => "C",
        _ => "",
    };
    let mut codec = format!("hvc1.{space}{profile}.{compatibility:X}.{tier}{level}");
    // Constraint bytes are listed up to the last one that isn't zero.
    let used = constraints.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    for byte in &constraints[..used] {
        codec += &format!(".{byte:X}");
    }
    Some(codec)
}

/// Removes the `03` bytes an encoder inserts after `00 00` so the payload never looks like a start code.
fn without_emulation_prevention(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut zeros = 0;
    for &b in bytes {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An SPS for the Main profile, Main tier, level 3.1, progressive frames only.
    const SPS_MAIN_31: [u8; 15] =
        [0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x00, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00, 93];

    fn annexb(units: &[&[u8]]) -> Vec<u8> {
        units.iter().flat_map(|u| [&[0, 0, 0, 1][..], u].concat()).collect()
    }

    #[test]
    fn reads_the_codec_string_from_the_sps() {
        let frame = annexb(&[&[0x40, 0x01, 0x0C], &SPS_MAIN_31, &[0x26, 0x01, 0xAF]]);
        assert_eq!(codec(&frame).as_deref(), Some("hvc1.1.6.L93.90"));
    }

    #[test]
    fn tells_keyframes_from_other_frames() {
        // Type 19 is an IDR picture; type 1 is an ordinary one.
        assert!(is_keyframe(&annexb(&[&[19 << 1, 0x01, 0xAA]])));
        assert!(!is_keyframe(&annexb(&[&[1 << 1, 0x01, 0xAA]])));
    }

    #[test]
    fn splits_on_both_start_code_lengths() {
        let stream = [&[0, 0, 0, 1, 0x40, 0x01][..], &[0, 0, 1, 0x42, 0x01, 0x05]].concat();
        assert_eq!(nal_units(&stream), [&[0x40, 0x01][..], &[0x42, 0x01, 0x05]]);
    }

    #[test]
    fn removes_emulation_prevention_bytes() {
        assert_eq!(without_emulation_prevention(&[0, 0, 3, 1, 0, 0, 3, 0]), [0, 0, 1, 0, 0, 0]);
    }
}
