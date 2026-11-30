//! Fuzzy matcher for the quick switcher and autocomplete.
//!
//! Case-insensitive subsequence match with scoring that favours prefix
//! matches, word starts and consecutive runs (fzf-like, but tiny).

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuzzyMatch {
    pub score: i32,
    /// Char indices of matched characters in the candidate (for highlighting).
    pub indices: Vec<usize>,
}

fn is_boundary(prev: Option<char>, c: char) -> bool {
    match prev {
        None => true,
        Some(p) => {
            matches!(p, ' ' | '-' | '_' | '.' | '/' | '#' | '@' | ':')
                || (p.is_lowercase() && c.is_uppercase())
        }
    }
}

/// Match `query` against `candidate`. Empty queries match everything with score 0.
pub fn fuzzy_match(query: &str, candidate: &str) -> Option<FuzzyMatch> {
    let q: Vec<char> = query
        .trim()
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !c.is_whitespace())
        .collect();
    if q.is_empty() {
        return Some(FuzzyMatch {
            score: 0,
            indices: vec![],
        });
    }
    let chars: Vec<char> = candidate.chars().collect();
    let lower: Vec<char> = chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();

    // Prefer a contiguous substring hit when there is one.
    let cand_lower: String = lower.iter().collect();
    let q_str: String = q.iter().collect();
    if let Some(byte_pos) = cand_lower.find(&q_str) {
        let start = cand_lower[..byte_pos].chars().count();
        let mut score = 100 + 15 * q.len() as i32;
        if start == 0 {
            score += 60;
        } else if is_boundary(chars.get(start - 1).copied(), chars[start]) {
            score += 35;
        }
        if q.len() == chars.len() {
            score += 100;
        }
        score -= (chars.len() as i32 - q.len() as i32).max(0);
        return Some(FuzzyMatch {
            score,
            indices: (start..start + q.len()).collect(),
        });
    }

    // Greedy subsequence with boundary preference.
    let mut indices = Vec::with_capacity(q.len());
    let mut score = 0;
    let mut qi = 0;
    let mut prev_match: Option<usize> = None;
    for (i, &c) in lower.iter().enumerate() {
        if qi == q.len() {
            break;
        }
        if c == q[qi] {
            let mut s = 10;
            if is_boundary(i.checked_sub(1).map(|j| chars[j]), chars[i]) {
                s += 20;
            }
            if let Some(p) = prev_match {
                if p + 1 == i {
                    s += 15;
                } else {
                    s -= (i - p - 1).min(10) as i32;
                }
            } else {
                s -= i.min(10) as i32;
            }
            score += s;
            indices.push(i);
            prev_match = Some(i);
            qi += 1;
        }
    }
    if qi < q.len() {
        return None;
    }
    score -= (chars.len() as i32 - q.len() as i32).max(0) / 2;
    Some(FuzzyMatch { score, indices })
}

/// Rank candidates; best first, ties broken by shorter text then original order.
pub fn rank<T: Clone>(query: &str, items: &[(T, String)], limit: usize) -> Vec<(T, FuzzyMatch)> {
    let mut scored: Vec<(usize, &T, &String, FuzzyMatch)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, (t, s))| fuzzy_match(query, s).map(|m| (i, t, s, m)))
        .collect();
    scored.sort_by(|a, b| {
        b.3.score
            .cmp(&a.3.score)
            .then(a.2.chars().count().cmp(&b.2.chars().count()))
            .then(a.0.cmp(&b.0))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(_, t, _, m)| (t.clone(), m))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsequence_and_rejection() {
        assert!(fuzzy_match("gnrl", "general").is_some());
        assert!(fuzzy_match("xyz", "general").is_none());
        assert_eq!(fuzzy_match("", "anything").unwrap().score, 0);
        let m = fuzzy_match("GEN", "general").unwrap();
        assert_eq!(m.indices, vec![0, 1, 2]);
    }

    #[test]
    fn prefers_prefix_word_start_and_exact() {
        let a = fuzzy_match("gen", "general").unwrap().score;
        let b = fuzzy_match("gen", "off-topic-gen").unwrap().score;
        let c = fuzzy_match("gen", "regenerate").unwrap().score;
        assert!(a > b, "prefix beats word start");
        assert!(b > c, "word start beats mid-word");
        let exact = fuzzy_match("rust", "rust").unwrap().score;
        let longer = fuzzy_match("rust", "rustaceans").unwrap().score;
        assert!(exact > longer);
    }

    #[test]
    fn ranks_candidates() {
        let items: Vec<(u32, String)> = vec![
            (1, "random".into()),
            (2, "general".into()),
            (3, "game-night".into()),
            (4, "gaming-news".into()),
        ];
        let r = rank("gn", &items, 10);
        let ids: Vec<u32> = r.iter().map(|(i, _)| *i).collect();
        assert!(!ids.contains(&1));
        assert_eq!(ids[0], 3, "word-start initials g…n rank highest: {ids:?}");
        assert_eq!(rank("", &items, 2).len(), 2);
    }

    #[test]
    fn unicode_is_safe() {
        assert!(fuzzy_match("ü", "Grüße").is_some());
        assert!(fuzzy_match("🦀", "crab 🦀 zone").is_some());
    }
}
