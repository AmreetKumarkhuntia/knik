//! Text to phonemes, and phonemes to the input of the Kokoro model.

use std::process::Command;

use anyhow::{Result, anyhow};
use misaki_rs::fallback::{Fallback, FallbackError};
use misaki_rs::{G2P, Language};

/// The most phonemes the model takes at once.
pub const MAX_PHONEMES: usize = 510;

/// The phonemes the model knows, each with its token id.
const TOKENS: &[(char, i64)] = &[
    (';', 1),
    (':', 2),
    (',', 3),
    ('.', 4),
    ('!', 5),
    ('?', 6),
    ('—', 9),
    ('…', 10),
    ('"', 11),
    ('(', 12),
    (')', 13),
    ('“', 14),
    ('”', 15),
    (' ', 16),
    ('\u{303}', 17),
    ('ʣ', 18),
    ('ʥ', 19),
    ('ʦ', 20),
    ('ʨ', 21),
    ('ᵝ', 22),
    ('ꭧ', 23),
    ('A', 24),
    ('I', 25),
    ('O', 31),
    ('Q', 33),
    ('S', 35),
    ('T', 36),
    ('W', 39),
    ('Y', 41),
    ('ᵊ', 42),
    ('a', 43),
    ('b', 44),
    ('c', 45),
    ('d', 46),
    ('e', 47),
    ('f', 48),
    ('h', 50),
    ('i', 51),
    ('j', 52),
    ('k', 53),
    ('l', 54),
    ('m', 55),
    ('n', 56),
    ('o', 57),
    ('p', 58),
    ('q', 59),
    ('r', 60),
    ('s', 61),
    ('t', 62),
    ('u', 63),
    ('v', 64),
    ('w', 65),
    ('x', 66),
    ('y', 67),
    ('z', 68),
    ('ɑ', 69),
    ('ɐ', 70),
    ('ɒ', 71),
    ('æ', 72),
    ('β', 75),
    ('ɔ', 76),
    ('ɕ', 77),
    ('ç', 78),
    ('ɖ', 80),
    ('ð', 81),
    ('ʤ', 82),
    ('ə', 83),
    ('ɚ', 85),
    ('ɛ', 86),
    ('ɜ', 87),
    ('ɟ', 90),
    ('ɡ', 92),
    ('ɥ', 99),
    ('ɨ', 101),
    ('ɪ', 102),
    ('ʝ', 103),
    ('ɯ', 110),
    ('ɰ', 111),
    ('ŋ', 112),
    ('ɳ', 113),
    ('ɲ', 114),
    ('ɴ', 115),
    ('ø', 116),
    ('ɸ', 118),
    ('θ', 119),
    ('œ', 120),
    ('ɹ', 123),
    ('ɾ', 125),
    ('ɻ', 126),
    ('ʁ', 128),
    ('ɽ', 129),
    ('ʂ', 130),
    ('ʃ', 131),
    ('ʈ', 132),
    ('ʧ', 133),
    ('ʊ', 135),
    ('ʋ', 136),
    ('ʌ', 138),
    ('ɣ', 139),
    ('ɤ', 140),
    ('χ', 142),
    ('ʎ', 143),
    ('ʒ', 147),
    ('ʔ', 148),
    ('ˈ', 156),
    ('ˌ', 157),
    ('ː', 158),
    ('ʰ', 162),
    ('ʲ', 164),
    ('↓', 169),
    ('→', 171),
    ('↗', 172),
    ('↘', 173),
    ('ᵻ', 177),
];

/// How Kokoro's phoneme alphabet names the letters and digits.
const NAMES: &[(char, &str)] = &[
    ('A', "ˈA"),
    ('B', "bˈi"),
    ('C', "sˈi"),
    ('D', "dˈi"),
    ('E', "ˈi"),
    ('F', "ˈɛf"),
    ('G', "ʤˈi"),
    ('H', "ˈAʧ"),
    ('I', "ˈI"),
    ('J', "ʤˈA"),
    ('K', "kˈA"),
    ('L', "ˈɛl"),
    ('M', "ˈɛm"),
    ('N', "ˈɛn"),
    ('O', "ˈO"),
    ('P', "pˈi"),
    ('Q', "kjˈu"),
    ('R', "ˈɑɹ"),
    ('S', "ˈɛs"),
    ('T', "tˈi"),
    ('U', "jˈu"),
    ('V', "vˈi"),
    ('W', "dˈʌbᵊlju"),
    ('X', "ˈɛks"),
    ('Y', "wˈI"),
    ('Z', "zˈi"),
    ('0', "zˈɪɹO"),
    ('1', "wˈʌn"),
    ('2', "tˈu"),
    ('3', "θɹˈi"),
    ('4', "fˈɔɹ"),
    ('5', "fˈIv"),
    ('6', "sˈɪks"),
    ('7', "sˈɛvən"),
    ('8', "ˈAt"),
    ('9', "nˈIn"),
];

/// What espeak writes, and Kokoro's way to write it; longer texts come first.
const FROM_ESPEAK: &[(&str, &str)] = &[
    ("ʔˌn\u{329}", "ʔn"),
    ("ʔn\u{329}", "ʔn"),
    ("a^ɪ", "I"),
    ("a^ʊ", "W"),
    ("d^ʒ", "ʤ"),
    ("e^ɪ", "A"),
    ("t^ʃ", "ʧ"),
    ("ɔ^ɪ", "Y"),
    ("ə^l", "ᵊl"),
    ("ʲo", "jo"),
    ("ʲə", "jə"),
    ("e", "A"),
    ("ʲ", ""),
    ("ɚ", "əɹ"),
    ("r", "ɹ"),
    ("x", "k"),
    ("ç", "k"),
    ("ɐ", "ə"),
    ("ɬ", "l"),
    ("\u{303}", ""),
];

/// American English text to phonemes.
pub struct Phonemizer(G2P);

impl Phonemizer {
    pub fn new() -> Self {
        let mut g2p = G2P::with_fallback(Language::EnglishUS, Some(Box::new(UnknownWords)));
        // Without this a word nobody can pronounce becomes a question mark symbol.
        g2p.unk = String::new();
        Phonemizer(g2p)
    }

    /// The phonemes of the text, in parts the model can take.
    pub fn phonemize(&self, text: &str) -> Result<Vec<String>> {
        let (_, tokens) = self.0.g2p(text).map_err(|e| anyhow!("{e}"))?;
        let words = tokens.into_iter().map(|token| {
            let space = if token.whitespace.is_empty() { "" } else { " " };
            token.phonemes.unwrap_or_default() + space
        });
        Ok(split(&words.collect::<Vec<_>>()))
    }
}

/// The token ids of the phonemes. The model was trained to skip the ones it does not know.
pub fn token_ids(phonemes: &str) -> Vec<i64> {
    let id = |phoneme| TOKENS.iter().find(|(known, _)| *known == phoneme).map(|(_, id)| *id);
    phonemes.chars().filter_map(id).collect()
}

/// Joins words into parts of at most `MAX_PHONEMES`, each ending with a sentence if it can, else a clause, else a word.
fn split(words: &[String]) -> Vec<String> {
    let mut parts = Vec::new();
    let mut rest = words;
    while !rest.is_empty() {
        let mut length = 0;
        let fits = |word: &&String| {
            let ends_at = length + word.trim_end().chars().count();
            length += word.chars().count();
            ends_at <= MAX_PHONEMES
        };
        let fitting = rest.iter().take_while(fits).count();
        let last = |marks: &str| {
            let is_mark = |word: &String| word.trim_end().chars().count() == 1 && marks.contains(word.trim_end());
            rest[..fitting].iter().rposition(is_mark).map(|at| at + 1)
        };
        let end = if fitting == rest.len() {
            fitting
        } else {
            last("!.?…").or_else(|| last(":;")).or_else(|| last(",—")).unwrap_or(fitting)
        };
        if end == 0 {
            // One word longer than a part, so there is no better place than the limit.
            let word: Vec<char> = rest[0].chars().collect();
            parts.extend(word.chunks(MAX_PHONEMES).map(|part| part.iter().collect::<String>()));
            rest = &rest[1..];
        } else {
            parts.push(rest[..end].concat());
            rest = &rest[end..];
        }
    }
    parts.into_iter().map(|part| part.trim().to_string()).filter(|part| !part.is_empty()).collect()
}

/// Pronounces words that are not in the dictionary: with espeak-ng when it is installed, else letter by letter.
struct UnknownWords;

impl Fallback for UnknownWords {
    fn phonemize(&self, word: &str) -> Result<String, FallbackError> {
        Ok(espeak(word).unwrap_or_else(|| spell(word)))
    }
}

fn espeak(word: &str) -> Option<String> {
    let mut command = Command::new("espeak-ng");
    command.args(["-q", "--ipa", "--tie=^", "-v", "en-us", "--", word]);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
    }
    let output = command.output().ok().filter(|output| output.status.success())?;
    let ipa = String::from_utf8_lossy(&output.stdout).split_whitespace().collect::<Vec<_>>().join(" ");
    (!ipa.is_empty()).then(|| from_espeak(&ipa))
}

fn from_espeak(ipa: &str) -> String {
    let mut phonemes = ipa.to_string();
    for (espeak, kokoro) in FROM_ESPEAK {
        phonemes = phonemes.replace(espeak, kokoro);
    }
    // The mark under a consonant that is a syllable of its own becomes a weak vowel before it.
    let mut syllabic = String::new();
    for c in phonemes.chars() {
        match (c, syllabic.pop()) {
            ('\u{329}', Some(consonant)) if !consonant.is_whitespace() => syllabic.extend(['ᵊ', consonant]),
            ('\u{329}', previous) => syllabic.extend(previous),
            (c, previous) => syllabic.extend(previous.into_iter().chain([c])),
        }
    }
    for (espeak, kokoro) in [
        ("o^ʊ", "O"),
        ("ɜːɹ", "ɜɹ"),
        ("ɜː", "ɜɹ"),
        ("ɪə", "iə"),
        ("ː", ""),
        ("o", "ɔ"),
        ("ɾ", "T"),
        ("ʔ", "t"),
        ("^", ""),
    ] {
        syllabic = syllabic.replace(espeak, kokoro);
    }
    syllabic
}

/// Names each letter and digit, with the main stress on the last one as in "USB".
fn spell(word: &str) -> String {
    // The assistant has to say its own name.
    if word.eq_ignore_ascii_case("knik") {
        return "nˈɪk".to_string();
    }
    let name = |c: char| NAMES.iter().find(|(known, _)| *known == c.to_ascii_uppercase()).map(|(_, name)| *name);
    let names = word.chars().filter_map(name).collect::<String>().replace('ˈ', "ˌ");
    match names.rsplit_once('ˌ') {
        Some((before, last)) => format!("{before}ˈ{last}"),
        None => names,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_inclusive(' ').map(str::to_string).collect()
    }

    #[test]
    fn long_text_is_split_after_sentences_then_clauses_then_words() {
        assert_eq!(split(&words("wˈʌn tˈu .")), ["wˈʌn tˈu ."]);
        assert!(split(&words(" ")).is_empty());

        let long = "aaaa ".repeat(60);
        assert_eq!(split(&words(&format!("{long}. {long}"))), [format!("{long}."), long.trim().to_string()]);
        assert_eq!(split(&words(&format!("{long}, {long}"))), [format!("{long},"), long.trim().to_string()]);
        // 102 words of 5 are 510 with the last space, which is not spoken.
        let parts = split(&words(&"aaaa ".repeat(150)));
        assert_eq!(parts, ["aaaa ".repeat(102).trim(), "aaaa ".repeat(48).trim()]);
        let parts = split(&words(&format!("b {} c", "a".repeat(600))));
        assert_eq!(parts, ["b".to_string(), "a".repeat(510), "a".repeat(90), "c".to_string()]);
    }

    #[test]
    fn espeak_output_becomes_kokoro_phonemes() {
        assert_eq!(from_espeak("kˌuːbɚnˈɛɾiːz"), "kˌubəɹnˈɛTiz");
        assert_eq!(from_espeak("ɡˈɪthʌb nˈe^ɪm"), "ɡˈɪthʌb nˈAm");
        assert_eq!(from_espeak("bˈʌtn\u{329} ɡˈo^ʊ bˈɜːd t^ʃ"), "bˈʌtᵊn ɡˈO bˈɜɹd ʧ");
    }

    #[test]
    fn every_phoneme_of_a_sentence_has_a_token() {
        let phonemizer = Phonemizer::new();
        let parts = phonemizer.phonemize("Hello, world! It costs $5 at 10:30.").unwrap();
        assert_eq!(parts.len(), 1);
        assert!(parts[0].starts_with("həlˈO, wˈɜɹld!"), "{parts:?}");
        assert_eq!(token_ids(&parts[0]).len(), parts[0].chars().count(), "{parts:?}");
        assert_eq!(spell("gpt-4"), "ʤˌipˌitˌifˈɔɹ");
        assert_eq!(spell("Knik"), "nˈɪk");
        assert_eq!(token_ids(&spell("xyz9")).len(), spell("xyz9").chars().count());
    }
}
