// Temporary XKB map for arbitrary Unicode clipboard text.
use smithay::input::keyboard::xkb;
use std::{collections::HashMap, fmt::Write};

pub fn keymap(text: &str) -> Option<(String, Vec<u32>)> {
    if text.len() > 8192 { return None; }
    let mut assigned = HashMap::new();
    let mut codes = Vec::with_capacity(text.len());
    let mut keys = String::new();
    let mut symbols = String::new();
    for c in text.chars() {
        let i = assigned.len();
        if let Some(&code) = assigned.get(&c) {
            codes.push(code);
            continue;
        }
        // XKB keycodes span 8 through 255. Never type a truncated selection.
        if i == 248 { return None; }
        let code = i as u32 + 8;
        assigned.insert(c, code);
        codes.push(code);
        write!(keys, "<K{i:03}> = {code}; ").unwrap();
        let sym = match c {
            '\n' => "Return".into(),
            '\t' => "Tab".into(),
            c => xkb::keysym_get_name(xkb::utf32_to_keysym(c as u32)),
        };
        write!(symbols, "key <K{i:03}> {{ [ {sym} ] }}; ").unwrap();
    }
    Some((format!("xkb_keymap {{ xkb_keycodes {{ minimum=8; maximum=255; {keys} }}; xkb_types {{ include \"complete\" }}; xkb_compatibility {{ include \"complete\" }}; xkb_symbols {{ {symbols} }}; }};"),codes))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipboard_limits() {
        let mut text: String = (0x400..0x400 + 248).map(|x| char::from_u32(x).unwrap()).collect();
        text.push('Ё');
        assert_eq!(keymap(&text).unwrap().1[247..], [255, 9]);
        text.push('x');
        assert!(keymap(&text).is_none());
        assert!(keymap(&"é".repeat(4096)).is_some());
        assert!(keymap(&"é".repeat(4097)).is_none());
    }
    #[test]
    fn unicode_map() {
        let (map, codes) = keymap("aé\na").unwrap();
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
