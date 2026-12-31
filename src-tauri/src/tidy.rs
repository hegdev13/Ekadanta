//! Small, safe corrections to dictated text. Nothing here guesses at meaning.

use crate::transcribe::{join, Word};

const FILLERS: [&str; 9] = ["um", "umm", "uh", "uhh", "uhm", "erm", "hmm", "hmmm", "mhm"];
/// Said to win time, when commas set them apart.
const ASIDES: [&str; 2] = ["you know", "i mean"];
/// Words that are only ever doubled by accident. "That that" and "very very"
/// can be meant.
const STUTTERS: [&str; 16] = [
    "a", "an", "and", "at", "for", "i", "in", "it", "my", "of", "our", "the", "to", "we", "with",
    "your",
];
/// A few words said twice are a sentence begun again, if one of them is one of
/// these: "if I was, if I was". Without them it may be meant: "five five".
const RESTARTS: [&str; 16] = [
    "he", "i", "i'm", "if", "it", "it's", "my", "our", "she", "that's", "the", "they", "we",
    "what", "you", "your",
];

/// Tidies a whole text.
pub fn tidy(text: &str) -> String {
    let words = text.split_whitespace().map(|word| Word {
        text: word.into(),
        start: 0.0,
        end: 0.0,
        settled: true,
    });
    join(&tidy_words(&words.collect::<Vec<_>>(), true))
}

/// Removes hesitations, false starts and stuttered words, and capitalizes the
/// starts of sentences. `starts` tells whether the first word is one.
pub fn tidy_words(said: &[Word], mut starts: bool) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    for word in said {
        let bare = bare(&word.text);
        if FILLERS.contains(&bare.as_str()) {
            // Keep the end of the sentence that a filler closed.
            let end = word.text.chars().last().filter(|c| ".?!".contains(*c));
            let last = words.last_mut().map(|word| &mut word.text);
            if let (Some(end), Some(last)) = (end, last) {
                last.truncate(last.trim_end_matches([',', ';', '-']).len());
                if last.ends_with(char::is_alphanumeric) {
                    last.push(end);
                }
            }
            continue;
        }
        if let Some(last) = words.last_mut() {
            // "the the" but not "the, the" or "to. To".
            if last.text.to_lowercase() == bare && STUTTERS.contains(&bare.as_str()) {
                *last = word.clone();
                continue;
            }
        }
        words.push(word.clone());
        drop_aside(&mut words);
        drop_restart(&mut words);
    }
    for word in &mut words {
        if starts {
            capitalize(&mut word.text);
        }
        starts = ends_sentence(&word.text);
    }
    words
}

pub fn ends_sentence(word: &str) -> bool {
    word.ends_with(['.', '?', '!']) && !word.trim_end_matches('.').contains('.')
}

/// Drops the last two words if they are an aside between commas.
fn drop_aside(words: &mut Vec<Word>) {
    let Some(start) = words.len().checked_sub(2) else {
        return;
    };
    let aside = join(&words[start..]).to_lowercase();
    let apart = start == 0 || words[start - 1].text.ends_with([',', '.', '?', '!']);
    if apart && aside.strip_suffix(',').is_some_and(|a| ASIDES.contains(&a)) {
        words.truncate(start);
    }
}

/// Drops the first of two copies of the last two to four words.
fn drop_restart(words: &mut Vec<Word>) {
    for length in 2..=4 {
        let Some(first) = words.len().checked_sub(2 * length) else {
            return;
        };
        let second = first + length;
        let said: Vec<String> = words[first..].iter().map(|w| bare(&w.text)).collect();
        if said[..length] == said[length..]
            && said.iter().any(|w| RESTARTS.contains(&w.as_str()))
            && !words[first..second]
                .iter()
                .any(|w| w.text.ends_with(['.', '?', '!']))
        {
            words.drain(first..second);
            return;
        }
    }
}

/// The word alone, without punctuation or capitals.
pub fn bare(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

fn capitalize(word: &mut String) {
    // Leaves names like iPhone alone.
    if word.chars().any(char::is_uppercase) {
        return;
    }
    if let Some(first) = word.chars().next() {
        let upper: String = first.to_uppercase().collect();
        word.replace_range(..first.len_utf8(), &upper);
    }
}

#[cfg(test)]
mod tests {
    use super::tidy;

    #[test]
    fn removes_hesitations_and_keeps_meaning() {
        for (said, typed) in [
            ("", ""),
            ("um", ""),
            (
                "Um, can you ask the the finance team?",
                "Can you ask the finance team?",
            ),
            ("I I think so, uh.", "I think so."),
            ("That works um. thanks", "That works. Thanks"),
            ("the plan is, uh, ready", "The plan is, ready"),
            (
                "I know that that is very very good",
                "I know that that is very very good",
            ),
            ("Log in to to the site", "Log in to the site"),
            ("If I was, if I was to pick one", "If I was to pick one"),
            ("I think we can we can ship it", "I think we can ship it"),
            ("I know. I know it", "I know. I know it"),
            ("Call five five five five", "Call five five five five"),
            ("Again and again and again", "Again and again and again"),
            ("Move this and this and this", "Move this and this and this"),
            (
                "All the books, you know, most of them. I mean, I like them",
                "All the books, most of them. I like them",
            ),
            ("Do you know, by any chance?", "Do you know, by any chance?"),
            (
                "Give it to, to be clear, Sam",
                "Give it to, to be clear, Sam",
            ),
            ("We use e.g. rust and node", "We use e.g. rust and node"),
            ("iPhone sales. NASA", "iPhone sales. NASA"),
            (
                "The umbrella is in the album",
                "The umbrella is in the album",
            ),
        ] {
            assert_eq!(tidy(said), typed, "from {said:?}");
        }
    }
}
