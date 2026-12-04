//! What the compositor draws itself it says in English, until it is told
//! what that is in the user's language (`words`, its own `words.rs`): the
//! menu of a window and the tips of its buttons, and what it asks when a
//! program does not answer.

use serde_json::{Map, Value, json};

use crate::lang::{Msg, msg};

const WORDS: &[Msg] = &[
    msg!("window" | "Restore"),
    msg!("window" | "Move"),
    msg!("window" | "Size"),
    msg!("Minimize"),
    msg!("Maximize"),
    msg!("Close"),
    msg!("Move to Workspace"),
    msg!("Workspace %1"),
    msg!("This window"),
    msg!("“%1” is not responding"),
    msg!("You can wait a little longer, or force it to quit. What it has not saved is then lost."),
    msg!("Wait"),
    msg!("Force Quit"),
    msg!("Leave it for now and ask again later"),
    msg!("End this program"),
];

/// What tells the compositor all of them.
pub fn request() -> Value {
    let words: Map<String, Value> = WORDS
        .iter()
        .map(|w| (w.english().to_owned(), w.text().into()))
        .collect();
    json!({"do": "words", "words": words})
}

#[cfg(test)]
mod tests {
    use super::WORDS;
    use std::path::Path;

    fn source(dir: &Path, out: &mut String) {
        for path in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
            if path.is_dir() {
                source(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push_str(&std::fs::read_to_string(&path).unwrap());
            }
        }
    }

    /// It knows them by their English, which is only written where it
    /// draws them: one changed there would be told it in vain.
    #[test]
    fn the_compositor_says_all_of_them() {
        let mut oriel = String::new();
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../oriel/src");
        source(Path::new(dir), &mut oriel);
        for w in WORDS {
            let said = format!("{:?}", w.english());
            assert!(oriel.contains(&said), "the compositor does not say {said}");
        }
    }
}
