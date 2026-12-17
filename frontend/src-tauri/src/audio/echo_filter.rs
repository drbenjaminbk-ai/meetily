//! Speaker roles for transcript segments and removal of speaker bleed.
//!
//! Without headphones the microphone also hears the system audio, so the same phrase is
//! transcribed twice. A microphone segment is dropped only when most of its words were
//! spoken in the system audio at the same time; anything doubtful is kept.
//!
//! Only `std` is used so the tests can run with plain `rustc --test`.

use std::collections::{HashMap, VecDeque};

/// Values stored in `transcripts.speaker`
pub const SPEAKER_MIC: &str = "mic";
pub const SPEAKER_SYSTEM: &str = "system";

/// Short replies ("да", "ага, понял") are legitimately repeated, so they are never dropped
const MIN_ECHO_WORDS: usize = 3;
/// Share of microphone words that must also be present in the system audio
const ECHO_WORD_SHARE: f64 = 0.7;
/// Allowed shift between the system audio and its acoustic copy, in seconds
const TIME_SLACK: f64 = 1.5;
/// How long system phrases are remembered during a live recording, in seconds
const HISTORY: f64 = 120.0;

struct Phrase {
    start: f64,
    end: f64,
    words: Vec<String>,
}

#[derive(Default)]
pub struct EchoFilter {
    system: VecDeque<Phrase>,
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace('ё', "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

impl EchoFilter {
    pub fn add_system(&mut self, text: &str, start: f64, end: f64) {
        while self.system.front().is_some_and(|phrase| phrase.end + HISTORY < start) {
            self.system.pop_front();
        }
        self.system.push_back(Phrase { start, end, words: words(text) });
    }

    /// True when the microphone phrase is a copy of what the system audio was playing
    pub fn is_echo(&self, text: &str, start: f64, end: f64) -> bool {
        let mic_words = words(text);
        if mic_words.len() < MIN_ECHO_WORDS {
            return false;
        }

        let mut available: HashMap<&str, usize> = HashMap::new();
        for phrase in &self.system {
            if phrase.start <= end + TIME_SLACK && phrase.end + TIME_SLACK >= start {
                for word in &phrase.words {
                    *available.entry(word.as_str()).or_default() += 1;
                }
            }
        }

        let mut matched = 0usize;
        for word in &mic_words {
            if let Some(count) = available.get_mut(word.as_str()) {
                if *count > 0 {
                    *count -= 1;
                    matched += 1;
                }
            }
        }
        matched as f64 >= mic_words.len() as f64 * ECHO_WORD_SHARE
    }
}

/// One transcribed phrase of a finished recording
pub struct RolePhrase<'a> {
    pub text: &'a str,
    pub start: f64,
    pub end: f64,
    pub speaker: Option<&'a str>,
}

/// For phrases sorted by start time, tells which ones are microphone copies of system audio
pub fn find_echo(phrases: &[RolePhrase]) -> Vec<bool> {
    let mut filter = EchoFilter::default();
    let mut system = phrases
        .iter()
        .filter(|phrase| phrase.speaker == Some(SPEAKER_SYSTEM))
        .peekable();

    phrases
        .iter()
        .map(|phrase| {
            if phrase.speaker != Some(SPEAKER_MIC) {
                return false;
            }
            while let Some(next) = system.next_if(|next| next.start <= phrase.end + TIME_SLACK) {
                filter.add_system(next.text, next.start, next.end);
            }
            filter.is_echo(phrase.text, phrase.start, phrase.end)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finished_recording_loses_only_the_echo() {
        let phrase = |text, start, end, speaker| RolePhrase { text, start, end, speaker: Some(speaker) };
        let phrases = [
            phrase("давайте обсудим бюджет на ноябрь", 9.9, 13.2, SPEAKER_MIC),
            phrase("Давайте обсудим бюджет на ноябрь.", 10.0, 13.0, SPEAKER_SYSTEM),
            phrase("Да, у меня есть предложение", 14.0, 16.0, SPEAKER_MIC),
        ];
        assert_eq!(find_echo(&phrases), vec![true, false, false]);
    }

    fn filter() -> EchoFilter {
        let mut filter = EchoFilter::default();
        filter.add_system("Давайте ещё раз обсудим бюджет на ноябрь.", 10.0, 13.0);
        filter
    }

    #[test]
    fn copy_of_system_audio_is_echo() {
        assert!(filter().is_echo("давайте еще раз обсудим бюджет", 10.2, 13.1));
    }

    #[test]
    fn own_speech_over_system_audio_is_kept() {
        assert!(!filter().is_echo("Подождите, я не согласен с этим", 11.0, 13.0));
    }

    #[test]
    fn same_words_later_are_kept() {
        assert!(!filter().is_echo("давайте еще раз обсудим бюджет", 20.0, 23.0));
    }

    #[test]
    fn short_replies_are_kept() {
        assert!(!filter().is_echo("Бюджет на", 11.0, 12.0));
    }

    #[test]
    fn echo_may_span_several_system_phrases() {
        let mut filter = filter();
        filter.add_system("Потом перейдём к рекламе.", 13.6, 15.0);
        assert!(filter.is_echo("бюджет на ноябрь потом перейдем к рекламе", 12.0, 15.2));
    }

    #[test]
    fn old_phrases_are_forgotten() {
        let mut filter = filter();
        filter.add_system("Новая тема", 500.0, 501.0);
        assert_eq!(filter.system.len(), 1);
    }
}
