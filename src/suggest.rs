//! Autocomplete: words from the file plus the language's keywords, fuzzy matched against the word
//! being typed (first letter must match, the rest in order).

use std::collections::HashSet;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Keyword,
    Word,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub label: String,
    pub kind: Kind,
    /// Char indices that matched, so the list can highlight them.
    pub matched: Vec<usize>,
    score: i32,
}

pub fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Scores `label` against `typed`. Consecutive matches, matching case and prefixes score higher.
fn fuzzy(typed: &str, label: &str) -> Option<(i32, Vec<usize>)> {
    let typed: Vec<char> = typed.chars().collect();
    let label_chars: Vec<char> = label.chars().collect();
    let first = *typed.first()?;
    if !label_chars.first()?.to_lowercase().eq(first.to_lowercase()) {
        return None;
    }
    let mut matched = Vec::with_capacity(typed.len());
    let mut score = 0;
    let mut at = 0;
    let mut previous: Option<usize> = None;
    for &want in &typed {
        let found = (at..label_chars.len())
            .find(|&i| label_chars[i].to_lowercase().eq(want.to_lowercase()))?;
        score += 1;
        if label_chars[found] == want {
            score += 1;
        }
        if previous.is_some_and(|p| p + 1 == found) {
            score += 4;
        }
        // Bonus for landing on the start of a word part: after `_`, or a camelCase hump.
        if found > 0
            && (label_chars[found - 1] == '_'
                || (label_chars[found - 1].is_lowercase() && label_chars[found].is_uppercase()))
        {
            score += 2;
        }
        matched.push(found);
        previous = Some(found);
        at = found + 1;
    }
    if label
        .to_lowercase()
        .starts_with(&typed.iter().collect::<String>().to_lowercase())
    {
        score += 20;
    }
    Some((score, matched))
}

/// Candidates for `typed`, best first. `skip` is the byte range of the word being typed, so it
/// doesn't suggest itself.
pub fn candidates(typed: &str, keywords: &[&str], text: &str, skip: Range<usize>) -> Vec<Item> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut items = Vec::new();
    let consider = |label: &str, kind: Kind, items: &mut Vec<Item>| {
        if label == typed || label.chars().count() < 2 {
            return;
        }
        if let Some((score, matched)) = fuzzy(typed, label) {
            items.push(Item {
                label: label.to_owned(),
                kind,
                matched,
                score,
            });
        }
    };
    for keyword in keywords {
        if seen.insert(keyword) {
            consider(keyword, Kind::Keyword, &mut items);
        }
    }
    let mut start: Option<usize> = None;
    for (i, ch) in text
        .char_indices()
        .chain(std::iter::once((text.len(), ' ')))
    {
        let wordy = i < text.len() && is_word_char(ch);
        match (wordy, start) {
            (true, None) => start = Some(i),
            (false, Some(from)) => {
                start = None;
                if from == skip.start && i == skip.end {
                    continue;
                }
                let word = &text[from..i];
                if word.as_bytes()[0].is_ascii_digit() || !seen.insert(word) {
                    continue;
                }
                consider(word, Kind::Word, &mut items);
                if seen.len() > 20_000 {
                    break;
                }
            }
            _ => {}
        }
    }
    items.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.label.len().cmp(&b.label.len()))
            .then_with(|| a.label.cmp(&b.label))
    });
    items.truncate(200);
    items
}

/// Same rules as the panel for when to ask the AI: at the end of a line (or before closing
/// brackets/quotes), not in a comment, and not right after a `:`.
pub fn should_ask_ai(line_before: &str, line_after: &str) -> bool {
    if !line_after
        .chars()
        .all(|ch| ch.is_whitespace() || ")]}\"'`>;,:".contains(ch))
    {
        return false;
    }
    if line_before.trim_start().starts_with('#') {
        return false;
    }
    !line_before.ends_with(':')
}
