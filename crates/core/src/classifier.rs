//! F09 local classifier — classification engine (pure Rust, offline).
//!
//! A classical TF-IDF centroid/kNN classifier over the reader's confirmed
//! evidence (clip labels + capped feed topics). NO model runtime, NO network
//! capability (research.md R1, constitution Principle II). Predictions are
//! suggestions only and NEVER supply their own training labels (FR-002).
//!
//! Pinned numbers (research.md R4/R6 — named constants, not magic numbers; a
//! lane MUST NOT change them without a spec amendment):
//! - MIN_LABELS: a category is eligible only with >= 3 confirmed clip labels.
//! - MIN_SHARED_TOKENS: the clip must share >= 2 content tokens with the
//!   category profile.
//! - FEED_CAP_RATIO: no single feed contributes more than 30% of a category's
//!   evidence weight.
//! - AMBIGUITY_GAP: if the top-2 category scores differ by < 0.05, abstain.
//! - LATENCY_BUDGET_MS: soft gate, < 250 ms p95 single-clip suggestion.

use std::collections::{BTreeMap, HashMap};

use uuid::Uuid;

use crate::classifier_store::{ActiveModel, ClassifierStore, TrainingSourceKind};
use crate::error::Result;

/// Minimum confirmed clip labels for a category to be eligible (research.md R4).
pub const MIN_LABELS: i64 = 3;
/// Minimum shared content tokens between clip and category profile (R4).
pub const MIN_SHARED_TOKENS: usize = 2;
/// Maximum share of a category's evidence weight from a single feed (R4).
pub const FEED_CAP_RATIO: f64 = 0.30;
/// Top-2 score gap below which the system abstains as ambiguous (R4).
pub const AMBIGUITY_GAP: f64 = 0.05;
/// Soft latency budget for a single-clip suggestion, milliseconds (R6).
pub const LATENCY_BUDGET_MS: u128 = 250;

/// Why a suggestion abstained (classifier-suggestion.json `reason` enum).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbstainReason {
    InsufficientEvidence,
    Ambiguous,
}

/// A proposed category for an unclassified clip (never auto-confirmed).
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub clip_path: String,
    pub abstain: bool,
    pub reason: Option<AbstainReason>,
    pub category: Option<SuggestedCategory>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SuggestedCategory {
    pub category_id: Uuid,
    pub score: f64,
    pub clip_label_count: i64,
    pub feed_topic_count: i64,
}

impl Suggestion {
    fn abstain(clip_path: &str, reason: AbstainReason) -> Self {
        Self {
            clip_path: clip_path.to_string(),
            abstain: true,
            reason: Some(reason),
            category: None,
        }
    }
    fn suggest(clip_path: &str, cat: SuggestedCategory) -> Self {
        Self {
            clip_path: clip_path.to_string(),
            abstain: false,
            reason: None,
            category: Some(cat),
        }
    }
}

// ---------------------------------------------------------------------------
// Tokenization / normalization (research.md R2: English + Arabic)
// ---------------------------------------------------------------------------

/// Stopwords removed before scoring (small pinned English + Arabic sets).
const EN_STOPWORDS: &[&str] = &[
    "the", "a", "an", "and", "or", "of", "to", "in", "is", "are", "for", "on",
    "with", "at", "by", "from", "as", "it", "be", "this", "that",
];
const AR_STOPWORDS: &[&str] = &[
    "في", "من", "على", "الى", "عن", "مع", "هذا", "هذه", "التي", "الذي",
    "هو", "هي", "ما", "لا", "ان", "كان",
];

/// Normalize Arabic: strip diacritics (tashkeel), normalize alef forms to a
/// bare alef, ta marbuta to ha, and hamza-carrying alefs to bare alef.
fn normalize_arabic(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    for ch in word.chars() {
        match ch {
            // tashkeel / diacritics
            '\u{064B}'..='\u{065F}' | '\u{0670}' | '\u{0640}' => continue,
            // alef variants -> bare alef
            '\u{0622}' | '\u{0623}' | '\u{0625}' | '\u{0671}' => out.push('\u{0627}'),
            // ta marbuta -> ha
            '\u{0629}' => out.push('\u{0647}'),
            // waw/ya hamza variants -> bare forms
            '\u{0624}' => out.push('\u{0648}'),
            '\u{0626}' => out.push('\u{064A}'),
            _ => out.push(ch),
        }
    }
    out
}

fn arabic_letter(ch: char) -> bool {
    matches!(ch, '\u{0621}'..='\u{063A}' | '\u{0641}'..='\u{064A}' | '\u{0671}')
}

fn combining_mark(ch: char) -> bool {
    matches!(ch, '\u{0300}'..='\u{036f}' | '\u{064B}'..='\u{065F}' | '\u{0670}' | '\u{0640}')
}

/// Content tokens and conservative English/Arabic eligibility (R2).
pub fn tokenize(text: &str) -> (Vec<String>, bool) {
    let words: Vec<String> = text
        .split(|ch: char| !ch.is_alphanumeric() && !combining_mark(ch))
        .filter(|word| !word.is_empty())
        .map(|word| normalize_arabic(&word.to_lowercase()))
        .filter(|word| !word.is_empty())
        .collect();
    // Identify scripts on the original letters so normalization cannot hide
    // non-Arabic characters. Mixed-script and unknown-script text abstains.
    let mut letters = text.chars().filter(|ch| ch.is_alphabetic() && !combining_mark(*ch)).peekable();
    let first = letters.peek().copied();
    let supported = if first.is_some_and(|ch| ch.is_ascii_alphabetic()) && letters.all(|ch| ch.is_ascii_alphabetic()) {
        const FOREIGN: &[&str] = &[
            "avec", "ce", "cette", "dans", "des", "du", "est", "et", "explique", "les", "pour", "sur", "une",
            "con", "del", "los", "para", "por", "que", "una", "und", "der", "die", "das",
        ];
        const CUES: &[&str] = &[
            "a", "about", "and", "for", "from", "how", "in", "into", "of", "on", "that", "the",
            "this", "to", "using", "with",
        ];
        let first_cue = words.iter().find(|word| CUES.contains(&word.as_str()));
        !text.chars().any(|ch| matches!(ch, '\u{0300}'..='\u{036f}'))
            && !words.iter().any(|word| FOREIGN.contains(&word.as_str()))
            && first_cue.is_some_and(|first| {
                words.iter().any(|word| word != first && (CUES.contains(&word.as_str()) ||
                    (word.len() >= 6 && ["ing", "ship", "ness", "ments", "work", "th"].iter().any(|suffix| word.ends_with(suffix)))))
            })
    } else if first.is_some_and(arabic_letter) && letters.all(arabic_letter) {
        const FOREIGN: &[&str] = &["است", "از", "در", "مورد", "صحبت", "شود", "براي", "را", "سے", "اور", "ايك"];
        let cue = |word: &str| AR_STOPWORDS.contains(&word) || matches!(word, "كيف" | "لماذا" | "متي");
        let article = |word: &str| word.starts_with("ال") || word.starts_with("وال") || word.starts_with("لل");
        let first_cue = words.iter().find(|word| cue(word));
        let first_article = words.iter().find(|word| article(word));
        !words.iter().any(|word| FOREIGN.contains(&word.as_str()))
            && (first_cue.is_some_and(|first| words.iter().any(|word| word != first && (cue(word) || article(word))))
                || (first_article.is_some_and(|first| words.iter().any(|word| word != first && article(word)))
                    && (text.contains('ة') || words.iter().any(|word| word.starts_with("وال") || word.starts_with("لل")))))
    } else {
        false
    };
    let tokens = words.into_iter()
        .filter(|word| word.chars().count() >= 2
            && !EN_STOPWORDS.contains(&word.as_str())
            && !AR_STOPWORDS.contains(&word.as_str()))
        .collect();
    (tokens, supported)
}

// ---------------------------------------------------------------------------
// TF-IDF centroid profile + scorer (research.md R1)
// ---------------------------------------------------------------------------

type Vector = BTreeMap<String, f64>;

struct Document {
    kind: TrainingSourceKind,
    source: String,
    tf: Vector,
    weight: f64,
}

fn term_frequency(tokens: &[String]) -> Vector {
    let mut terms = Vector::new();
    for token in tokens {
        *terms.entry(token.clone()).or_default() += 1.0 / tokens.len() as f64;
    }
    terms
}

#[derive(Default)]
struct DocumentFrequencies {
    documents: usize,
    terms: BTreeMap<String, usize>,
}

impl DocumentFrequencies {
    fn observe(&mut self, document: &Document) {
        if document.kind == TrainingSourceKind::ClipLabel && !document.tf.is_empty() {
            self.documents += 1;
            for token in document.tf.keys() {
                *self.terms.entry(token.clone()).or_default() += 1;
            }
        }
    }

    fn idf(&self, token: &str) -> f64 {
        let df = self.terms.get(token).copied().unwrap_or(0);
        ((1.0 + self.documents as f64) / (1.0 + df as f64)).ln() + 1.0
    }

    fn weight(&self, tf: &Vector) -> Vector {
        tf.iter().map(|(token, tf)| (token.clone(), tf * self.idf(token))).collect()
    }
}

fn accumulate(total: &mut Vector, terms: &Vector, scale: f64) {
    for (token, weight) in terms {
        *total.entry(token.clone()).or_default() += weight * scale;
    }
}

/// Solve the final total with a partition into capped and uncapped feeds.
fn feed_cap(clip_mass: f64, mut feeds: Vec<f64>) -> f64 {
    feeds.sort_by(|a, b| b.total_cmp(a));
    let mut uncapped_sum: f64 = feeds.iter().sum();
    for capped in 0..=feeds.len() {
        let denominator = 1.0 - FEED_CAP_RATIO * capped as f64;
        if denominator <= 0.0 {
            break;
        }
        let cap = FEED_CAP_RATIO * (clip_mass + uncapped_sum) / denominator;
        // Allow only rounding at the partition boundary.
        let tolerance = 1e-12 * cap.max(1.0);
        let capped_fit = capped == 0 || feeds[capped - 1] + tolerance >= cap;
        let uncapped_fit = capped == feeds.len() || feeds[capped] <= cap + tolerance;
        if capped_fit && uncapped_fit {
            return cap;
        }
        uncapped_sum -= feeds[capped];
    }
    unreachable!("positive clip mass ensures a consistent feed cap partition")
}

fn build_profile(documents: &[Document]) -> Option<(Vector, i64)> {
    let mut profile = Vector::new();
    let mut clip_mass = 0.0;
    let mut feeds: BTreeMap<&str, (Vector, f64)> = BTreeMap::new();
    for document in documents {
        if document.tf.is_empty() {
            continue;
        }
        match document.kind {
            TrainingSourceKind::ClipLabel => {
                clip_mass += document.weight;
                accumulate(&mut profile, &document.tf, document.weight);
            }
            TrainingSourceKind::FeedTopic => {
                let (vector, mass) = feeds.entry(&document.source).or_default();
                *mass += document.weight;
                accumulate(vector, &document.tf, document.weight);
            }
        }
    }
    if clip_mass <= 0.0 {
        return None;
    }
    let cap = feed_cap(clip_mass, feeds.values().map(|(_, raw)| *raw).collect());
    for (vector, raw) in feeds.values() {
        accumulate(&mut profile, vector, raw.min(cap) / raw);
    }
    Some((profile, feeds.len() as i64))
}

fn similarity(query: &Vector, profile: &Vector) -> (f64, usize) {
    let mut shared = 0;
    let mut dot = 0.0;
    for (token, query_weight) in query {
        if let Some(model_weight) = profile.get(token) {
            shared += 1;
            dot += query_weight * model_weight;
        }
    }
    let norm = |vector: &Vector| vector.values().map(|v| v * v).sum::<f64>().sqrt();
    let norms = norm(query) * norm(profile);
    (if norms > 0.0 { dot / norms } else { 0.0 }, shared)
}

fn knn_best(query: &Vector, documents: &[Document], frequencies: &DocumentFrequencies) -> f64 {
    documents.iter().filter(|document| document.kind == TrainingSourceKind::ClipLabel)
        .map(|document| similarity(query, &frequencies.weight(&document.tf)))
        .filter(|(_, shared)| *shared >= MIN_SHARED_TOKENS)
        .map(|(score, _)| score)
        .fold(0.0, f64::max)
}

fn rank(clip_path: &str, mut scored: Vec<SuggestedCategory>) -> Suggestion {
    scored.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut scored = scored.into_iter();
    let Some(mut top) = scored.next().filter(|top| top.score > 0.0) else {
        return Suggestion::abstain(clip_path, AbstainReason::InsufficientEvidence);
    };
    if scored.next().is_some_and(|second| top.score - second.score < AMBIGUITY_GAP) {
        return Suggestion::abstain(clip_path, AbstainReason::Ambiguous);
    }
    top.score = top.score.clamp(0.0, 1.0);
    Suggestion::suggest(clip_path, top)
}

// ---------------------------------------------------------------------------
// Tuned variant (RS-9 / F20): classical tuning of the v1 engine.
//
// The tuning surface is exactly two levers (research R1): stopword / token-length
// tuning and a Naive Bayes fallback scorer. The ambiguity gap, minimum labels,
// minimum shared tokens, feed cap, and latency budget stay pinned for both
// models (analyze A1).
// ---------------------------------------------------------------------------

/// Tuned stopword set: the v1 English set plus common connective / discourse
/// words that carry no topic signal. The Arabic set is unchanged (the F09
/// normalization rules already handle it).
const TUNED_EN_STOPWORDS: &[&str] = &[
    "the", "a", "an", "and", "or", "of", "to", "in", "is", "are", "for", "on",
    "with", "at", "by", "from", "as", "it", "be", "this", "that", "but", "if",
    "then", "else", "when", "while", "also", "just", "very", "really", "can",
    "could", "will", "would", "should", "may", "might", "do", "does", "did",
    "have", "has", "had", "not", "no", "yes", "so", "about", "into", "over",
    "under", "between", "through", "during", "before", "after", "any", "all",
    "some", "many", "much", "more", "most", "other", "their", "there", "here",
    "which", "who", "what", "where", "why", "how", "when",
];

/// Tuned minimum token length (v1 pins ≥ 2; the candidate requires ≥ 3 so
/// short generic tokens do not dominate the profile).
const TUNED_MIN_TOKEN_LEN: usize = 3;

/// Tokenize for the tuned variant: same script detection as v1, but the
/// tuned stopword set and the tuned minimum length.
fn tokenize_tuned(text: &str) -> (Vec<String>, bool) {
    let (tokens, supported) = tokenize(text);
    if !supported {
        return (Vec::new(), false);
    }
    let tokens = tokens
        .into_iter()
        .filter(|word| word.chars().count() >= TUNED_MIN_TOKEN_LEN
            && !TUNED_EN_STOPWORDS.contains(&word.as_str())
            && !AR_STOPWORDS.contains(&word.as_str()))
        .collect();
    (tokens, supported)
}

/// Naive Bayes scorer (the F09 R1 fallback): per-category log-likelihood of
/// the query tokens under the category's clip-label token distribution, with
/// Laplace smoothing. Returns 0 when the category has no clip-label evidence.
fn naive_bayes_score(query: &Vector, documents: &[Document], _frequencies: &DocumentFrequencies) -> f64 {
    let clip_docs: Vec<&Document> = documents
        .iter()
        .filter(|document| document.kind == TrainingSourceKind::ClipLabel)
        .collect();
    if clip_docs.is_empty() {
        return 0.0;
    }
    // Vocabulary: every token seen in this category's clip labels.
    let mut vocab: Vec<&str> = clip_docs
        .iter()
        .flat_map(|document| document.tf.keys().map(|token| token.as_str()))
        .collect();
    vocab.sort_unstable();
    vocab.dedup();
    let vocab_len = vocab.len() as f64;
    if vocab_len == 0.0 {
        return 0.0;
    }
    let mut counts: HashMap<String, f64> = HashMap::new();
    let mut total = 0.0;
    for document in &clip_docs {
        for (token, weight) in &document.tf {
            *counts.entry(token.clone()).or_default() += weight * document.weight;
            total += weight * document.weight;
        }
    }
    let mut log_likelihood = 0.0;
    for (token, query_weight) in query {
        // P(token | category) with Laplace smoothing over the category vocab.
        let count = counts.get(token).copied().unwrap_or(0.0);
        let prob = (count + 1.0) / (total + vocab_len + 1.0);
        log_likelihood += query_weight * prob.ln();
    }
    // Normalise into a (0, 1] score by shifting against the uniform prior.
    let uniform = (-(vocab_len).ln()) * query.values().sum::<f64>();
    (log_likelihood - uniform).exp().clamp(0.0, 1.0)
}

/// Score the verified corpus without writing evidence (the F09 v1 engine).
pub fn classify_clip(store: &ClassifierStore, clip_path: &str, clip_text: &str) -> Result<Suggestion> {
    classify_clip_with_model(store, ActiveModel::V1, clip_path, clip_text)
}

/// Score the verified corpus with the given active model (RS-9 / F20).
///
/// `V1` is the pinned F09 engine (centroid + kNN max). `TunedV2` is the
/// classical tuning: tuned stopwords/minimum token length + the centroid
/// score combined with the Naive Bayes fallback scorer. The pinned constants
/// (`MIN_LABELS`, `MIN_SHARED_TOKENS`, `FEED_CAP_RATIO`, `AMBIGUITY_GAP`,
/// `LATENCY_BUDGET_MS`) are identical for both models (analyze A1).
pub fn classify_clip_with_model(
    store: &ClassifierStore,
    model: ActiveModel,
    clip_path: &str,
    clip_text: &str,
) -> Result<Suggestion> {
    let tuned = model == ActiveModel::TunedV2;
    let (tokens, supported) = if tuned {
        tokenize_tuned(clip_text)
    } else {
        tokenize(clip_text)
    };
    if !supported || tokens.is_empty() {
        return Ok(Suggestion::abstain(clip_path, AbstainReason::InsufficientEvidence));
    }
    let tokenize_for = |text: &str| -> Vec<String> {
        if tuned {
            tokenize_tuned(text).0
        } else {
            tokenize(text).0
        }
    };
    let mut frequencies = DocumentFrequencies::default();
    let corpus = store.list_categories()?.into_iter().map(|category| {
        let documents = store.training_records_for(category.id)?.into_iter().map(|(kind, source, snapshot, weight)| {
            let tf = term_frequency(&tokenize_for(&snapshot));
            let document = Document { kind, source, tf, weight };
            frequencies.observe(&document);
            document
        }).collect::<Vec<_>>();
        Ok((category.id, documents))
    }).collect::<Result<Vec<_>>>()?;
    let query = frequencies.weight(&term_frequency(&tokens));
    let mut scored = Vec::new();
    for (category_id, documents) in corpus {
        let clip_label_count = store.clip_label_count(category_id)?;
        if clip_label_count < MIN_LABELS {
            continue;
        }
        let Some((profile, feed_topic_count)) = build_profile(&documents) else { continue };
        let (centroid_score, shared) = similarity(&query, &frequencies.weight(&profile));
        if shared >= MIN_SHARED_TOKENS {
            let score = if tuned {
                // Tuned variant: centroid + kNN max, boosted by the Naive
                // Bayes fallback scorer when the query shares tokens with the
                // category (the F09 R1 fallback, now measured).
                let mut best = if shared < query.len() {
                    centroid_score.max(knn_best(&query, &documents, &frequencies))
                } else {
                    centroid_score
                };
                best = best.max(naive_bayes_score(&query, &documents, &frequencies));
                best
            } else if shared < query.len() {
                centroid_score.max(knn_best(&query, &documents, &frequencies))
            } else {
                centroid_score
            };
            scored.push(SuggestedCategory { category_id, score, clip_label_count, feed_topic_count });
        }
    }
    Ok(rank(clip_path, scored))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifier_m6_rank_abstains_only_below_the_pinned_margin() {
        for (gap, abstains) in [(0.0, true), (0.049999, true), (0.05, false), (0.050001, false)] {
            // Subtracting a fixed nonzero score from its padded value can shift
            // the exact threshold by one floating-point ULP.
            let leader = Uuid::new_v4();
            let category = |category_id, score| SuggestedCategory {
                category_id, score, clip_label_count: 3, feed_topic_count: 0,
            };
            let (top, second) = if gap == 0.0 { (1.0, 1.0) } else { (gap, 0.0) };
            let result = rank("clip", vec![category(leader, top), category(Uuid::new_v4(), second)]);
            assert_eq!(result.abstain, abstains, "strict margin at {gap}");
            if !abstains {
                assert_eq!(result.category.unwrap().category_id, leader);
            }
        }
    }
}
