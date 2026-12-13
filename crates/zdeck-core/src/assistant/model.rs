//! Deterministic local text classification and intent retrieval engine.
//!
//! Combines a Multinomial Naive Bayes log-likelihood-ratio classifier (with an
//! explicit calibrated background/null class for open-set abstention) and a
//! sublinear TF-IDF cosine retrieval model (class centroids plus exemplar
//! nearest-neighbor similarity).
//!
//! Everything trains purely in memory from static training utterances using
//! `BTreeMap` indices so ordering and scores are 100% deterministic across
//! runs and platforms.

use std::collections::BTreeMap;

use super::text::FeatureBag;

/// Inverted posting list mapping dense feature ID to `(index, weight)` pairs.
type Postings = Vec<Vec<(usize, f64)>>;

/// Trained Multinomial Naive Bayes parameter bundle:
/// `(bg_log_prob, unseen_log_prob, mnb_postings)`.
type MnbParams = (Vec<f64>, Vec<f64>, Postings);

/// Trained TF-IDF retrieval parameter bundle:
/// `(centroid_postings, exemplar_class, exemplar_postings)`.
type RetrievalParams = (Postings, Vec<usize>, Postings);

/// One labeled intent class and its training utterances.
#[derive(Debug, Clone, Copy)]
pub struct TrainingClass {
    /// Stable intent identifier (used for deterministic tie-breaking).
    pub id: &'static str,
    /// Representative training utterances for this class.
    pub examples: &'static [&'static str],
}

/// Hyperparameters and abstention thresholds for a [`TrainedModel`].
#[derive(Debug, Clone, Copy)]
pub struct ModelConfig {
    /// Laplace/Dirichlet smoothing parameter `alpha` for Multinomial Naive Bayes.
    pub smoothing_alpha: f64,
    /// Feature weight applied to stemmed unigrams.
    pub unigram_weight: f64,
    /// Feature weight applied to adjacent unigram bigrams.
    pub bigram_weight: f64,
    /// Feature weight applied to character 4-grams.
    pub char_ngram_weight: f64,
    /// Softmax temperature scaling MNB log-likelihood ratios.
    pub temperature: f64,
    /// Logit of the calibrated background/null class before temperature scaling.
    pub null_bias: f64,
    /// Weight given to out-of-vocabulary content words in the query L2 norm.
    /// Higher values sharpen rejection of off-topic prose; lower values
    /// tolerate custom identifiers in noisy error logs.
    pub oov_norm_weight: f64,
    /// Minimum combined confidence score required to return a class.
    pub min_score: f64,
    /// Minimum blended TF-IDF cosine similarity required to return a class.
    pub min_cosine: f64,
    /// Minimum positive MNB log-likelihood ratio over the corpus background.
    pub min_llr: f64,
    /// Minimum exact matched unigrams required to accept a prediction.
    pub min_matched_unigrams: usize,
    /// Minimum fraction of query content tokens present in the unigram vocab.
    pub min_vocab_coverage: f64,
    /// Relative score floor for secondary intents compared to the top intent.
    pub secondary_ratio: f64,
    /// Maximum number of ranked intents returned per query.
    pub max_intents: usize,
}

/// One ranked intent prediction from [`TrainedModel::predict`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prediction {
    /// Zero-based index into the original `TrainingClass` slice.
    pub class_index: usize,
    /// Blended calibrated confidence score in `[0.0, 1.0]`.
    pub score: f64,
    /// Calibrated MNB posterior probability in `[0.0, 1.0]`.
    pub posterior: f64,
    /// Blended centroid + exemplar TF-IDF cosine similarity in `[0.0, 1.0]`.
    pub cosine: f64,
}

/// Dense feature key prefix distinguishing unigrams, bigrams, and char n-grams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FeatureKind {
    Unigram,
    Bigram,
    CharNgram,
}

impl FeatureKind {
    const fn prefix(self) -> &'static str {
        match self {
            Self::Unigram => "u:",
            Self::Bigram => "b:",
            Self::CharNgram => "c:",
        }
    }

    const fn weight(self, config: &ModelConfig) -> f64 {
        match self {
            Self::Unigram => config.unigram_weight,
            Self::Bigram => config.bigram_weight,
            Self::CharNgram => config.char_ngram_weight,
        }
    }
}

/// Trained hybrid Multinomial Naive Bayes + TF-IDF intent retrieval model.
#[derive(Debug)]
pub struct TrainedModel {
    config: ModelConfig,
    class_count: usize,
    /// Stable IDs for deterministic tie-breaking.
    class_ids: Vec<&'static str>,
    /// Deterministic vocabulary mapping prefixed feature strings to dense IDs.
    vocab: BTreeMap<String, usize>,
    /// Unigram vocabulary entries (`token`, `feature_id`) used for bounded
    /// single-edit typo recovery on out-of-vocabulary query words.
    unigram_vocab: Vec<(String, usize)>,
    /// Inverse document frequency per vocabulary feature.
    idf: Vec<f64>,
    /// IDF weight assigned to unseen out-of-vocabulary unigrams.
    oov_unigram_idf: f64,
    /// Corpus-wide smoothed log-probability `ln P_bg(f)` per feature.
    bg_log_prob: Vec<f64>,
    /// Smoothed log-probability of an unseen feature for each class.
    unseen_log_prob: Vec<f64>,
    /// Inverted index for MNB: `feature_id -> [(class_index, boost)]`, where
    /// `boost = ln P(f | c) - unseen_log_prob[c]`.
    mnb_postings: Vec<Vec<(usize, f64)>>,
    /// Inverted index for normalized class TF-IDF centroids.
    centroid_postings: Vec<Vec<(usize, f64)>>,
    /// Class index that owns each training exemplar.
    exemplar_class: Vec<usize>,
    /// Inverted index for normalized training exemplar TF-IDF vectors.
    exemplar_postings: Vec<Vec<(usize, f64)>>,
}

impl TrainedModel {
    /// Trains a deterministic model from `classes` using `extractor` and `config`.
    #[must_use]
    pub fn train(
        classes: &[TrainingClass],
        extractor: fn(&str) -> FeatureBag,
        config: ModelConfig,
    ) -> Self {
        let class_count = classes.len();
        let class_ids: Vec<&'static str> = classes.iter().map(|c| c.id).collect();

        // Step 1: Extract features for every training example and build a
        // deterministic vocabulary.
        let mut vocab: BTreeMap<String, usize> = BTreeMap::new();
        let mut class_examples: Vec<Vec<Vec<(usize, f64)>>> = Vec::with_capacity(class_count);
        let mut class_df: Vec<usize> = Vec::new();

        for class in classes {
            let mut seen_in_class: BTreeMap<usize, bool> = BTreeMap::new();
            let mut encoded_examples = Vec::with_capacity(class.examples.len());

            for &utterance in class.examples {
                let bag = extractor(utterance);
                let counts = encode_bag_training(&bag, &config, &mut vocab, &mut class_df);
                for &(fid, _) in &counts {
                    let _ = seen_in_class.insert(fid, true);
                }
                encoded_examples.push(counts);
            }

            for fid in seen_in_class.keys() {
                if let Some(df) = class_df.get_mut(*fid) {
                    *df = df.saturating_add(1);
                }
            }
            class_examples.push(encoded_examples);
        }

        let vocab_size = vocab.len();
        let classes_f64 = usize_to_f64(class_count);

        // Step 2: Compute smoothed class-level IDF weights.
        let mut idf = Vec::with_capacity(vocab_size);
        for &df in &class_df {
            let weight = ((classes_f64 + 1.0) / (usize_to_f64(df) + 1.0)).ln() + 1.0;
            idf.push(weight);
        }
        let oov_unigram_idf = classes_f64.ln_1p() + 1.0;

        // Step 3: Train Multinomial Naive Bayes log-likelihood parameters and
        // corpus background language model.
        let (bg_log_prob, unseen_log_prob, mnb_postings) =
            train_mnb(&class_examples, vocab_size, config.smoothing_alpha);

        // Step 4: Build normalized TF-IDF class centroids and exemplar vectors.
        let (centroid_postings, exemplar_class, exemplar_postings) =
            train_retrieval(&class_examples, &idf, vocab_size);

        let unigram_vocab: Vec<(String, usize)> = vocab
            .iter()
            .filter_map(|(key, &fid)| {
                key.strip_prefix(FeatureKind::Unigram.prefix())
                    .map(|tok| (tok.to_owned(), fid))
            })
            .collect();

        Self {
            config,
            class_count,
            class_ids,
            vocab,
            unigram_vocab,
            idf,
            oov_unigram_idf,
            bg_log_prob,
            unseen_log_prob,
            mnb_postings,
            centroid_postings,
            exemplar_class,
            exemplar_postings,
        }
    }

    /// Predicts ranked intent matches for `bag`, returning an empty vector when
    /// the calibrated abstention gates reject all candidates.
    #[must_use]
    pub fn predict(&self, bag: &FeatureBag) -> Vec<Prediction> {
        if self.class_count == 0 || bag.is_empty() || bag.content_word_count == 0 {
            return Vec::new();
        }

        let (query_features, matched_unigrams, effective_matched, effective_oov) =
            self.encode_query(bag);
        if query_features.is_empty() || matched_unigrams < self.config.min_matched_unigrams {
            return Vec::new();
        }

        let vocab_coverage = effective_matched / usize_to_f64(bag.content_word_count);

        // Step 1: Score MNB log-likelihood ratios against the background model.
        let llr = self.score_mnb_llr(&query_features);
        let posteriors = self.calibrated_posteriors(&llr);

        // Step 2: Score blended TF-IDF cosine similarity (centroid + exemplar).
        let cosines = self.score_retrieval_cosine(&query_features, effective_oov);

        // Step 3: Combine signals and apply calibrated abstention criteria.
        let mut ranked: Vec<Prediction> = Vec::with_capacity(self.class_count);
        for class_idx in 0..self.class_count {
            let posterior = posteriors.get(class_idx).copied().unwrap_or(0.0);
            let cosine = cosines.get(class_idx).copied().unwrap_or(0.0);
            let class_llr = llr.get(class_idx).copied().unwrap_or(f64::NEG_INFINITY);
            let score = 0.50_f64.mul_add(posterior, 0.50 * cosine);

            // Allow a very strong cosine hit (for example an exact technical
            // signature inside a longer sentence) to pass even if coverage is
            // slightly below the nominal floor, while keeping weak coverage
            // strictly gated.
            let coverage_ok = vocab_coverage >= self.config.min_vocab_coverage
                || (cosine >= 0.45 && matched_unigrams >= 2);

            if coverage_ok
                && score >= self.config.min_score
                && cosine >= self.config.min_cosine
                && class_llr >= self.config.min_llr
            {
                ranked.push(Prediction {
                    class_index: class_idx,
                    score,
                    posterior,
                    cosine,
                });
            }
        }

        ranked.sort_by(|a, b| {
            b.score.total_cmp(&a.score).then_with(|| {
                let id_a = self.class_ids.get(a.class_index).copied().unwrap_or("");
                let id_b = self.class_ids.get(b.class_index).copied().unwrap_or("");
                id_a.cmp(id_b)
            })
        });

        let Some(top_score) = ranked.first().map(|p| p.score) else {
            return Vec::new();
        };

        let floor = top_score * self.config.secondary_ratio;
        ranked.retain(|pred| pred.score >= floor);
        ranked.truncate(self.config.max_intents);
        ranked
    }

    /// Number of trained intent classes.
    #[cfg(test)]
    #[must_use]
    pub const fn class_count(&self) -> usize {
        self.class_count
    }

    /// Number of distinct features in the trained vocabulary.
    #[cfg(test)]
    #[must_use]
    pub fn vocab_size(&self) -> usize {
        self.vocab.len()
    }

    /// Encodes a query [`FeatureBag`] into `(feature_id, weighted_count)` pairs
    /// plus exact matched unigram count, effective matched unigram mass
    /// (giving partial credit to typo-near tokens whose character 4-grams match
    /// the vocabulary), and effective out-of-vocabulary mass.
    fn encode_query(&self, bag: &FeatureBag) -> (Vec<(usize, f64)>, usize, f64, f64) {
        let mut counts: BTreeMap<usize, f64> = BTreeMap::new();
        let mut matched_unigrams = 0_usize;
        let mut effective_matched = 0.0_f64;
        let mut effective_oov = 0.0_f64;

        for token in &bag.unigrams {
            let key = prefixed_key(FeatureKind::Unigram, token);
            if let Some(&fid) = self.vocab.get(&key) {
                matched_unigrams = matched_unigrams.saturating_add(1);
                effective_matched += 1.0;
                let entry = counts.entry(fid).or_insert(0.0);
                *entry += FeatureKind::Unigram.weight(&self.config);
            } else if let Some(fid) = self.unique_typo_unigram(token) {
                matched_unigrams = matched_unigrams.saturating_add(1);
                effective_matched += 0.8;
                let entry = counts.entry(fid).or_insert(0.0);
                *entry = FeatureKind::Unigram
                    .weight(&self.config)
                    .mul_add(0.75, *entry);
            } else if self.is_typo_near_vocab(token) {
                effective_matched += 0.5;
                effective_oov += 0.25;
            } else {
                effective_oov += 1.0;
            }
        }

        for token in &bag.bigrams {
            let key = prefixed_key(FeatureKind::Bigram, token);
            if let Some(&fid) = self.vocab.get(&key) {
                let entry = counts.entry(fid).or_insert(0.0);
                *entry += FeatureKind::Bigram.weight(&self.config);
            }
        }

        for token in &bag.char_ngrams {
            let key = prefixed_key(FeatureKind::CharNgram, token);
            if let Some(&fid) = self.vocab.get(&key) {
                let entry = counts.entry(fid).or_insert(0.0);
                *entry += FeatureKind::CharNgram.weight(&self.config);
            }
        }

        (
            counts.into_iter().collect(),
            matched_unigrams,
            effective_matched,
            effective_oov,
        )
    }

    /// Resolves an unseen ASCII word to a unique trained unigram when it
    /// differs by exactly one missing letter, extra letter, or adjacent
    /// transposition (for example `gti` -> `git`, `dsk` -> `disk`, `clipy` ->
    /// `clippy`). Ambiguous matches return `None`.
    fn unique_typo_unigram(&self, token: &str) -> Option<usize> {
        if !token.is_ascii() || token.len() < 3 || token.len() > 16 {
            return None;
        }
        let mut found: Option<usize> = None;
        for (candidate, fid) in &self.unigram_vocab {
            if is_single_typo(token, candidate) {
                if found.is_some() {
                    return None;
                }
                found = Some(*fid);
            }
        }
        found
    }

    /// Returns `true` when an unseen word shares at least half of its
    /// character 4-grams with the trained vocabulary (typical of minor typos
    /// such as `listenng` or `containrs`, not unrelated prose).
    fn is_typo_near_vocab(&self, token: &str) -> bool {
        if !token.is_ascii() || token.len() < 4 || token.len() > 24 {
            return false;
        }
        let mut padded = String::with_capacity(token.len().saturating_add(2));
        padded.push('#');
        padded.push_str(token);
        padded.push('#');
        let mut total = 0_usize;
        let mut hits = 0_usize;
        for window in padded.as_bytes().windows(4) {
            if let Ok(gram) = std::str::from_utf8(window) {
                total = total.saturating_add(1);
                let key = prefixed_key(FeatureKind::CharNgram, gram);
                if self.vocab.contains_key(&key) {
                    hits = hits.saturating_add(1);
                }
            }
        }
        total >= 3 && hits.saturating_mul(2) >= total
    }

    /// Computes Multinomial Naive Bayes log-likelihood ratio over the corpus
    /// background model for every class using the sparse inverted index.
    fn score_mnb_llr(&self, query_features: &[(usize, f64)]) -> Vec<f64> {
        let mut total_weight = 0.0_f64;
        let mut bg_sum = 0.0_f64;
        for &(fid, weight) in query_features {
            total_weight += weight;
            let bg = self.bg_log_prob.get(fid).copied().unwrap_or(0.0);
            bg_sum = weight.mul_add(bg, bg_sum);
        }

        let mut llr: Vec<f64> = self
            .unseen_log_prob
            .iter()
            .map(|&unseen| total_weight.mul_add(unseen, -bg_sum))
            .collect();

        for &(fid, weight) in query_features {
            if let Some(postings) = self.mnb_postings.get(fid) {
                for &(class_idx, boost) in postings {
                    if let Some(score) = llr.get_mut(class_idx) {
                        *score = weight.mul_add(boost, *score);
                    }
                }
            }
        }

        llr
    }

    /// Converts MNB log-likelihood ratios into calibrated probabilities with an
    /// explicit open-set background/null class.
    fn calibrated_posteriors(&self, llr: &[f64]) -> Vec<f64> {
        let inv_temp = 1.0 / self.config.temperature.max(0.1);
        let null_logit = self.config.null_bias * inv_temp;
        let mut max_logit = null_logit;
        for &val in llr {
            let scaled = val * inv_temp;
            if scaled > max_logit {
                max_logit = scaled;
            }
        }

        let mut denom = (null_logit - max_logit).exp();
        let mut exps = Vec::with_capacity(llr.len());
        for &val in llr {
            let e = val.mul_add(inv_temp, -max_logit).exp();
            denom += e;
            exps.push(e);
        }

        if denom <= 0.0 {
            return vec![0.0; llr.len()];
        }
        exps.into_iter().map(|e| e / denom).collect()
    }

    /// Computes blended centroid + nearest-exemplar TF-IDF cosine similarity,
    /// including an OOV norm term so unrelated prose cannot pass on one shared
    /// keyword.
    fn score_retrieval_cosine(
        &self,
        query_features: &[(usize, f64)],
        effective_oov: f64,
    ) -> Vec<f64> {
        let mut weighted: Vec<(usize, f64)> = Vec::with_capacity(query_features.len());
        let mut norm_sq = 0.0_f64;

        for &(fid, raw_weight) in query_features {
            let idf = self.idf.get(fid).copied().unwrap_or(1.0);
            let val = raw_weight.ln_1p() * idf;
            norm_sq = val.mul_add(val, norm_sq);
            weighted.push((fid, val));
        }

        if effective_oov > 0.0 && self.config.oov_norm_weight > 0.0 {
            let oov_w = self.config.unigram_weight.ln_1p()
                * self.oov_unigram_idf
                * self.config.oov_norm_weight;
            norm_sq = effective_oov.mul_add(oov_w * oov_w, norm_sq);
        }

        let norm = norm_sq.sqrt();
        if norm <= f64::EPSILON {
            return vec![0.0; self.class_count];
        }

        let mut centroid_dots = vec![0.0_f64; self.class_count];
        let mut exemplar_dots = vec![0.0_f64; self.exemplar_class.len()];

        for &(fid, val) in &weighted {
            let unit = val / norm;
            if let Some(postings) = self.centroid_postings.get(fid) {
                for &(class_idx, c_val) in postings {
                    if let Some(dot) = centroid_dots.get_mut(class_idx) {
                        *dot = unit.mul_add(c_val, *dot);
                    }
                }
            }
            if let Some(postings) = self.exemplar_postings.get(fid) {
                for &(ex_idx, e_val) in postings {
                    if let Some(dot) = exemplar_dots.get_mut(ex_idx) {
                        *dot = unit.mul_add(e_val, *dot);
                    }
                }
            }
        }

        let mut max_exemplar = vec![0.0_f64; self.class_count];
        for (ex_idx, &dot) in exemplar_dots.iter().enumerate() {
            if let Some(&class_idx) = self.exemplar_class.get(ex_idx)
                && let Some(best) = max_exemplar.get_mut(class_idx)
                && dot > *best
            {
                *best = dot;
            }
        }

        centroid_dots
            .into_iter()
            .zip(max_exemplar)
            .map(|(centroid, exemplar)| 0.65_f64.mul_add(centroid, 0.35 * exemplar).clamp(0.0, 1.0))
            .collect()
    }
}

/// Registers every feature from a training utterance into `vocab` and returns
/// its weighted feature counts.
fn encode_bag_training(
    bag: &FeatureBag,
    config: &ModelConfig,
    vocab: &mut BTreeMap<String, usize>,
    class_df: &mut Vec<usize>,
) -> Vec<(usize, f64)> {
    let mut counts: BTreeMap<usize, f64> = BTreeMap::new();
    add_training_group(
        &bag.unigrams,
        FeatureKind::Unigram,
        config,
        vocab,
        class_df,
        &mut counts,
    );
    add_training_group(
        &bag.bigrams,
        FeatureKind::Bigram,
        config,
        vocab,
        class_df,
        &mut counts,
    );
    add_training_group(
        &bag.char_ngrams,
        FeatureKind::CharNgram,
        config,
        vocab,
        class_df,
        &mut counts,
    );
    counts.into_iter().collect()
}

/// Inserts one feature kind slice into the training vocabulary and count map.
fn add_training_group(
    tokens: &[String],
    kind: FeatureKind,
    config: &ModelConfig,
    vocab: &mut BTreeMap<String, usize>,
    class_df: &mut Vec<usize>,
    counts: &mut BTreeMap<usize, f64>,
) {
    let weight = kind.weight(config);
    for token in tokens {
        let key = prefixed_key(kind, token);
        let fid = if let Some(&existing) = vocab.get(&key) {
            existing
        } else {
            let next_id = vocab.len();
            let _ = vocab.insert(key, next_id);
            class_df.push(0);
            next_id
        };
        let entry = counts.entry(fid).or_insert(0.0);
        *entry += weight;
    }
}

/// Fits Multinomial Naive Bayes class log-probabilities and background corpus
/// log-probabilities from encoded training classes.
fn train_mnb(
    class_examples: &[Vec<Vec<(usize, f64)>>],
    vocab_size: usize,
    alpha: f64,
) -> MnbParams {
    let class_count = class_examples.len();
    let alpha_v = alpha * usize_to_f64(vocab_size);
    let mut bg_counts = vec![0.0_f64; vocab_size];
    let mut bg_total = 0.0_f64;

    // Normalize per-class mass so classes with slightly more utterances do not
    // artificially inflate feature counts compared to smaller classes.
    let mut class_feature_maps: Vec<BTreeMap<usize, f64>> = Vec::with_capacity(class_count);
    let mut class_totals: Vec<f64> = Vec::with_capacity(class_count);

    for examples in class_examples {
        let scale = if examples.is_empty() {
            1.0
        } else {
            8.0 / usize_to_f64(examples.len())
        };
        let mut per_class: BTreeMap<usize, f64> = BTreeMap::new();
        let mut total = 0.0_f64;
        for example in examples {
            for &(fid, count) in example {
                let scaled = count * scale;
                let entry = per_class.entry(fid).or_insert(0.0);
                *entry += scaled;
                total += scaled;
                if let Some(bg) = bg_counts.get_mut(fid) {
                    *bg += scaled;
                }
                bg_total += scaled;
            }
        }
        class_feature_maps.push(per_class);
        class_totals.push(total);
    }

    let bg_denom = (bg_total + alpha_v).max(f64::EPSILON);
    let bg_log_prob: Vec<f64> = bg_counts
        .into_iter()
        .map(|count| ((count + alpha) / bg_denom).ln())
        .collect();

    let mut unseen_log_prob = Vec::with_capacity(class_count);
    let mut mnb_postings: Vec<Vec<(usize, f64)>> = vec![Vec::new(); vocab_size];

    for (class_idx, (feature_map, &total)) in
        class_feature_maps.iter().zip(&class_totals).enumerate()
    {
        let denom = (total + alpha_v).max(f64::EPSILON);
        let unseen = (alpha / denom).ln();
        unseen_log_prob.push(unseen);

        for (&fid, &count) in feature_map {
            let seen = ((count + alpha) / denom).ln();
            let boost = seen - unseen;
            if let Some(postings) = mnb_postings.get_mut(fid) {
                postings.push((class_idx, boost));
            }
        }
    }

    (bg_log_prob, unseen_log_prob, mnb_postings)
}

/// Builds L2-normalized TF-IDF class centroids and individual exemplar
/// inverted indices.
fn train_retrieval(
    class_examples: &[Vec<Vec<(usize, f64)>>],
    idf: &[f64],
    vocab_size: usize,
) -> RetrievalParams {
    let mut centroid_postings: Vec<Vec<(usize, f64)>> = vec![Vec::new(); vocab_size];
    let mut exemplar_class: Vec<usize> = Vec::new();
    let mut exemplar_postings: Vec<Vec<(usize, f64)>> = vec![Vec::new(); vocab_size];

    for (class_idx, examples) in class_examples.iter().enumerate() {
        let mut centroid_acc: BTreeMap<usize, f64> = BTreeMap::new();

        for example in examples {
            let ex_idx = exemplar_class.len();
            exemplar_class.push(class_idx);

            let unit_vec = normalize_tfidf(example, idf);
            for &(fid, val) in &unit_vec {
                if let Some(postings) = exemplar_postings.get_mut(fid) {
                    postings.push((ex_idx, val));
                }
                let entry = centroid_acc.entry(fid).or_insert(0.0);
                *entry += val;
            }
        }

        let mut centroid_norm_sq = 0.0_f64;
        for &val in centroid_acc.values() {
            centroid_norm_sq = val.mul_add(val, centroid_norm_sq);
        }
        let centroid_norm = centroid_norm_sq.sqrt();
        if centroid_norm > f64::EPSILON {
            for (fid, val) in centroid_acc {
                if let Some(postings) = centroid_postings.get_mut(fid) {
                    postings.push((class_idx, val / centroid_norm));
                }
            }
        }
    }

    (centroid_postings, exemplar_class, exemplar_postings)
}

/// Computes an L2-normalized sublinear TF-IDF sparse vector from weighted counts.
fn normalize_tfidf(example: &[(usize, f64)], idf: &[f64]) -> Vec<(usize, f64)> {
    let mut raw: Vec<(usize, f64)> = Vec::with_capacity(example.len());
    let mut norm_sq = 0.0_f64;
    for &(fid, weight) in example {
        let f_idf = idf.get(fid).copied().unwrap_or(1.0);
        let val = weight.ln_1p() * f_idf;
        norm_sq = val.mul_add(val, norm_sq);
        raw.push((fid, val));
    }
    let norm = norm_sq.sqrt();
    if norm <= f64::EPSILON {
        return Vec::new();
    }
    raw.into_iter()
        .map(|(fid, val)| (fid, val / norm))
        .collect()
}

/// Formats a feature token with its kind prefix.
fn prefixed_key(kind: FeatureKind, token: &str) -> String {
    let prefix = kind.prefix();
    let mut key = String::with_capacity(prefix.len().saturating_add(token.len()));
    key.push_str(prefix);
    key.push_str(token);
    key
}

/// Returns `true` when `input` and `target` differ by exactly one deleted
/// byte, one inserted byte, or one adjacent transposition.
fn is_single_typo(input: &str, target: &str) -> bool {
    let (long, short) = if input.len() >= target.len() {
        (input, target)
    } else {
        (target, input)
    };
    if long.len().saturating_sub(short.len()) > 1 {
        return false;
    }
    let prefix = long
        .bytes()
        .zip(short.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    match (
        long.as_bytes().get(prefix..),
        short.as_bytes().get(prefix..),
    ) {
        (Some([_, rest @ ..]), Some(s)) if rest == s => true,
        (Some([x, y, rest @ ..]), Some([v, w, tail @ ..])) => x == w && y == v && rest == tail,
        _ => false,
    }
}

/// Lossless-where-representable `usize` to `f64` conversion avoiding `as`.
fn usize_to_f64(value: usize) -> f64 {
    f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}
