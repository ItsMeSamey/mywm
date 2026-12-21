use std::{
    fs, io,
    path::{Path, PathBuf},
};
#[derive(Debug, PartialEq, Eq)]
pub struct Card {
    pub path: PathBuf,
    pub vendor: String,
    pub connected: Vec<String>,
}
pub fn discover(root: &Path) -> io::Result<Vec<Card>> {
    let mut cards = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name
            .strip_prefix("card")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let vendor = fs::read_to_string(entry.path().join("device/vendor"))
            .unwrap_or_default()
            .trim()
            .to_owned();
        let prefix = format!("{name}-");
        let mut connected = Vec::new();
        for connector in fs::read_dir(root)? {
            let connector = connector?;
            let n = connector.file_name();
            let n = n.to_string_lossy();
            if let Some(n) = n.strip_prefix(&prefix) {
                if fs::read_to_string(connector.path().join("status"))
                    .is_ok_and(|s| s.trim() == "connected")
                {
                    connected.push(n.to_owned());
                }
            }
        }
        connected.sort();
        cards.push(Card {
            path: Path::new("/dev/dri").join(name.as_ref()),
            vendor,
            connected,
        });
    }
    cards.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(cards)
}
pub fn choose<'a>(cards: &'a [Card], profile: &str) -> Option<&'a Card> {
    let vendor = match profile {
        "nvidia" => "0x10de",
        "intel" => "0x8086",
        _ => return None,
    };
    cards
        .iter()
        .find(|c| c.vendor == vendor && !c.connected.is_empty())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_requires_connected_output() {
        let cards = [
            Card {
                path: "card0".into(),
                vendor: "0x10de".into(),
                connected: vec!["HDMI-A-1".into()],
            },
            Card {
                path: "card1".into(),
                vendor: "0x8086".into(),
                connected: vec![],
            },
        ];
        assert_eq!(choose(&cards, "nvidia"), Some(&cards[0]));
        assert!(choose(&cards, "intel").is_none());
        assert!(choose(&cards, "bad").is_none());
    }
}
