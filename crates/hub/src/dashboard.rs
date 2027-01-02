//! How the user arranged the Dashboard: `dashboard.json` (D31). Every node has a card there by itself, so the
//! file holds only what was changed: where a card was put, what is hidden, which value a card shows.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::files;

/// What was changed of a node's card. Those that were put somewhere are first, in the order of the file; the
/// others come after them, by name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub addr: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub placed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// The property in its chart; `None`: the first one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shows: Option<String>,
}

const LIST: &str = "cards";

pub(crate) fn load(path: &Path) -> Vec<Card> {
    files::load_list(path, LIST)
}

pub(crate) fn save(path: &Path, cards: &[Card]) -> Result<(), Error> {
    files::save_list(path, LIST, cards)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cards_come_back_and_a_bad_one_does_not_cost_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dashboard.json");
        assert_eq!(load(&path), []);
        let cards = [
            Card {
                addr: 2,
                shows: Some("humidity".into()),
                ..Card::default()
            },
            Card {
                addr: 1,
                placed: true,
                hidden: true,
                shows: None,
            },
        ];
        save(&path, &cards).unwrap();
        assert_eq!(load(&path), cards);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("\"addr\": 1", "\"addr\": \"one\"")).unwrap();
        assert_eq!(load(&path), cards[..1]);
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            2,
            "and a copy is kept"
        );
    }
}
