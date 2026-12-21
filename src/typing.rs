// Temporary XKB map for arbitrary Unicode clipboard text.
use smithay::input::keyboard::xkb;
pub fn keymap(text: &str) -> (String, Vec<u32>) {
    let mut chars = Vec::new();
    let mut codes = Vec::new();
    for c in text.chars() {
        let i = chars.iter().position(|x| *x == c).unwrap_or_else(|| {
            chars.push(c);
            chars.len() - 1
        });
        codes.push(i as u32 + 8);
    }
    let mut keys = String::new();
    let mut symbols = String::new();
    for (i, c) in chars.iter().enumerate() {
        let name = format!("K{i:03}");
        keys += &format!("<{name}> = {}; ", i + 8);
        let sym = match c {
            '\n' => "Return".into(),
            '\t' => "Tab".into(),
            c => xkb::keysym_get_name(xkb::utf32_to_keysym(*c as u32)),
        };
        symbols += &format!("key <{name}> {{ [ {sym} ] }}; ");
    }
    (format!("xkb_keymap {{ xkb_keycodes {{ minimum=8; maximum=255; {keys} }}; xkb_types {{ include \"complete\" }}; xkb_compatibility {{ include \"complete\" }}; xkb_symbols {{ {symbols} }}; }};"),codes)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_map() {
        let (map, codes) = keymap("aé\na");
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        assert!(xkb::Keymap::new_from_string(
            &ctx,
            map,
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS
        )
        .is_some());
        assert_eq!(codes, [8, 9, 10, 8]);
    }
}
