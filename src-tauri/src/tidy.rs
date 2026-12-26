//! Small, safe corrections to dictated text. Nothing here guesses at meaning.

const FILLERS: [&str; 6] = ["um", "umm", "uh", "uhh", "uhm", "erm"];
/// Words that are only ever doubled by accident. "That that" and "very very"
/// can be meant.
const STUTTERS: [&str; 16] = [
    "a", "an", "and", "at", "for", "i", "in", "it", "my", "of", "our", "the", "to", "we", "with",
    "your",
];

/// Removes hesitations and stuttered words, and starts with a capital.
pub fn tidy(text: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let bare = bare(word);
        if FILLERS.contains(&bare.as_str()) {
            // Keep the end of the sentence that a filler closed.
            let end = word.chars().last().filter(|c| ".?!".contains(*c));
            if let (Some(end), Some(last)) = (end, words.last_mut()) {
                last.truncate(last.trim_end_matches([',', ';', '-']).len());
                if last.ends_with(char::is_alphanumeric) {
                    last.push(end);
                }
            }
            continue;
        }
        if let Some(last) = words.last_mut() {
            // "the the" but not "the, the" or "to. To".
            if last.to_lowercase() == bare && STUTTERS.contains(&bare.as_str()) {
                last.clear();
                last.push_str(word);
                continue;
            }
        }
        words.push(word.to_string());
    }
    let mut starts = true;
    for word in &mut words {
        if starts {
            capitalize(word);
        }
        starts = word.ends_with(['.', '?', '!']) && !word.trim_end_matches('.').contains('.');
    }
    words.join(" ")
}

fn bare(word: &str) -> String {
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
