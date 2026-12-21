// Linux evdev codes; Smithay adds eight for XKB.
pub fn keycode(id: Option<(u32, u32)>, code: u32) -> u32 {
    // This host's keyd Rapoo profile emits F3/F4 for HomePage/Prog1
    // and passes Mail through. Smithay reports (product, vendor).
    if id == Some((0x0ade, 0x0fac)) {
        return match code.checked_sub(8) {
            Some(61 | 172) => 191,
            Some(62 | 148 | 155 | 215) => 192,
            _ => code,
        };
    }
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
        172 => 183,
        148 | 155 | 215 => 184,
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
    fn keyd_rapoo_contrast() {
        let id = Some((0x0ade, 0x0fac));
        for (raw, mapped) in [
            (61, 191),
            (62, 192),
            (155, 192),
            (183, 191),
            (184, 192),
            (115, 123),
        ] {
            assert_eq!(keycode(id, raw + 8), mapped);
        }
    }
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
            (172, 183),
            (148, 184),
            (155, 184),
            (215, 184),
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
