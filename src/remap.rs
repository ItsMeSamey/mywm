// Linux evdev codes; Smithay adds eight for XKB.
pub fn keycode(id: Option<(u32, u32)>, code: u32) -> u32 {
    if id != Some((0x1008, 0x24ae)) {
        return code;
    }
    let Some(raw) = code.checked_sub(8) else {
        return code;
    };
    let mapped = match raw {
        88 => 113,
        113 => 88,
        87 => 115,
        68 => 114,
        115 => 87,
        114 => 68,
        59 => 224,
        60 => 225,
        158 => 59,
        159 => 60,
        172 => 61,
        148 => 62,
        61 => 183,
        62 => 184,
        63 => 99,
        364 => 63,
        _ => raw,
    };
    mapped + 8
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_specific() {
        for (a, b) in [
            (88, 113),
            (113, 88),
            (87, 115),
            (68, 114),
            (115, 87),
            (114, 68),
            (59, 224),
            (60, 225),
            (158, 59),
            (159, 60),
            (172, 61),
            (148, 62),
            (61, 183),
            (62, 184),
            (63, 99),
            (364, 63),
        ] {
            assert_eq!(keycode(Some((0x1008, 0x24ae)), a + 8), b + 8);
            assert_eq!(keycode(Some((1, 2)), a + 8), a + 8);
            assert_eq!(keycode(None, a + 8), a + 8);
        }
    }
}
