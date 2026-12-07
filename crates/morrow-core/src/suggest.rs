use alloc::vec;
use alloc::vec::Vec;

/// Bounded optimal string alignment (Damerau-Levenshtein) distance between two strings.
///
/// Returns `None` if either string is longer than 64 characters or the distance exceeds
/// `max_dist`.
pub fn damerau_levenshtein(left: &str, right: &str, max_dist: usize) -> Option<usize> {
    let left_chars: Vec<char> = left.chars().collect();
    let right_chars: Vec<char> = right.chars().collect();
    let left_len = left_chars.len();
    let right_len = right_chars.len();
    if left_len > 64 || right_len > 64 || left_len.abs_diff(right_len) > max_dist {
        return None;
    }
    if left_len == 0 {
        return (right_len <= max_dist).then_some(right_len);
    }
    if right_len == 0 {
        return (left_len <= max_dist).then_some(left_len);
    }

    let cols = right_len.saturating_add(1);
    let mut prev2 = vec![0usize; cols];
    let mut prev1 = vec![0usize; cols];
    let mut curr = vec![0usize; cols];
    for (col_idx, slot) in prev1.iter_mut().enumerate() {
        *slot = col_idx;
    }

    for (row_idx, &left_ch) in left_chars.iter().enumerate() {
        let row = row_idx.saturating_add(1);
        if let Some(first) = curr.first_mut() {
            *first = row;
        }
        let mut row_min = row;
        for (col_idx, &right_ch) in right_chars.iter().enumerate() {
            let col = col_idx.saturating_add(1);
            let cost = usize::from(left_ch != right_ch);
            let del = prev1
                .get(col)
                .copied()
                .unwrap_or(usize::MAX)
                .saturating_add(1);
            let ins = curr
                .get(col_idx)
                .copied()
                .unwrap_or(usize::MAX)
                .saturating_add(1);
            let sub = prev1
                .get(col_idx)
                .copied()
                .unwrap_or(usize::MAX)
                .saturating_add(cost);
            let mut best = del.min(ins).min(sub);

            if row_idx > 0
                && col_idx > 0
                && left_chars.get(row_idx.saturating_sub(1)) == Some(&right_ch)
                && right_chars.get(col_idx.saturating_sub(1)) == Some(&left_ch)
            {
                let trans = prev2
                    .get(col_idx.saturating_sub(1))
                    .copied()
                    .unwrap_or(usize::MAX)
                    .saturating_add(1);
                best = best.min(trans);
            }

            if let Some(slot) = curr.get_mut(col) {
                *slot = best;
            }
            if best < row_min {
                row_min = best;
            }
        }
        if row_min > max_dist {
            return None;
        }
        core::mem::swap(&mut prev2, &mut prev1);
        core::mem::swap(&mut prev1, &mut curr);
    }

    let dist = prev1.get(right_len).copied().unwrap_or(usize::MAX);
    (dist <= max_dist).then_some(dist)
}

/// Find the closest matching candidate to `name` under bounded Damerau-Levenshtein distance.
///
/// Exact matches are ignored (assumed not to be typos of themselves). Ties are broken
/// lexicographically so diagnostics remain completely deterministic.
pub fn closest<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let char_len = name.chars().count();
    if char_len == 0 {
        return None;
    }
    let max_dist = (char_len / 3).clamp(1, 3);
    let mut best: Option<(usize, &'a str)> = None;
    for cand in candidates {
        if cand == name || cand.is_empty() {
            continue;
        }
        let Some(dist) = damerau_levenshtein(name, cand, max_dist) else {
            continue;
        };
        let replace = match best {
            None => true,
            Some((best_dist, best_name)) => {
                dist < best_dist || (dist == best_dist && cand < best_name)
            }
        };
        if replace {
            best = Some((dist, cand));
        }
    }
    best.map(|(_, cand)| cand)
}

/// Find the closest match only if it is uniquely best (no distance tie with another candidate).
///
/// Useful when deciding whether to emit a single preferred quick-fix rename.
pub fn unique_closest<'a>(
    name: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    let char_len = name.chars().count();
    if char_len == 0 {
        return None;
    }
    let max_dist = (char_len / 3).clamp(1, 3);
    let mut best_dist = usize::MAX;
    let mut best_name: Option<&'a str> = None;
    let mut tied = false;
    for cand in candidates {
        if cand == name || cand.is_empty() {
            continue;
        }
        let Some(dist) = damerau_levenshtein(name, cand, max_dist) else {
            continue;
        };
        if dist < best_dist {
            best_dist = dist;
            best_name = Some(cand);
            tied = false;
        } else if dist == best_dist && best_name != Some(cand) {
            tied = true;
        }
    }
    if tied { None } else { best_name }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_transposition_and_substitution() {
        assert_eq!(damerau_levenshtein("lenght", "length", 2), Some(1));
        assert_eq!(
            closest("lenght", ["width", "length", "height"]),
            Some("length")
        );
    }

    #[test]
    fn breaks_ties_lexicographically_and_detects_ambiguity() {
        assert_eq!(closest("bat", ["cat", "hat"]), Some("cat"));
        assert_eq!(unique_closest("bat", ["cat", "hat"]), None);
        assert_eq!(
            unique_closest("lenght", ["width", "length"]),
            Some("length")
        );
    }
}
