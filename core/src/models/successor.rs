//! Finds the model that takes over from a retired one: the newest model of the same line.
//!
//! A line is a model id without its version, so `claude-opus-5` and `claude-opus-5.6` share the
//! line `claude-opus`. This needs no rules per vendor. Everything that is not a version stays
//! part of the line (`mini`, `fast`, `70b`, `:free`), so a model is never swapped for one of a
//! different size, speed or price.

use std::cmp::{Ordering, Reverse};

use super::SEPARATORS;

/// The best replacement, or `None` when the line has ended. Newer versions win over older ones,
/// stable releases over previews, and then the highest version, which has the longest life left.
pub fn find<'a>(retired: &str, available: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let old = Parsed::new(retired);
    if old.line.is_empty() {
        return None;
    }
    available
        .into_iter()
        .filter(|id| !id.eq_ignore_ascii_case(retired))
        .map(|id| (id, Parsed::new(id)))
        .filter(|(_, model)| model.line == old.line)
        .min_by(|(a_id, a), (b_id, b)| {
            let older = |model: &Parsed| compare(&model.version, &old.version) == Ordering::Less;
            // An id without a date is the rolling name for the latest snapshot.
            let snapshot = |model: &Parsed| Reverse(model.snapshot.unwrap_or(u64::MAX));
            (older(a), a.preview)
                .cmp(&(older(b), b.preview))
                .then_with(|| compare(&b.version, &a.version))
                .then_with(|| snapshot(a).cmp(&snapshot(b)))
                .then_with(|| a_id.cmp(b_id))
        })
        .map(|(id, _)| id)
}

struct Parsed {
    line: String,
    version: Vec<u64>,
    snapshot: Option<u64>,
    preview: bool,
}

impl Parsed {
    fn new(model: &str) -> Self {
        let model = model.to_ascii_lowercase();
        let mut line = Vec::new();
        let mut version = Vec::new();
        let mut snapshot = String::new();
        let mut preview = false;

        for word in model.split(SEPARATORS).filter(|word| !word.is_empty()) {
            if matches!(word, "preview" | "exp" | "experimental" | "beta") {
                preview = true;
                continue;
            }
            let Some((name, number)) = split_version(word) else {
                line.push(word);
                continue;
            };
            // "o3" and "llama3.1" carry their version in the name; "v2" is only a version.
            if !name.is_empty() && name != "v" {
                line.push(name);
            }
            // Four or more digits are a date ("20241022", "0613"), which also claims the numbers
            // after it ("2024-08-06"). So do numbers after "preview" ("preview-05-06").
            if !number.contains('.') && (number.len() >= 4 || !snapshot.is_empty() || preview) {
                snapshot.push_str(number);
            } else {
                version.extend(number.split('.').map(|part| part.parse().unwrap_or(0)));
            }
        }
        Self { line: line.join("-"), version, snapshot: snapshot.parse().ok(), preview }
    }
}

/// Splits "llama3.1" into "llama" and "3.1". `None` for words that are not letters followed by a
/// version, such as "70b".
fn split_version(word: &str) -> Option<(&str, &str)> {
    let start = word.find(|c: char| !c.is_ascii_alphabetic())?;
    let (name, number) = word.split_at(start);
    let is_version = number.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    is_version.then_some((name, number))
}

fn compare(a: &[u64], b: &[u64]) -> Ordering {
    let part = |version: &[u64], i: usize| version.get(i).copied().unwrap_or(0);
    (0..a.len().max(b.len())).map(|i| part(a, i).cmp(&part(b, i))).find(|o| o.is_ne()).unwrap_or(Ordering::Equal)
}
