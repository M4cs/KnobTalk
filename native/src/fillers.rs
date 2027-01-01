use regex::Regex;
use std::sync::LazyLock;

// Only commit context once Parakeet finalizes a segment. Re-evaluate interim
// predictions from the same starting point, including quotes spanning a pause.
#[derive(Clone, Default)]
pub struct Fillers {
    quoted: bool,
    literal: bool,
    list: bool,
    continuation: bool,
}
static SOUND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:u+(?:h+m*|m+h*)|e+r+m+)$").unwrap());
static SOFT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:e+r+|a+h+|h+m+)$").unwrap());

fn core(s: &str) -> &str {
    s.trim_end_matches([',', '.', '!', '?', ':', ';', '…', '—', '–', '-'])
}
fn sentence_end(s: &str) -> bool {
    s.trim_end_matches(['”', '"', '’', ')'])
        .ends_with(['.', '!', '?'])
        && !s.ends_with("..")
}
fn hesitation(raw: &str, word: &str, next: &str, middle: bool) -> bool {
    // Preserve initialisms, responses, compounds, names and technical tokens.
    if core(raw).chars().all(|c| c.is_ascii_uppercase())
        || (word == "uh" && matches!(next, "huh" | "oh"))
    {
        return false;
    }
    SOUND.is_match(word) || (middle && raw.ends_with([',', '…', '—', '-']) && SOFT.is_match(word))
}

impl Fillers {
    fn observe(&mut self, raw: &str, word: &str) {
        for c in raw.chars() {
            match c {
                '"' => self.quoted = !self.quoted,
                '“' => self.quoted = true,
                '”' => self.quoted = false,
                _ => {}
            }
        }
        let cue = matches!(
            word,
            "say"
                | "says"
                | "saying"
                | "said"
                | "spell"
                | "spelling"
                | "type"
                | "write"
                | "literal"
                | "literally"
                | "called"
                | "pronounce"
                | "quote"
                | "word"
                | "words"
                | "filler"
                | "fillers"
                | "phrase"
                | "sound"
        );
        self.continuation = !sentence_end(raw);
        let example = self.literal && (SOUND.is_match(word) || SOFT.is_match(word));
        self.list = self.continuation && (example || self.list && matches!(word, "and" | "or"));
        self.literal = self.continuation
            && (cue
                || self.list
                || self.literal && matches!(word, "like" | "as" | "such" | "the" | "is"));
    }

    pub fn clean(&mut self, text: &str, done: bool) -> String {
        let mut ctx = self.clone();
        let mut out = Vec::<String>::new();
        let mut words = text.split_whitespace().peekable();
        let mut pause = false;
        let mut stop = None;
        while let Some(raw) = words.next() {
            let word = core(raw).to_ascii_lowercase();
            let next = core(words.peek().copied().unwrap_or_default()).to_ascii_lowercase();
            if !ctx.quoted
                && !ctx.literal
                && (hesitation(raw, &word, &next, ctx.continuation || pause)
                    || pause && matches!(raw, "..." | "…" | "—" | "-" | ","))
            {
                pause = true;
                if out
                    .last()
                    .is_some_and(|w| matches!(w.as_str(), "..." | "…" | "—" | "-" | ","))
                {
                    out.pop();
                }
                if !raw.ends_with("..") && raw.ends_with(['.', '!', '?']) {
                    stop = raw.chars().last();
                }
                continue;
            }
            let mut token = raw.to_owned();
            if pause {
                if !ctx.continuation {
                    capitalize(&mut token);
                } else if let Some(last) = out.last_mut() {
                    // Collapse a restart only across an actual hesitation.
                    let prev = core(last).to_ascii_lowercase();
                    if stop.is_none()
                        && !last.ends_with(['.', '!', '?'])
                        && prev == word
                        && matches!(
                            word.as_str(),
                            "i" | "we" | "it" | "they" | "you" | "he" | "she" | "the" | "a" | "to"
                        )
                    {
                        if last.starts_with(char::is_uppercase) {
                            capitalize(&mut token);
                        }
                        out.pop();
                    } else {
                        let boundary =
                            stop.filter(|_| raw.starts_with(char::is_uppercase) && word != "i");
                        join(last, &word, boundary);
                    }
                }
                pause = false;
                stop = None;
            }
            ctx.observe(&token, &word);
            out.push(token);
        }
        if pause && let Some(last) = out.last_mut() {
            join(last, "", stop);
            ctx.continuation = !sentence_end(last);
        }
        if done {
            *self = ctx;
        }
        out.join(" ")
    }
}

fn capitalize(s: &mut str) {
    if let Some(c) = s.get_mut(..1) {
        c.make_ascii_uppercase();
    }
}
fn join(last: &mut String, next: &str, stop: Option<char>) {
    let prior = core(last).to_ascii_lowercase();
    if last.ends_with(',')
        && (stop.is_some()
            || !(matches!(
                prior.as_str(),
                "yes"
                    | "no"
                    | "well"
                    | "okay"
                    | "so"
                    | "first"
                    | "actually"
                    | "however"
                    | "hey"
                    | "sorry"
            ) || matches!(next, "but" | "and" | "or" | "so")))
    {
        last.pop();
    }
    if last.ends_with("...") || last.ends_with(['…', '—', '–']) {
        last.truncate(last.trim_end_matches(['.', '…', '—', '–']).len());
    }
    if let Some(c) = stop
        && !sentence_end(last)
        && !last.ends_with([':', ';'])
    {
        last.push(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edits::{Draft, Words};

    #[test]
    fn hesitations() {
        for (input, want) in [
            ("Um, let's, uh, try that again.", "Let's try that again."),
            ("We, um, we should, erm, try again.", "We should try again."),
            ("Um... uhh, umm, uh, uhm.", ""),
            ("I need the, uhhh, the blue one.", "I need the blue one."),
            ("It was … um … very, very nice.", "It was very, very nice."),
            ("We could, hmm, start now.", "We could start now."),
            ("I was, er, looking for you.", "I was looking for you."),
            ("What time is it, uh?", "What time is it?"),
            ("Well, um, I like it.", "Well, I like it."),
            ("Yeah. Um, that's fine.", "Yeah. That's fine."),
            ("We should try, uh, uh, again.", "We should try again."),
            ("Try this. Um...", "Try this."),
            ("Keep the café, uh, open.", "Keep the café open."),
        ] {
            assert_eq!(Fillers::default().clean(input, true), want, "{input}");
        }
    }
    #[test]
    fn preserves_content() {
        for s in [
            "Can we filter out filler words like um and uh?",
            "The word um is a hesitation.",
            "I like chicken nuggets. You know what I mean?",
            "I think that that makes sense. We had had enough.",
            "I said “well, um, okay” to them.",
            "The ER is near UM. Send the number to UMass.",
            "Uh-oh. Uh huh. Uh-huh. Hmm. Ah, yes!",
            "Spell um. Type uh. Say erm.",
            "Aluminum, umbrella, human, and a drummer.",
            "The file is um.txt and the tag is uh_test.",
            "Measure the gap in mm.",
        ] {
            assert_eq!(Fillers::default().clean(s, true), s, "{s}");
        }
    }
    #[test]
    fn segmented_predictions() {
        let mut f = Fillers::default();
        assert_eq!(f.clean("I said “um", false), "I said “um");
        assert_eq!(f.clean("I, um, said", true), "I said");
        assert_eq!(f.clean("um and uh.", true), "um and uh.");
        assert_eq!(f.clean("Um, let's try.", true), "Let's try.");
        assert_eq!(f.clean("The quote is “we", true), "The quote is “we");
        assert_eq!(
            f.clean("um, like it.” Um, next.", true),
            "um, like it.” Next."
        );
    }
    #[test]
    fn live_edits() {
        for (segments, want) in [
            (
                vec![
                    "Um, keep the blue folder and the, uh, red file.",
                    "Um, delete up to blue folder.",
                ],
                "Keep the blue folder",
            ),
            (
                vec![
                    "We need, um, more apples and pears.",
                    "Delete the last, uh, three words.",
                ],
                "We need more",
            ),
            (
                vec![
                    "I like, um, chicken nuggets.",
                    "Uh, replace chicken nuggets with, um, Doc Martens.",
                ],
                "I like Doc Martens.",
            ),
            (
                vec![
                    "I like, um, chicken nuggets.",
                    "Uh, replace chicken nuggets with Doc Martens.",
                    "Umm, undo that.",
                ],
                "I like chicken nuggets.",
            ),
            (
                vec!["I think", "Um.", "we should go."],
                "I think we should go.",
            ),
            (vec!["Uh, umm."], ""),
        ] {
            for roll in [false, true] {
                let mut f = Fillers::default();
                let mut w = Words::default();
                let mut d = Draft::default();
                for segment in &segments {
                    for done in [false, false, true] {
                        w.update(&mut d, &mut None, &f.clean(segment, done), done, true, roll);
                    }
                    d.flush(&mut None);
                    w.reset();
                }
                assert_eq!(d.text, want, "{segments:?} rolling {roll}");
            }
        }
    }
    #[test]
    fn live_revisions() {
        let mut f = Fillers::default();
        let mut w = Words::default();
        let mut d = Draft::default();
        for (s, done) in [
            ("Um, I need, uh, red shoes", false),
            ("Um, I need, uh, red shoes", false),
            ("I need, um, blue shoes.", true),
        ] {
            w.update(&mut d, &mut None, &f.clean(s, done), done, false, true);
            assert!(!d.text.to_lowercase().contains("um"));
            assert!(!d.text.to_lowercase().contains("uh"));
        }
        assert_eq!(d.text, "I need blue shoes.");
    }
}
