//! Incremental index and narrowing cache for the `Ctrl-T` file picker.
//!
//! Preserves exact `OverlayMatcher::for_paths` scoring and `(path.len(), path, raw_index)`
//! tie-breaking while accelerating:
//!
//! - empty/cleared queries (pre-sorted tie-break order using inline `(len, prefix_be)` keys),
//! - cold multi-term scans (64-bit ASCII bitmask + multi-atom prefilter before DP),
//! - interactive forward typing (monotonic subset narrowing + cached prefix-atom scores),
//! - backspacing (bounded prefix stack, popped rather than memoized as an LRU),
//! - streamed `append_files` batches (incremental batch scoring and O(matches) merge
//!   without rebuilding the full tie-order on every intermediate batch), and
//! - tie-preserving score ordering (linear counting sort without string comparisons).

use std::cmp::Ordering;
use std::fmt;

use nucleo_matcher::pattern::Atom;

use super::matcher::{
    NON_ASCII_BIT, OverlayMatcher, atom_required_mask, atom_subsumes, atoms_required_mask,
    text_bitmask,
};
use crate::proto::FileEntry;

/// Maximum depth of the interactive narrowing stack.
const MAX_STACK_FRAMES: usize = 32;
/// Maximum total candidate hits retained across stack frames (always keeping the top frame).
const MAX_STACK_HITS: usize = 120_000;
/// Minimum match count to use counting sort instead of comparison sort.
const MIN_COUNTING_SORT_LEN: usize = 64;
/// Maximum score eligible for linear counting sort (4097 buckets = 32 KiB on 64-bit).
const MAX_COUNTING_SORT_SCORE: usize = 4_096;

#[derive(Debug, Clone, Copy)]
struct CandidateHit {
    raw: usize,
    mask: u64,
    total_score: u32,
    /// Sum of scores for `atoms[..atoms.len() - 1]` so extending the last atom
    /// reuses all earlier atoms' scores without re-scoring them.
    prefix_score: u32,
}

#[derive(Debug, Clone)]
struct QueryFrame {
    atoms: Vec<Atom>,
    /// Matching candidates kept in strictly ascending `(path.len(), path, raw)` tie-order.
    candidates: Vec<CandidateHit>,
    max_score: u32,
}

enum Ancestor {
    Exact(usize),
    Prefix(usize),
    NarrowLast(usize),
}

/// Pure, deterministic acceleration cache for `OverlayKind::Files`.
///
/// Treated as transparent by `PartialEq`/`Eq` (so two `OverlayState`s with
/// identical observable state compare equal regardless of cache warmth) and
/// reset to empty on `Clone` (rebuilt lazily on demand).
pub(super) struct FileIndex {
    /// Number of entries in `files` accounted for by the active top stack frame.
    seen_len: usize,
    /// Raw indices into `files[0..tie_order.len()]`, sorted by `(path.len(), path, raw)`.
    tie_order: Vec<usize>,
    /// Bitmasks aligned 1:1 with `tie_order`.
    tie_masks: Vec<u64>,
    /// Reusable path matcher (retains nucleo's 135 KiB scratch slab across keystrokes).
    matcher: Option<Box<OverlayMatcher>>,
    /// Active query narrowing chain; pushed on refinement, popped on backspace.
    stack: Vec<QueryFrame>,
    /// Reusable bucket counts for linear counting sort.
    counts: Vec<usize>,
}

impl fmt::Debug for FileIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileIndex")
            .field("seen_len", &self.seen_len)
            .field("tie_len", &self.tie_order.len())
            .field("stack_depth", &self.stack.len())
            .finish_non_exhaustive()
    }
}

impl Clone for FileIndex {
    fn clone(&self) -> Self {
        Self::new()
    }
}

impl PartialEq for FileIndex {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for FileIndex {}

impl FileIndex {
    pub(super) const fn new() -> Self {
        Self {
            seen_len: 0,
            tie_order: Vec::new(),
            tie_masks: Vec::new(),
            matcher: None,
            stack: Vec::new(),
            counts: Vec::new(),
        }
    }

    /// Re-ranks `files` for `query`, writing the result in-place into `visible`.
    pub(super) fn refilter(&mut self, files: &[FileEntry], query: &str, visible: &mut Vec<usize>) {
        let was_synced = self.seen_len == files.len();
        if !was_synced {
            self.reset_for_files(files.len());
        }

        let matcher = self
            .matcher
            .get_or_insert_with(|| Box::new(OverlayMatcher::for_paths("")));
        matcher.reparse(query);

        if matcher.atoms().is_empty() {
            self.stack.clear();
            self.ensure_tie_order(files);
            visible.clear();
            visible.extend_from_slice(&self.tie_order);
            return;
        }

        if let Some(ancestor) = find_ancestor(&self.stack, matcher.atoms()) {
            match ancestor {
                Ancestor::Exact(idx) => {
                    let is_top = idx.saturating_add(1) == self.stack.len();
                    self.stack.truncate(idx.saturating_add(1));
                    if is_top && was_synced {
                        return;
                    }
                    if let Some(frame) = self.stack.last() {
                        write_sorted_visible(
                            &frame.candidates,
                            frame.max_score,
                            &mut self.counts,
                            visible,
                        );
                    }
                    return;
                }
                Ancestor::Prefix(idx) => {
                    let new_atoms = matcher.atoms().to_vec();
                    self.stack.truncate(idx.saturating_add(1));
                    let frame = self.extend_from_prefix(files, new_atoms);
                    write_sorted_visible(
                        &frame.candidates,
                        frame.max_score,
                        &mut self.counts,
                        visible,
                    );
                    self.push_frame(frame);
                    return;
                }
                Ancestor::NarrowLast(idx) => {
                    let new_atoms = matcher.atoms().to_vec();
                    self.stack.truncate(idx.saturating_add(1));
                    let frame = self.narrow_last_atom(files, new_atoms);
                    write_sorted_visible(
                        &frame.candidates,
                        frame.max_score,
                        &mut self.counts,
                        visible,
                    );
                    self.push_frame(frame);
                    return;
                }
            }
        }

        let new_atoms = matcher.atoms().to_vec();
        self.stack.clear();
        let frame = self.full_scan(files, new_atoms);
        write_sorted_visible(
            &frame.candidates,
            frame.max_score,
            &mut self.counts,
            visible,
        );
        self.push_frame(frame);
    }

    /// Incrementally incorporates `files[old_len..]` appended by a streamed batch.
    pub(super) fn on_files_appended(
        &mut self,
        files: &[FileEntry],
        old_len: usize,
        query: &str,
        visible: &mut Vec<usize>,
    ) {
        if files.len() == old_len {
            if self.seen_len != files.len() {
                self.refilter(files, query, visible);
            }
            return;
        }
        if self.seen_len != old_len {
            self.reset_for_files(files.len());
            self.refilter(files, query, visible);
            return;
        }

        self.seen_len = files.len();
        let matcher = self
            .matcher
            .get_or_insert_with(|| Box::new(OverlayMatcher::for_paths("")));
        matcher.reparse(query);

        if matcher.atoms().is_empty() {
            self.stack.clear();
            self.ensure_tie_order(files);
            visible.clear();
            visible.extend_from_slice(&self.tie_order);
            return;
        }

        // Fast incremental streaming path: score ONLY the new batch `old_len..files.len()`
        // and merge the matching hits into the existing top frame without rebuilding
        // `tie_order` for all unseen entries on every batch.
        let matches_top = self
            .stack
            .last()
            .is_some_and(|top| top.atoms.as_slice() == matcher.atoms());
        if matches_top && let Some(top) = self.stack.pop() {
            self.stack.clear();
            let (mut batch_hits, batch_max) = score_raw_batch(matcher, files, old_len, &top.atoms);
            batch_hits.sort_unstable_by(|a, b| cmp_tie_order(files, a.raw, b.raw));
            let merged_hits = merge_candidates(files, &top.candidates, &batch_hits);
            let max_score = top.max_score.max(batch_max);
            write_sorted_visible(&merged_hits, max_score, &mut self.counts, visible);
            self.stack.push(QueryFrame {
                atoms: top.atoms,
                candidates: merged_hits,
                max_score,
            });
            return;
        }

        self.stack.clear();
        let new_atoms = matcher.atoms().to_vec();
        let (mut hits, max_score) = score_raw_batch(matcher, files, 0, &new_atoms);
        hits.sort_unstable_by(|a, b| cmp_tie_order(files, a.raw, b.raw));
        write_sorted_visible(&hits, max_score, &mut self.counts, visible);
        self.stack.push(QueryFrame {
            atoms: new_atoms,
            candidates: hits,
            max_score,
        });
    }

    fn reset_for_files(&mut self, len: usize) {
        self.stack.clear();
        self.tie_order.clear();
        self.tie_masks.clear();
        self.seen_len = len;
    }

    fn ensure_tie_order(&mut self, files: &[FileEntry]) {
        if self.tie_order.len() == files.len() && self.tie_masks.len() == files.len() {
            return;
        }
        if self.tie_order.len() > files.len() {
            self.tie_order.clear();
            self.tie_masks.clear();
        }
        let start = self.tie_order.len();
        let batch = build_sorted_batch(files, start);
        if start == 0 {
            self.tie_order.reserve(batch.len());
            self.tie_masks.reserve(batch.len());
            for (raw, mask) in batch {
                self.tie_order.push(raw);
                self.tie_masks.push(mask);
            }
        } else {
            merge_into_tie_order(files, &mut self.tie_order, &mut self.tie_masks, &batch);
        }
    }

    fn full_scan(&mut self, files: &[FileEntry], new_atoms: Vec<Atom>) -> QueryFrame {
        self.ensure_tie_order(files);
        let matcher = self
            .matcher
            .get_or_insert_with(|| Box::new(OverlayMatcher::for_paths("")));
        matcher.warm();
        let required_mask = atoms_required_mask(&new_atoms);
        let mut candidates = Vec::new();
        let mut max_score = 0_u32;

        if let [single_atom] = new_atoms.as_slice() {
            for (&raw, &mask) in self.tie_order.iter().zip(self.tie_masks.iter()) {
                if (mask & required_mask) != required_mask {
                    continue;
                }
                let Some(entry) = files.get(raw) else {
                    continue;
                };
                let is_ascii = (mask & NON_ASCII_BIT) == 0;
                let Some(score) =
                    matcher.score_atom_with_ascii_hint(single_atom, &entry.path, is_ascii)
                else {
                    continue;
                };
                let total_score = u32::from(score);
                if total_score > max_score {
                    max_score = total_score;
                }
                candidates.push(CandidateHit {
                    raw,
                    mask,
                    total_score,
                    prefix_score: 0,
                });
            }
        } else {
            for (&raw, &mask) in self.tie_order.iter().zip(self.tie_masks.iter()) {
                if (mask & required_mask) != required_mask {
                    continue;
                }
                let Some(entry) = files.get(raw) else {
                    continue;
                };
                let is_ascii = (mask & NON_ASCII_BIT) == 0;
                let Some((prefix_score, last_score)) =
                    matcher.score_atoms_split(&new_atoms, &entry.path, is_ascii)
                else {
                    continue;
                };
                let total_score = prefix_score.saturating_add(last_score);
                if total_score > max_score {
                    max_score = total_score;
                }
                candidates.push(CandidateHit {
                    raw,
                    mask,
                    total_score,
                    prefix_score,
                });
            }
        }

        QueryFrame {
            atoms: new_atoms,
            candidates,
            max_score,
        }
    }

    fn extend_from_prefix(&mut self, files: &[FileEntry], new_atoms: Vec<Atom>) -> QueryFrame {
        let Some(parent) = self.stack.last() else {
            return self.full_scan(files, new_atoms);
        };
        let prefix_len = parent.atoms.len();
        let Some(extra_atoms) = new_atoms.get(prefix_len..) else {
            return self.full_scan(files, new_atoms);
        };
        let required_mask = atoms_required_mask(extra_atoms);
        let matcher = self
            .matcher
            .get_or_insert_with(|| Box::new(OverlayMatcher::for_paths("")));
        matcher.warm();

        let mut candidates = Vec::with_capacity(parent.candidates.len());
        let mut max_score = 0_u32;

        if let [single_atom] = extra_atoms {
            for &hit in &parent.candidates {
                if (hit.mask & required_mask) != required_mask {
                    continue;
                }
                let Some(entry) = files.get(hit.raw) else {
                    continue;
                };
                let is_ascii = (hit.mask & NON_ASCII_BIT) == 0;
                let Some(last_score) =
                    matcher.score_atom_with_ascii_hint(single_atom, &entry.path, is_ascii)
                else {
                    continue;
                };
                let total_score = hit.total_score.saturating_add(u32::from(last_score));
                if total_score > max_score {
                    max_score = total_score;
                }
                candidates.push(CandidateHit {
                    raw: hit.raw,
                    mask: hit.mask,
                    total_score,
                    prefix_score: hit.total_score,
                });
            }
        } else {
            for &hit in &parent.candidates {
                if (hit.mask & required_mask) != required_mask {
                    continue;
                }
                let Some(entry) = files.get(hit.raw) else {
                    continue;
                };
                let is_ascii = (hit.mask & NON_ASCII_BIT) == 0;
                let Some((extra_prefix, last_score)) =
                    matcher.score_atoms_split(extra_atoms, &entry.path, is_ascii)
                else {
                    continue;
                };
                let prefix_score = hit.total_score.saturating_add(extra_prefix);
                let total_score = prefix_score.saturating_add(last_score);
                if total_score > max_score {
                    max_score = total_score;
                }
                candidates.push(CandidateHit {
                    raw: hit.raw,
                    mask: hit.mask,
                    total_score,
                    prefix_score,
                });
            }
        }

        QueryFrame {
            atoms: new_atoms,
            candidates,
            max_score,
        }
    }

    fn narrow_last_atom(&mut self, files: &[FileEntry], new_atoms: Vec<Atom>) -> QueryFrame {
        let Some(parent) = self.stack.last() else {
            return self.full_scan(files, new_atoms);
        };
        let Some(last_atom) = new_atoms.last() else {
            return self.full_scan(files, new_atoms);
        };
        let required_mask = atom_required_mask(last_atom);
        let matcher = self
            .matcher
            .get_or_insert_with(|| Box::new(OverlayMatcher::for_paths("")));
        matcher.warm();

        let mut candidates = Vec::with_capacity(parent.candidates.len());
        let mut max_score = 0_u32;

        for &hit in &parent.candidates {
            if (hit.mask & required_mask) != required_mask {
                continue;
            }
            let Some(entry) = files.get(hit.raw) else {
                continue;
            };
            let is_ascii = (hit.mask & NON_ASCII_BIT) == 0;
            let Some(last_score) =
                matcher.score_atom_with_ascii_hint(last_atom, &entry.path, is_ascii)
            else {
                continue;
            };
            let total_score = hit.prefix_score.saturating_add(u32::from(last_score));
            if total_score > max_score {
                max_score = total_score;
            }
            candidates.push(CandidateHit {
                raw: hit.raw,
                mask: hit.mask,
                total_score,
                prefix_score: hit.prefix_score,
            });
        }

        QueryFrame {
            atoms: new_atoms,
            candidates,
            max_score,
        }
    }

    fn push_frame(&mut self, frame: QueryFrame) {
        self.stack.push(frame);
        while self.stack.len() > MAX_STACK_FRAMES {
            self.stack.remove(0);
        }
        let mut total_hits: usize = self
            .stack
            .iter()
            .fold(0_usize, |acc, f| acc.saturating_add(f.candidates.len()));
        while self.stack.len() > 1 && total_hits > MAX_STACK_HITS {
            let removed = self.stack.remove(0);
            total_hits = total_hits.saturating_sub(removed.candidates.len());
        }
    }
}

/// Finds the deepest stack frame that can serve `new_atoms` exactly or by narrowing.
fn find_ancestor(stack: &[QueryFrame], new_atoms: &[Atom]) -> Option<Ancestor> {
    for (idx, frame) in stack.iter().enumerate().rev() {
        if frame.atoms.as_slice() == new_atoms {
            return Some(Ancestor::Exact(idx));
        }
    }
    let new_len = new_atoms.len();
    let new_prefix_len = new_len.saturating_sub(1);
    for (idx, frame) in stack.iter().enumerate().rev() {
        let frame_len = frame.atoms.len();
        if frame_len == new_len
            && let (Some(f_prefix), Some(n_prefix), Some(f_last), Some(n_last)) = (
                frame.atoms.get(..new_prefix_len),
                new_atoms.get(..new_prefix_len),
                frame.atoms.last(),
                new_atoms.last(),
            )
            && f_prefix == n_prefix
            && atom_subsumes(f_last, n_last)
        {
            return Some(Ancestor::NarrowLast(idx));
        }
        if frame_len < new_len && new_atoms.starts_with(frame.atoms.as_slice()) {
            return Some(Ancestor::Prefix(idx));
        }
    }
    None
}

fn score_raw_batch(
    matcher: &mut OverlayMatcher,
    files: &[FileEntry],
    start: usize,
    atoms: &[Atom],
) -> (Vec<CandidateHit>, u32) {
    matcher.warm();
    let required_mask = atoms_required_mask(atoms);
    let mut hits = Vec::new();
    let mut max_score = 0_u32;

    for (offset, entry) in files.get(start..).unwrap_or(&[]).iter().enumerate() {
        let mask = text_bitmask(&entry.path);
        if (mask & required_mask) != required_mask {
            continue;
        }
        let is_ascii = (mask & NON_ASCII_BIT) == 0;
        let Some((prefix_score, last_score)) =
            matcher.score_atoms_split(atoms, &entry.path, is_ascii)
        else {
            continue;
        };
        let total_score = prefix_score.saturating_add(last_score);
        if total_score > max_score {
            max_score = total_score;
        }
        hits.push(CandidateHit {
            raw: start.saturating_add(offset),
            mask,
            total_score,
            prefix_score,
        });
    }

    (hits, max_score)
}

#[inline]
fn prefix_be_u64(bytes: &[u8]) -> u64 {
    let mut buf = [0_u8; 8];
    let n = bytes.len().min(8);
    if let (Some(dst), Some(src)) = (buf.get_mut(..n), bytes.get(..n)) {
        dst.copy_from_slice(src);
    }
    u64::from_be_bytes(buf)
}

fn cmp_tie_order(files: &[FileEntry], a: usize, b: usize) -> Ordering {
    let path_a = files.get(a).map(|e| e.path.as_str());
    let path_b = files.get(b).map(|e| e.path.as_str());
    let len_a = path_a.map(str::len);
    let len_b = path_b.map(str::len);
    len_a
        .cmp(&len_b)
        .then_with(|| path_a.cmp(&path_b))
        .then_with(|| a.cmp(&b))
}

fn build_sorted_batch(files: &[FileEntry], start: usize) -> Vec<(usize, u64)> {
    let mut keyed: Vec<(usize, u64, usize, u64)> = files
        .get(start..)
        .unwrap_or(&[])
        .iter()
        .enumerate()
        .map(|(offset, entry)| {
            let raw = start.saturating_add(offset);
            let bytes = entry.path.as_bytes();
            (
                bytes.len(),
                prefix_be_u64(bytes),
                raw,
                text_bitmask(&entry.path),
            )
        })
        .collect();

    keyed.sort_unstable_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| {
                if a.0 > 8 {
                    let tail_a = files.get(a.2).and_then(|e| e.path.as_bytes().get(8..));
                    let tail_b = files.get(b.2).and_then(|e| e.path.as_bytes().get(8..));
                    tail_a.cmp(&tail_b)
                } else {
                    Ordering::Equal
                }
            })
            .then_with(|| a.2.cmp(&b.2))
    });

    keyed
        .into_iter()
        .map(|(_, _, raw, mask)| (raw, mask))
        .collect()
}

fn merge_into_tie_order(
    files: &[FileEntry],
    tie_order: &mut Vec<usize>,
    tie_masks: &mut Vec<u64>,
    batch: &[(usize, u64)],
) {
    let total = tie_order.len().saturating_add(batch.len());
    let mut merged_order = Vec::with_capacity(total);
    let mut merged_masks = Vec::with_capacity(total);
    let mut old_iter = tie_order
        .iter()
        .copied()
        .zip(tie_masks.iter().copied())
        .peekable();
    let mut new_iter = batch.iter().copied().peekable();

    while let (Some(&(old_raw, old_mask)), Some(&(new_raw, new_mask))) =
        (old_iter.peek(), new_iter.peek())
    {
        if cmp_tie_order(files, old_raw, new_raw) == Ordering::Greater {
            merged_order.push(new_raw);
            merged_masks.push(new_mask);
            new_iter.next();
        } else {
            merged_order.push(old_raw);
            merged_masks.push(old_mask);
            old_iter.next();
        }
    }
    for (raw, mask) in old_iter {
        merged_order.push(raw);
        merged_masks.push(mask);
    }
    for (raw, mask) in new_iter {
        merged_order.push(raw);
        merged_masks.push(mask);
    }
    *tie_order = merged_order;
    *tie_masks = merged_masks;
}

fn merge_candidates(
    files: &[FileEntry],
    left: &[CandidateHit],
    right: &[CandidateHit],
) -> Vec<CandidateHit> {
    let mut merged = Vec::with_capacity(left.len().saturating_add(right.len()));
    let mut left_iter = left.iter().copied().peekable();
    let mut right_iter = right.iter().copied().peekable();

    while let (Some(&a), Some(&b)) = (left_iter.peek(), right_iter.peek()) {
        if cmp_tie_order(files, a.raw, b.raw) == Ordering::Greater {
            merged.push(b);
            right_iter.next();
        } else {
            merged.push(a);
            left_iter.next();
        }
    }
    merged.extend(left_iter);
    merged.extend(right_iter);
    merged
}

/// Writes `candidates` (already in ascending tie-order) into `visible` sorted by
/// descending `total_score`, preserving exact tie-order for equal scores.
fn write_sorted_visible(
    candidates: &[CandidateHit],
    max_score: u32,
    counts: &mut Vec<usize>,
    visible: &mut Vec<usize>,
) {
    visible.clear();
    if candidates.is_empty() {
        return;
    }
    if let [only] = candidates {
        visible.push(only.raw);
        return;
    }

    if candidates.len() >= MIN_COUNTING_SORT_LEN
        && let Ok(max_bucket) = usize::try_from(max_score)
        && max_bucket <= MAX_COUNTING_SORT_SCORE
    {
        let buckets = max_bucket.saturating_add(1);
        counts.clear();
        counts.resize(buckets, 0);

        for hit in candidates {
            if let Ok(score) = usize::try_from(hit.total_score) {
                let rev = max_bucket.saturating_sub(score);
                if let Some(slot) = counts.get_mut(rev) {
                    *slot = slot.saturating_add(1);
                }
            }
        }

        let mut offset = 0_usize;
        for slot in counts.iter_mut() {
            let count = *slot;
            *slot = offset;
            offset = offset.saturating_add(count);
        }

        visible.resize(candidates.len(), 0);
        for hit in candidates {
            if let Ok(score) = usize::try_from(hit.total_score) {
                let rev = max_bucket.saturating_sub(score);
                if let Some(pos) = counts.get_mut(rev) {
                    if let Some(dest) = visible.get_mut(*pos) {
                        *dest = hit.raw;
                    }
                    *pos = pos.saturating_add(1);
                }
            }
        }
        return;
    }

    let mut pairs: Vec<(u32, usize)> = candidates
        .iter()
        .map(|hit| (hit.total_score, hit.raw))
        .collect();
    // Stable sort preserves `candidates`'s ascending tie-order for equal scores.
    pairs.sort_by_key(|a| std::cmp::Reverse(a.0));
    visible.reserve(pairs.len());
    visible.extend(pairs.into_iter().map(|(_, raw)| raw));
}
