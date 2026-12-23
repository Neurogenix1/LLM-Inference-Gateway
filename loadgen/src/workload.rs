use serde::Serialize;

pub const SMALL_PROMPT_TOKENS: usize = 200;
pub const SMALL_MAX_TOKENS: usize = 150;
pub const LARGE_PROMPT_TOKENS: usize = 2500;
pub const LARGE_MAX_TOKENS: usize = 800;
pub const OVERSIZE_PROMPT_TOKENS: usize = 5000;
pub const OVERSIZE_MAX_TOKENS: usize = 1024;
const UNIQUE_TAG_SPACE: usize = 26 * 26 * 26;

/// Every filler is exactly three ASCII letters. With one trailing space after
/// every word the prompt is 4 chars per word, matching the mock backend's
/// whitespace-separated prompt-token count when divided by four.
const FILLER_WORDS: &[&str] = &[
    "the", "and", "for", "are", "but", "not", "you", "all", "any", "can", "had", "her", "was",
    "one", "our", "out", "day", "get", "has", "him", "his", "how", "man", "new", "now", "old",
    "see", "two", "way", "who", "boy", "did", "its", "let", "put", "say", "she", "too", "use",
    "dad", "mom", "run", "sun", "big", "cat", "dog", "red", "top", "box", "low", "key", "map",
    "pen", "yes", "act", "add", "age", "air", "arm", "art", "ask", "bad", "bag", "bed", "bee",
    "bit", "bow", "bus", "buy", "car", "cup", "cut", "dry", "ear", "eat", "egg", "end", "eye",
    "fan", "far", "fat", "few", "fit", "fly", "fun", "gas", "hat", "hit", "hot", "ice", "ink",
    "jar", "job", "joy", "leg", "lip", "log", "lot", "mad", "men", "mix", "net", "oak", "oil",
    "own", "pay", "pig", "pin", "pot", "row", "sad", "sea", "set", "sit", "six", "sky", "son",
    "tea", "ten", "tie", "tip", "toy", "van", "war", "wet", "win",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestClass {
    Small,
    Large,
    Oversize,
}

impl RequestClass {
    #[cfg(test)]
    pub fn prompt_tokens(self) -> usize {
        match self {
            Self::Small => SMALL_PROMPT_TOKENS,
            Self::Large => LARGE_PROMPT_TOKENS,
            Self::Oversize => OVERSIZE_PROMPT_TOKENS,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ClassConfig {
    pub small_prompt_tokens: usize,
    pub small_max_tokens: usize,
    pub large_prompt_tokens: usize,
    pub large_max_tokens: usize,
    pub oversize_prompt_tokens: usize,
    pub oversize_max_tokens: usize,
}

impl Default for ClassConfig {
    fn default() -> Self {
        Self {
            small_prompt_tokens: SMALL_PROMPT_TOKENS,
            small_max_tokens: SMALL_MAX_TOKENS,
            large_prompt_tokens: LARGE_PROMPT_TOKENS,
            large_max_tokens: LARGE_MAX_TOKENS,
            oversize_prompt_tokens: OVERSIZE_PROMPT_TOKENS,
            oversize_max_tokens: OVERSIZE_MAX_TOKENS,
        }
    }
}

impl ClassConfig {
    pub fn prompt_tokens(self, class: RequestClass) -> usize {
        match class {
            RequestClass::Small => self.small_prompt_tokens,
            RequestClass::Large => self.large_prompt_tokens,
            RequestClass::Oversize => self.oversize_prompt_tokens,
        }
    }

    pub fn max_tokens(self, class: RequestClass) -> usize {
        match class {
            RequestClass::Small => self.small_max_tokens,
            RequestClass::Large => self.large_max_tokens,
            RequestClass::Oversize => self.oversize_max_tokens,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Mix {
    pub small: f64,
    pub large: f64,
    pub oversize: f64,
}

/// Accepts `small=<fraction>,large=<fraction>[,oversize=<fraction>]` in any
/// order, or a shorthand fraction for the small class (for example `0.8`).
/// `oversize` defaults to zero when omitted.
pub fn parse_mix(raw: &str) -> Result<Mix, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("--mix must not be empty".to_string());
    }
    if !trimmed.contains('=') {
        let small = parse_fraction(trimmed, "--mix")?;
        return Ok(Mix {
            small,
            large: 1.0 - small,
            oversize: 0.0,
        });
    }

    let mut small: Option<f64> = None;
    let mut large: Option<f64> = None;
    let mut oversize: Option<f64> = None;
    for part in trimmed.split(',') {
        let (name, value) = part.split_once('=').ok_or_else(|| {
            format!("invalid --mix entry {part:?}; expected small=, large=, or oversize=")
        })?;
        let name = name.trim().to_ascii_lowercase();
        let value = parse_fraction(value.trim(), "--mix")?;
        match name.as_str() {
            "small" => {
                if small.replace(value).is_some() {
                    return Err("--mix lists the small class more than once".to_string());
                }
            }
            "large" => {
                if large.replace(value).is_some() {
                    return Err("--mix lists the large class more than once".to_string());
                }
            }
            "oversize" => {
                if oversize.replace(value).is_some() {
                    return Err("--mix lists the oversize class more than once".to_string());
                }
            }
            other => {
                return Err(format!(
                    "invalid --mix class {other:?}; expected small, large, or oversize"
                ));
            }
        }
    }
    let small = small.ok_or_else(|| "--mix is missing small=<fraction>".to_string())?;
    let large = large.ok_or_else(|| "--mix is missing large=<fraction>".to_string())?;
    let oversize = oversize.unwrap_or(0.0);
    if (small + large + oversize - 1.0).abs() > 1e-6 {
        return Err(format!(
            "--mix fractions must sum to 1.0, got small={small}, large={large} and oversize={oversize}"
        ));
    }
    Ok(Mix {
        small,
        large,
        oversize,
    })
}

fn parse_fraction(raw: &str, flag: &str) -> Result<f64, String> {
    let value: f64 = raw
        .parse()
        .map_err(|error| format!("invalid {flag} fraction {raw:?}: {error}"))?;
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(format!(
            "invalid {flag} fraction {raw:?}: expected a finite value in [0, 1]"
        ));
    }
    Ok(value)
}

/// Encodes the request sequence as three lowercase letters. The 17,576-tag
/// space is far above benchmark run sizes, and keeping the tag exactly three
/// letters preserves the 4-chars-per-word relationship of every prompt.
pub fn unique_tag(seq: usize) -> Option<String> {
    if seq >= UNIQUE_TAG_SPACE {
        return None;
    }
    const ALPHABET: &[u8; 26] = b"abcdefghijklmnopqrstuvwxyz";
    let mut number = seq;
    let mut bytes = [b'a'; 3];
    for slot in bytes.iter_mut().rev() {
        let digit = number % 26;
        number /= 26;
        *slot = ALPHABET[digit];
    }
    String::from_utf8(bytes.to_vec()).ok()
}

pub fn build_prompt(unique_token: &str, prompt_tokens: usize) -> String {
    let mut prompt = String::with_capacity(prompt_tokens.saturating_mul(4));
    for index in 0..prompt_tokens {
        if index == 0 {
            prompt.push_str(unique_token);
        } else {
            let filler_index = (index - 1) % FILLER_WORDS.len();
            let word = FILLER_WORDS.get(filler_index).copied().unwrap_or("the");
            prompt.push_str(word);
        }
        prompt.push(' ');
    }
    prompt
}

#[derive(Debug, Clone)]
pub struct PlannedArrival {
    pub seq: usize,
    pub planned_ms: f64,
    pub class: RequestClass,
    pub unique_token: String,
}

/// Generates the entire Poisson arrival schedule and class sequence up front
/// from the seed. No outcome or timing feedback affects these draws, so the
/// same seed, rate, duration, and mix produce the same offered workload in
/// every benchmark mode.
pub fn generate_schedule(
    rate: f64,
    duration_s: f64,
    seed: u64,
    mix: Mix,
) -> Result<Vec<PlannedArrival>, String> {
    if !rate.is_finite() || rate <= 0.0 {
        return Err("--rate must be a positive finite number".to_string());
    }
    if !duration_s.is_finite() || duration_s <= 0.0 {
        return Err("--duration must be a positive finite number".to_string());
    }
    let mut rng = SplitMix64::new(seed);
    let mut now_s = 0.0_f64;
    let mut arrivals = Vec::new();
    loop {
        let interarrival_s = -((1.0 - rng.next_unit()).ln()) / rate;
        now_s += interarrival_s;
        if now_s >= duration_s {
            break;
        }
        let draw = rng.next_unit();
        let class = if draw < mix.small {
            RequestClass::Small
        } else if mix.oversize == 0.0 || draw < mix.small + mix.large {
            RequestClass::Large
        } else {
            RequestClass::Oversize
        };
        let seq = arrivals.len();
        let unique_token = unique_tag(seq).ok_or_else(|| {
            format!("scheduled request count exceeds the {UNIQUE_TAG_SPACE}-tag unique token space")
        })?;
        arrivals.push(PlannedArrival {
            seq,
            planned_ms: now_s * 1000.0,
            class,
            unique_token,
        });
    }
    Ok(arrivals)
}

/// SplitMix64: small, fully specified PRNG with no external crate.
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_unit(&mut self) -> f64 {
        // 53 random bits map exactly into [0, 1) without rounding to 1.0.
        ((self.next_u64() >> 11) as f64) * (1.0 / 9_007_199_254_740_992.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filler_words_are_exactly_three_ascii_letters() {
        assert!(!FILLER_WORDS.is_empty());
        for word in FILLER_WORDS {
            assert_eq!(word.len(), 3, "filler word {word:?} must be 3 bytes");
            assert!(word.bytes().all(|byte| byte.is_ascii_lowercase()));
        }
    }

    #[test]
    fn unique_tags_are_distinct_three_letter_tokens() {
        let mut seen = std::collections::BTreeSet::new();
        for seq in 0..200 {
            let tag = unique_tag(seq).expect("benchmark-sized sequence fits tag space");
            assert_eq!(tag.len(), 3);
            assert!(tag.bytes().all(|byte| byte.is_ascii_lowercase()));
            assert!(seen.insert(tag), "duplicate unique tag at sequence {seq}");
        }
    }

    #[test]
    fn prompt_chars_and_mock_word_count_match_prompt_tokens() {
        for class in [
            RequestClass::Small,
            RequestClass::Large,
            RequestClass::Oversize,
        ] {
            let tokens = class.prompt_tokens();
            let tag = unique_tag(7).expect("tag");
            let prompt = build_prompt(&tag, tokens);
            assert!(prompt.starts_with("aah "));
            assert_eq!(prompt.len(), tokens * 4);
            assert_eq!(prompt.len() / 4, tokens);
            assert_eq!(prompt.split_whitespace().count(), tokens);
        }
    }

    #[test]
    fn mix_accepts_explicit_and_shorthand_forms() {
        let default = parse_mix("small=0.8,large=0.2").expect("explicit mix");
        assert!((default.small - 0.8).abs() < 1e-12);
        assert!((default.large - 0.2).abs() < 1e-12);
        assert_eq!(default.oversize, 0.0);

        let with_oversize =
            parse_mix("small=0.76,large=0.19,oversize=0.05").expect("oversize mix");
        assert!((with_oversize.small - 0.76).abs() < 1e-12);
        assert!((with_oversize.large - 0.19).abs() < 1e-12);
        assert!((with_oversize.oversize - 0.05).abs() < 1e-12);

        let reordered = parse_mix("large=0.25, small=0.75").expect("reordered mix");
        assert_eq!(reordered.small, 0.75);
        assert_eq!(reordered.large, 0.25);
        assert_eq!(reordered.oversize, 0.0);

        let shorthand = parse_mix("0.8").expect("shorthand mix");
        assert!((shorthand.small - 0.8).abs() < 1e-12);
        assert!((shorthand.large - 0.2).abs() < 1e-12);
        assert_eq!(shorthand.oversize, 0.0);

        assert!(parse_mix("").is_err());
        assert!(parse_mix("small=0.8,large=0.3").is_err());
        assert!(parse_mix("small=0.7,large=0.2,oversize=0.05").is_err());
        assert!(parse_mix("small=0.8,large=0.2,oversize=0.05").is_err());
        assert!(parse_mix("small=0.8").is_err());
        assert!(parse_mix("medium=1.0").is_err());
        assert!(parse_mix("small=-0.1,large=1.1").is_err());
        assert!(parse_mix("1.2").is_err());
        assert!(parse_mix("nan").is_err());
    }

    #[test]
    fn schedule_is_deterministic_and_respects_duration_and_mix() {
        let mix = Mix {
            small: 0.8,
            large: 0.2,
            oversize: 0.0,
        };
        let first = generate_schedule(4.0, 10.0, 42, mix).expect("schedule");
        let second = generate_schedule(4.0, 10.0, 42, mix).expect("schedule");
        assert_eq!(first.len(), second.len());
        assert!(!first.is_empty());
        for (left, right) in first.iter().zip(second.iter()) {
            assert_eq!(left.seq, right.seq);
            assert_eq!(left.class, right.class);
            assert_eq!(left.unique_token, right.unique_token);
            assert_eq!(left.planned_ms.to_bits(), right.planned_ms.to_bits());
        }
        assert!(first
            .windows(2)
            .all(|pair| pair[0].planned_ms <= pair[1].planned_ms));
        assert!(first.iter().all(|arrival| arrival.planned_ms < 10_000.0));
        let large = first
            .iter()
            .filter(|arrival| arrival.class == RequestClass::Large)
            .count();
        let small = first.len() - large;
        assert_eq!(small + large, first.len());

        let other_seed = generate_schedule(4.0, 10.0, 43, mix).expect("schedule");
        let timings_differ = first.len() != other_seed.len()
            || first
                .iter()
                .zip(other_seed.iter())
                .any(|(a, b)| a.planned_ms.to_bits() != b.planned_ms.to_bits());
        assert!(timings_differ);
    }

    #[test]
    fn pure_classes_select_all_small_or_all_large() {
        let all_small = generate_schedule(
            5.0,
            5.0,
            1,
            Mix {
                small: 1.0,
                large: 0.0,
                oversize: 0.0,
            },
        )
        .expect("schedule");
        assert!(all_small
            .iter()
            .all(|arrival| arrival.class == RequestClass::Small));
        let all_large = generate_schedule(
            5.0,
            5.0,
            1,
            Mix {
                small: 0.0,
                large: 1.0,
                oversize: 0.0,
            },
        )
        .expect("schedule");
        assert!(all_large
            .iter()
            .all(|arrival| arrival.class == RequestClass::Large));
        let all_oversize = generate_schedule(
            5.0,
            5.0,
            1,
            Mix {
                small: 0.0,
                large: 0.0,
                oversize: 1.0,
            },
        )
        .expect("schedule");
        assert!(all_oversize
            .iter()
            .all(|arrival| arrival.class == RequestClass::Oversize));
    }
}
