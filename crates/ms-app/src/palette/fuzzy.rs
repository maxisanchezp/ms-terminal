//! Fuzzy matching for the command palette.

/// Score `candidate` against `query`, case-insensitively; `None` unless every
/// query char appears in order. Higher is better.
///
/// +10 per matched char, +15 when the match starts a word (index 0, or after a
/// space or `:`), +5 per match directly after the previous match, -1 per
/// candidate char skipped before the first match. An empty query scores 0.
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<u32> {
    let cand: Vec<char> = candidate.chars().flat_map(char::to_lowercase).collect();
    let mut score: i32 = 0;
    let mut pos = 0;
    let mut prev: Option<usize> = None;
    for q in query.chars().flat_map(char::to_lowercase) {
        let at = pos + cand[pos..].iter().position(|&c| c == q)?;
        score += 10;
        if at == 0 || matches!(cand[at - 1], ' ' | ':') {
            score += 15;
        }
        match prev {
            Some(p) if p + 1 == at => score += 5,
            None => score -= i32::try_from(at).unwrap_or(i32::MAX),
            Some(_) => {}
        }
        prev = Some(at);
        pos = at + 1;
    }
    Some(score.max(0).unsigned_abs())
}

/// Indices into `items` (`(title, id)`) that match `query`, best first.
/// An item scores `max(score(title), score(id))`; ties sort by title.
pub fn rank(query: &str, items: &[(String, String)]) -> Vec<usize> {
    let mut scored: Vec<(u32, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, (title, id))| {
            fuzzy_score(query, title)
                .into_iter()
                .chain(fuzzy_score(query, id))
                .max()
                .map(|s| (s, i))
        })
        .collect();
    scored.sort_by(|(sa, a), (sb, b)| sb.cmp(sa).then_with(|| items[*a].0.cmp(&items[*b].0)));
    scored.into_iter().map(|(_, i)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsequence_required() {
        assert!(fuzzy_score("tgx", "Toggle Git Panel").is_none());
        assert!(fuzzy_score("tgp", "Toggle Git Panel").is_some());
    }

    #[test]
    fn word_starts_beat_scattered() {
        assert!(fuzzy_score("tgp", "Toggle Git Panel") > fuzzy_score("tgp", "settings group"));
    }

    #[test]
    fn case_insensitive() {
        assert_eq!(
            fuzzy_score("OPEN", "open file"),
            fuzzy_score("open", "Open File")
        );
        assert!(fuzzy_score("open", "Open File").is_some());
    }

    #[test]
    fn empty_query_matches_all_equally() {
        assert_eq!(fuzzy_score("", "anything"), Some(0));
    }

    #[test]
    fn scoring_constants() {
        // 'a' at index 0: 10 + 15 word start. No skipped chars.
        assert_eq!(fuzzy_score("a", "abc"), Some(25));
        // 'b' at index 1: 10, minus 1 skipped.
        assert_eq!(fuzzy_score("b", "abc"), Some(9));
        // "ab": 25 + (10 + 5 consecutive).
        assert_eq!(fuzzy_score("ab", "abc"), Some(40));
        // word start after ':' and after a space.
        assert_eq!(fuzzy_score("b", "a:b"), Some(10 + 15 - 2));
        assert_eq!(fuzzy_score("b", "a b"), Some(10 + 15 - 2));
    }

    fn items() -> Vec<(String, String)> {
        vec![
            ("Split Right".into(), "workspace::SplitRight".into()),
            (
                "Search in All Files".into(),
                "workspace::SearchAllFiles".into(),
            ),
            ("Select Theme".into(), "theme::Select".into()),
        ]
    }

    #[test]
    fn rank_orders_by_score_then_title() {
        let items = items();
        assert_eq!(rank("sr", &items)[0], 0);
        assert_eq!(rank("", &items), vec![1, 2, 0]);
    }

    #[test]
    fn rank_drops_non_matches() {
        assert_eq!(rank("zzz", &items()), Vec::<usize>::new());
    }

    #[test]
    fn id_can_match() {
        let items = vec![(
            "Show Git".to_string(),
            "workspace::ToggleGitPanel".to_string(),
        )];
        assert!(fuzzy_score("togglegit", &items[0].0).is_none());
        assert_eq!(rank("togglegit", &items), vec![0]);
    }
}
