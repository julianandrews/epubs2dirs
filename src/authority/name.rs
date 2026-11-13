use std::collections::{BTreeMap, BTreeSet};

use unicode_normalization::UnicodeNormalization;

use crate::authority::AuthorityMatch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DateRange {
    pub start: Option<u16>,
    pub end: Option<u16>,
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedName {
    pub tokens: Vec<String>,
    pub surname_tokens: Vec<String>,
    pub dates: Option<DateRange>,
    pub qualifier: Option<Vec<String>>,
    pub expansion: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Candidate {
    pub heading: String,
    pub uri: String,
    pub kinds: Vec<String>,
    pub contributions: u64,
    pub parsed: ParsedName,
}

impl Candidate {
    pub(crate) fn new(
        heading: String,
        uri: String,
        kinds: Vec<String>,
        contributions: u64,
    ) -> Self {
        let personal = kinds.iter().any(|kind| kind == "PersonalName");
        let parsed = parse_name_text(&heading, personal);
        Self {
            heading,
            uri,
            kinds,
            contributions,
            parsed,
        }
    }

    fn is_personal(&self) -> bool {
        self.kinds.iter().any(|kind| kind == "PersonalName")
    }
}

#[derive(Debug)]
pub(crate) enum Selection<'a> {
    Matched(&'a Candidate),
    Ambiguous(Vec<&'a Candidate>),
    NotFound,
}

pub(crate) fn parse_name_text(text: &str, allow_expansion: bool) -> ParsedName {
    let mut working = strip_honorific_words(text.trim());
    let mut qualifier: Option<String> = None;
    let mut expansion = false;
    let mut dates = None;

    loop {
        let mut changed = false;

        if working.ends_with(')')
            && let Some(open) = working.rfind('(')
        {
            let content = working[open + 1..working.len() - 1].trim().to_string();
            let is_expansion = allow_expansion && looks_like_expansion(&working[..open], &content);
            if is_expansion {
                expansion = true;
            } else if qualifier.is_none() {
                qualifier = Some(content);
            }
            working.truncate(open);
            working = working.trim_end_matches([',', ' ']).to_string();
            changed = true;
        }

        if let Some((next, parsed_dates)) = strip_trailing_dates(&working) {
            working = next;
            if dates.is_none() {
                dates = parsed_dates;
            }
            changed = true;
        }

        if !changed {
            break;
        }
    }

    let tokens = tokenize(&working);
    let qualifier = qualifier.as_deref().map(tokenize);
    let surname_tokens = tokenize(surname_part(&working));

    ParsedName {
        tokens,
        surname_tokens,
        dates,
        qualifier,
        expansion,
    }
}

fn surname_part(text: &str) -> &str {
    if let Some((surname, _)) = text.split_once(',') {
        return surname.trim();
    }
    text.split_whitespace()
        .last()
        .map(|token| token.trim_matches(|c: char| matches!(c, ',' | '.')))
        .unwrap_or("")
}

pub(crate) fn has_title_suffix(label: &str) -> bool {
    let bytes = label.as_bytes();
    for index in 0..bytes.len().saturating_sub(3) {
        if !bytes[index..index + 4]
            .iter()
            .all(|byte| byte.is_ascii_digit())
        {
            continue;
        }
        let after_year = &label[index + 4..];
        if let Some(dot) = after_year.find('.') {
            let after_dot = &after_year[dot + 1..];
            if after_dot.chars().next().is_some_and(char::is_whitespace) {
                return true;
            }
        }
    }
    false
}

/// Strip trailing date qualifiers for directory display, but keep
/// parenthetical qualifiers such as `(Spirit)`.
pub(crate) fn strip_heading_dates(heading: &str) -> String {
    let trimmed = heading.trim();
    if trimmed.ends_with(')')
        && let Some(open) = trimmed.rfind('(')
    {
        let prefix = trimmed[..open].trim_end_matches([',', ' ']);
        let suffix = &trimmed[open..];
        let base = strip_dates_only(prefix);
        return format!("{base} {suffix}");
    }
    strip_dates_only(trimmed)
}

fn strip_dates_only(text: &str) -> String {
    let mut segments: Vec<&str> = text.split(',').map(str::trim).collect();
    while segments.len() > 1 {
        let Some(last) = segments.last() else { break };
        if date_segment_years(last).is_none() {
            break;
        }
        segments.pop();
    }
    let result = segments.join(", ").trim().to_string();
    if result.is_empty() {
        text.trim().to_string()
    } else {
        result
    }
}

fn strip_trailing_dates(text: &str) -> Option<(String, Option<DateRange>)> {
    let mut segments: Vec<&str> = text.split(',').map(str::trim).collect();
    let mut dates = None;
    let mut removed = false;
    while segments.len() > 1 {
        let Some(last) = segments.last() else { break };
        let Some(parsed) = date_segment_years(last) else {
            break;
        };
        dates = Some(parsed);
        segments.pop();
        removed = true;
    }
    if removed {
        Some((segments.join(", "), dates))
    } else {
        None
    }
}

fn date_segment_years(segment: &str) -> Option<DateRange> {
    let normalized = segment
        .replace(['–', '—', '−'], "-")
        .replace(" - ", "-")
        .replace(" -", "-")
        .replace("- ", "-");
    let mut years = Vec::new();
    let mut saw_date_token = false;

    for word in normalized.split_whitespace() {
        let word = word.trim_matches(|c: char| matches!(c, ',' | ';' | '.'));
        if word.is_empty() {
            continue;
        }
        let word_without_periods = word.replace('.', "");
        let lower = word_without_periods.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "approximately"
                | "approx"
                | "ca"
                | "circa"
                | "active"
                | "fl"
                | "b"
                | "d"
                | "bc"
                | "bce"
                | "ad"
                | "ce"
                | "century"
                | "cent"
        ) {
            saw_date_token = true;
            continue;
        }
        if is_century_word(&lower) {
            saw_date_token = true;
            continue;
        }
        if !word
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '-' | '/' | '?' | ' '))
        {
            return None;
        }
        let token_years = parse_years(word);
        if token_years.is_empty() {
            return None;
        }
        saw_date_token = true;
        years.extend(token_years);
    }

    if !saw_date_token {
        return None;
    }
    Some(DateRange {
        start: years.first().copied(),
        end: years.get(1).copied(),
    })
}

fn parse_years(word: &str) -> Vec<u16> {
    let mut years = Vec::new();
    let mut digits = String::new();
    for ch in word.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            if (3..=4).contains(&digits.len())
                && let Ok(year) = digits.parse::<u16>()
            {
                years.push(year);
            }
            digits.clear();
        }
    }
    years
}

fn is_century_word(word: &str) -> bool {
    let digits = word.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let suffix = &word[digits.len()..];
    !digits.is_empty() && digits.len() <= 2 && matches!(suffix, "st" | "nd" | "rd" | "th")
}

fn looks_like_expansion(prefix: &str, content: &str) -> bool {
    let content_initials = word_initials(content);
    if content_initials.is_empty() {
        return false;
    }
    let given_initials = given_name_initials(prefix);
    !given_initials.is_empty() && given_initials == content_initials
}

fn word_initials(text: &str) -> String {
    text.split_whitespace()
        .filter_map(|word| word.chars().find(|c| c.is_alphabetic()))
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn given_name_initials(prefix: &str) -> String {
    let given = prefix
        .rsplit_once(',')
        .map(|(_, rest)| rest)
        .unwrap_or(prefix);
    let mut initials = String::new();
    for word in given.split_whitespace() {
        let core: String = word.chars().filter(|c| c.is_alphabetic()).collect();
        if core.chars().count() == 1 {
            initials.push_str(&core.to_ascii_uppercase());
        } else if core.chars().count() > 1 {
            // A full given name is not an initials expansion context.
            return String::new();
        }
    }
    initials
}

fn strip_honorific_words(text: &str) -> String {
    const HONORIFICS: &[&str] = &["dr", "mr", "mrs", "ms", "miss", "prof", "professor"];
    text.split_whitespace()
        .filter(|word| {
            let core: String = word.chars().filter(|c| c.is_alphanumeric()).collect();
            let core = core.to_lowercase();
            !(core.chars().count() > 1 && HONORIFICS.contains(&core.as_str()))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn strip_diacritics(value: &str) -> String {
    value
        .nfkd()
        .filter(|ch| !unicode_normalization::char::is_combining_mark(*ch))
        .flat_map(|ch| match ch {
            'ł' | 'Ł' => vec!['l'],
            'đ' | 'Đ' | 'ð' | 'Ð' => vec!['d'],
            'ø' | 'Ø' => vec!['o'],
            'æ' | 'Æ' => vec!['a', 'e'],
            'œ' | 'Œ' => vec!['o', 'e'],
            'ß' => vec!['s', 's'],
            'þ' | 'Þ' => vec!['t', 'h'],
            'ı' => vec!['i'],
            other => vec![other],
        })
        .collect()
}

fn tokenize(text: &str) -> Vec<String> {
    let folded = strip_diacritics(text).to_lowercase();

    let mut raw = Vec::new();
    let mut current = String::new();
    for ch in folded.chars() {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            raw.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        raw.push(current);
    }

    let mut tokens = Vec::new();
    let mut initials = String::new();
    for token in raw {
        if token.chars().count() == 1 && token.chars().all(|c| c.is_ascii_alphabetic()) {
            initials.push_str(&token);
        } else {
            if !initials.is_empty() {
                tokens.push(std::mem::take(&mut initials));
            }
            tokens.push(token);
        }
    }
    if !initials.is_empty() {
        tokens.push(initials);
    }
    tokens
}

fn multiset(tokens: &[String]) -> BTreeMap<&str, usize> {
    let mut counts = BTreeMap::new();
    for token in tokens {
        *counts.entry(token.as_str()).or_insert(0) += 1;
    }
    counts
}

fn multiset_equal(a: &[String], b: &[String]) -> bool {
    multiset(a) == multiset(b)
}

fn multiset_subset(a: &[String], b: &[String]) -> bool {
    let a = multiset(a);
    let b = multiset(b);
    a.iter()
        .all(|(token, count)| b.get(token).is_some_and(|bc| bc >= count))
}

fn tokens_equivalent(a: &[String], b: &[String]) -> bool {
    if multiset_equal(a, b) {
        return true;
    }
    let a_set: BTreeSet<String> = a.iter().cloned().collect();
    let b_set: BTreeSet<String> = b.iter().cloned().collect();
    let a_adjusted = normalize_particles(a, &b_set);
    let b_adjusted = normalize_particles(b, &a_set);
    multiset_equal(&a_adjusted, b)
        || multiset_equal(a, &b_adjusted)
        || multiset_equal(&a_adjusted, &b_adjusted)
}

fn normalize_particles(tokens: &[String], other: &BTreeSet<String>) -> Vec<String> {
    const PARTICLES: &[&str] = &[
        "della", "delle", "degli", "del", "de", "la", "le", "les", "van", "von", "der", "den",
        "da", "das", "di", "du", "dos", "el", "al", "st", "mc", "mac",
    ];

    let mut current = tokens.to_vec();
    for _ in 0..3 {
        let mut changed = false;
        let mut next = Vec::new();
        for token in &current {
            if let Some(parts) = split_token(token, other, 0) {
                next.extend(parts);
                changed = true;
            } else {
                next.push(token.clone());
            }
        }

        let mut joined = Vec::new();
        let mut index = 0;
        while index < next.len() {
            if index + 1 < next.len() && PARTICLES.iter().any(|particle| *particle == next[index]) {
                let joined_token = format!("{}{}", next[index], next[index + 1]);
                if other.contains(&joined_token) {
                    joined.push(joined_token);
                    index += 2;
                    changed = true;
                    continue;
                }
            }
            joined.push(next[index].clone());
            index += 1;
        }

        current = joined;
        if !changed {
            break;
        }
    }
    current
}

fn split_token(token: &str, other: &BTreeSet<String>, depth: usize) -> Option<Vec<String>> {
    const PARTICLES: &[&str] = &[
        "della", "delle", "degli", "del", "de", "la", "le", "les", "van", "von", "der", "den",
        "da", "das", "di", "du", "dos", "el", "al", "st", "mc", "mac",
    ];
    if depth > 3 {
        return None;
    }
    for particle in PARTICLES {
        if !token.starts_with(particle) || token.len() <= particle.len() {
            continue;
        }
        let rest = &token[particle.len()..];
        if rest.len() < 2 {
            continue;
        }
        if other.contains(rest) {
            return Some(vec![(*particle).to_string(), rest.to_string()]);
        }
        if let Some(mut parts) = split_token(rest, other, depth + 1) {
            let mut out = vec![(*particle).to_string()];
            out.append(&mut parts);
            return Some(out);
        }
    }
    None
}

pub(crate) fn select_match<'a>(input: &ParsedName, candidates: &'a [Candidate]) -> Selection<'a> {
    let mut exact: Vec<&Candidate> = Vec::new();
    let mut superset: Vec<&Candidate> = Vec::new();

    for candidate in candidates {
        if !qualifier_matches(input, &candidate.parsed) {
            continue;
        }
        if tokens_equivalent(&input.tokens, &candidate.parsed.tokens) {
            exact.push(candidate);
        } else if candidate.is_personal()
            && multiset_subset(&input.tokens, &candidate.parsed.tokens)
            && !candidate.parsed.tokens.is_empty()
            && !input.surname_tokens.is_empty()
            && tokens_equivalent(&input.surname_tokens, &candidate.parsed.surname_tokens)
        {
            superset.push(candidate);
        }
    }

    let exact = if let Some(dates) = input.dates {
        let had_exact = !exact.is_empty();
        let filtered: Vec<&Candidate> = exact
            .iter()
            .copied()
            .filter(|candidate| dates_match(dates, candidate.parsed.dates))
            .collect();
        if filtered.is_empty() && had_exact {
            // The name matched but no date-compatible candidate remains.
            // Treat this as ambiguous rather than silently ignoring the dates.
            let mut fallback = exact;
            fallback.sort_by(|a, b| a.heading.cmp(&b.heading));
            return Selection::Ambiguous(fallback);
        }
        filtered
    } else {
        exact
    };

    let superset = if let Some(dates) = input.dates {
        superset
            .into_iter()
            .filter(|candidate| dates_match(dates, candidate.parsed.dates))
            .collect()
    } else {
        superset
    };

    let exact_by_uri = best_by_uri(&exact);
    let superset_by_uri = best_by_uri(&superset);

    if exact_by_uri.is_empty() {
        if superset_by_uri.is_empty() {
            return Selection::NotFound;
        }
        return Selection::Ambiguous(superset_by_uri.into_values().collect());
    }

    if exact_by_uri.len() == 1 {
        let (uri, candidate) = exact_by_uri.iter().next().expect("one exact candidate");
        let input_dates = input.dates;
        let conflicting_superset = superset_by_uri.iter().any(|(other_uri, other)| {
            other_uri != uri
                && input_dates.is_none_or(|dates| dates_match(dates, other.parsed.dates))
        });
        if conflicting_superset {
            let superset_max = superset_by_uri
                .values()
                .map(|candidate| candidate.contributions)
                .max()
                .unwrap_or(0);
            if candidate.contributions >= 20 && candidate.contributions >= 10 * superset_max.max(1)
            {
                return Selection::Matched(candidate);
            }
            let mut all: Vec<&Candidate> = exact_by_uri
                .into_values()
                .chain(superset_by_uri.into_values())
                .collect();
            all.sort_by(|a, b| a.heading.cmp(&b.heading));
            return Selection::Ambiguous(all);
        }
        return Selection::Matched(candidate);
    }

    if let Some(candidate) = pick_by_usage(exact_by_uri.values().copied()) {
        return Selection::Matched(candidate);
    }

    let mut all: Vec<&Candidate> = exact_by_uri
        .into_values()
        .chain(superset_by_uri.into_values())
        .collect();
    all.sort_by(|a, b| a.heading.cmp(&b.heading));
    Selection::Ambiguous(all)
}

fn pick_by_usage<'a>(candidates: impl Iterator<Item = &'a Candidate>) -> Option<&'a Candidate> {
    let mut ranked: Vec<&Candidate> = candidates.collect();
    ranked.sort_by_key(|candidate| std::cmp::Reverse(candidate.contributions));
    let top = *ranked.first()?;
    if top.contributions < 20 {
        return None;
    }
    let second = ranked
        .get(1)
        .map(|candidate| candidate.contributions)
        .unwrap_or(0);
    if top.contributions >= 10 * second.max(1) {
        Some(top)
    } else {
        None
    }
}

fn qualifier_matches(input: &ParsedName, candidate: &ParsedName) -> bool {
    match (&input.qualifier, &candidate.qualifier) {
        (None, None) => true,
        (Some(a), Some(b)) => multiset_equal(a, b),
        _ => false,
    }
}

fn dates_match(input: DateRange, candidate: Option<DateRange>) -> bool {
    if input.start.is_none() && input.end.is_none() {
        return true;
    }
    let Some(candidate) = candidate else {
        return false;
    };
    if let Some(start) = input.start
        && candidate.start != Some(start)
    {
        return false;
    }
    if let Some(end) = input.end
        && candidate.end != Some(end)
    {
        return false;
    }
    true
}

fn best_by_uri<'a>(candidates: &[&'a Candidate]) -> BTreeMap<String, &'a Candidate> {
    let mut best: BTreeMap<String, &'a Candidate> = BTreeMap::new();
    for candidate in candidates {
        best.entry(candidate.uri.clone())
            .and_modify(|current| {
                if candidate_rank(candidate) < candidate_rank(current) {
                    *current = candidate;
                }
            })
            .or_insert(candidate);
    }
    best
}

fn candidate_rank(candidate: &Candidate) -> (bool, bool, usize) {
    (
        candidate.parsed.expansion,
        candidate.parsed.qualifier.is_some(),
        candidate.heading.len(),
    )
}

pub(crate) fn to_match(candidate: &Candidate) -> AuthorityMatch {
    AuthorityMatch {
        heading: candidate.heading.clone(),
        uri: candidate.uri.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(heading: &str, uri: &str) -> Candidate {
        candidate_with_usage(heading, uri, 0)
    }

    fn candidate_with_usage(heading: &str, uri: &str, contributions: u64) -> Candidate {
        Candidate::new(
            heading.to_string(),
            uri.to_string(),
            vec!["PersonalName".to_string()],
            contributions,
        )
    }

    fn matched_heading(input: &str, candidates: &[Candidate]) -> Option<String> {
        let input = parse_name_text(input, false);
        match select_match(&input, candidates) {
            Selection::Matched(candidate) => Some(candidate.heading.clone()),
            _ => None,
        }
    }

    #[test]
    fn tokenizes_initials_and_diacritics() {
        assert_eq!(tokenize("J. R. R. Tolkien"), vec!["jrr", "tolkien"]);
        assert_eq!(tokenize("C. J. Cherryh"), vec!["cj", "cherryh"]);
        assert_eq!(tokenize("Stanisław Lem"), vec!["stanislaw", "lem"]);
        assert_eq!(
            tokenize("Ursula K. Le Guin"),
            vec!["ursula", "k", "le", "guin"]
        );
    }

    #[test]
    fn strips_dates_but_keeps_qualifiers() {
        assert_eq!(strip_heading_dates("Twain, Mark, 1835-1910"), "Twain, Mark");
        assert_eq!(
            strip_heading_dates("King, Martin Luther, Jr., 1929-1968"),
            "King, Martin Luther, Jr."
        );
        assert_eq!(
            strip_heading_dates("Twain, Mark, 1835-1910 (Spirit)"),
            "Twain, Mark (Spirit)"
        );
    }

    #[test]
    fn matches_inverted_and_natural_order() {
        let candidates = vec![candidate("Asimov, Isaac, 1920-1992", "n1")];
        assert_eq!(
            matched_heading("Isaac Asimov", &candidates).as_deref(),
            Some("Asimov, Isaac, 1920-1992")
        );
        assert_eq!(
            matched_heading("Asimov, Isaac", &candidates).as_deref(),
            Some("Asimov, Isaac, 1920-1992")
        );
    }

    #[test]
    fn matches_initials_and_particles() {
        let cherryh = vec![candidate("Cherryh, C. J.", "n2")];
        assert_eq!(
            matched_heading("CJ Cherryh", &cherryh).as_deref(),
            Some("Cherryh, C. J.")
        );

        let leguin = vec![candidate("Le Guin, Ursula K., 1929-2018", "n3")];
        assert_eq!(
            matched_heading("Ursula K. LeGuin", &leguin).as_deref(),
            Some("Le Guin, Ursula K., 1929-2018")
        );
    }

    #[test]
    fn strips_full_name_expansion() {
        let candidates = vec![candidate(
            "Tolkien, J. R. R. (John Ronald Reuel), 1892-1973",
            "n4",
        )];
        assert_eq!(
            matched_heading("J. R. R. Tolkien", &candidates).as_deref(),
            Some("Tolkien, J. R. R. (John Ronald Reuel), 1892-1973")
        );
    }

    #[test]
    fn single_word_expansion_after_initial_matches() {
        let candidates = vec![candidate("Shankar, R. (Ramamurti)", "n5")];
        assert_eq!(
            matched_heading("Shankar, R.", &candidates).as_deref(),
            Some("Shankar, R. (Ramamurti)")
        );
    }

    #[test]
    fn ambiguous_common_name_is_not_guessed() {
        let candidates = vec![
            candidate("Clemens, Samuel Langhorne, 1835-1910", "n6"),
            candidate("Clemens, Samuel, approximately 1770-1805", "n7"),
        ];
        let input = parse_name_text("Clemens, Samuel", false);
        assert!(matches!(
            select_match(&input, &candidates),
            Selection::Ambiguous(_)
        ));
    }

    #[test]
    fn qualified_candidate_is_not_used_without_qualifier() {
        let candidates = vec![
            candidate("Twain, Mark, 1835-1910", "n8"),
            candidate("Twain, Mark, 1835-1910 (Spirit)", "n9"),
        ];
        assert_eq!(
            matched_heading("Twain, Mark", &candidates).as_deref(),
            Some("Twain, Mark, 1835-1910")
        );
    }

    #[test]
    fn dates_disambiguate_same_name() {
        let candidates = vec![
            candidate("Gogh, Vincent van, 1853-1890", "n10"),
            candidate("Gogh, Vincent van, 1820-1888", "n11"),
        ];
        assert_eq!(
            matched_heading("Vincent van Gogh, 1853-1890", &candidates).as_deref(),
            Some("Gogh, Vincent van, 1853-1890")
        );
    }

    #[test]
    fn hyphenated_surname_is_not_a_middle_name() {
        let candidates = vec![
            candidate("Crichton-Stuart, Michael", "n12"),
            candidate("Crichton, Michael, 1942-2008", "n13"),
        ];
        assert_eq!(
            matched_heading("Michael Crichton", &candidates).as_deref(),
            Some("Crichton, Michael, 1942-2008")
        );
    }

    #[test]
    fn usage_disambiguates_prolific_names() {
        let candidates = vec![
            candidate_with_usage("Adams, Douglas", "n14", 2),
            candidate_with_usage("Adams, Douglas, 1952-2001", "n15", 52),
        ];
        assert_eq!(
            matched_heading("Douglas Adams", &candidates).as_deref(),
            Some("Adams, Douglas, 1952-2001")
        );
    }

    #[test]
    fn usage_can_break_exact_vs_superset_tie() {
        let candidates = vec![
            candidate_with_usage("Erikson, Steven", "n16", 29),
            candidate_with_usage("Erikson, Steven A., 1941-", "n17", 1),
        ];
        assert_eq!(
            matched_heading("Erikson, Steven", &candidates).as_deref(),
            Some("Erikson, Steven")
        );
    }

    #[test]
    fn detects_title_suffixes() {
        assert!(has_title_suffix(
            "Tolkien, J. R. R. (John Ronald Reuel), 1892-1973. Return of the king"
        ));
        assert!(!has_title_suffix(
            "Tolkien, J. R. R. (John Ronald Reuel), 1892-1973"
        ));
    }

    #[test]
    fn matches_corporate_names() {
        let candidates = vec![Candidate::new(
            "United States. Department of Agriculture".to_string(),
            "n18".to_string(),
            vec!["CorporateName".to_string()],
            0,
        )];
        assert_eq!(
            matched_heading("United States Department of Agriculture", &candidates).as_deref(),
            Some("United States. Department of Agriculture")
        );
    }

    #[test]
    fn corporate_place_qualifier_is_not_an_expansion() {
        let candidates = vec![Candidate::new(
            "Democratic Party (Concord, N.H.)".to_string(),
            "n19".to_string(),
            vec!["CorporateName".to_string()],
            0,
        )];
        let input = parse_name_text("Democratic Party", false);
        assert!(matches!(
            select_match(&input, &candidates),
            Selection::NotFound
        ));
    }

    #[test]
    fn spirit_qualifier_after_initial_is_not_an_expansion() {
        let candidates = vec![candidate("Doe, J. (Spirit)", "n20")];
        let input = parse_name_text("Doe, J.", false);
        assert!(matches!(
            select_match(&input, &candidates),
            Selection::NotFound
        ));
    }

    #[test]
    fn honorifics_are_handled_symmetrically() {
        let seuss = vec![candidate("Seuss, Dr.", "n21")];
        assert_eq!(
            matched_heading("Dr. Seuss", &seuss).as_deref(),
            Some("Seuss, Dr.")
        );

        let smith = vec![candidate("Smith, D. R.", "n22")];
        assert_eq!(
            matched_heading("D. R. Smith", &smith).as_deref(),
            Some("Smith, D. R.")
        );
    }

    #[test]
    fn parses_common_lc_date_forms() {
        assert_eq!(
            parse_name_text("Smith, John, 1950–2000", false).dates,
            Some(DateRange {
                start: Some(1950),
                end: Some(2000)
            })
        );
        assert_eq!(
            parse_name_text("Smith, John, 1950 - 2000", false).dates,
            Some(DateRange {
                start: Some(1950),
                end: Some(2000)
            })
        );
        assert_eq!(
            parse_name_text("Smith, John, active 19th century", false).dates,
            Some(DateRange {
                start: None,
                end: None
            })
        );
        assert_eq!(
            parse_name_text("Plato, 427?-347 B.C.", false).dates,
            Some(DateRange {
                start: Some(427),
                end: Some(347)
            })
        );
    }

    #[test]
    fn dated_input_does_not_accept_undated_candidate() {
        let candidates = vec![
            candidate_with_usage("Smith, John", "n23", 100),
            candidate_with_usage("Smith, John, 1950-2000", "n24", 5),
        ];
        let input = parse_name_text("Smith, John, 1950-2000", false);
        match select_match(&input, &candidates) {
            Selection::Matched(candidate) => assert_eq!(candidate.uri, "n24"),
            other => panic!("expected dated match, got {other:?}"),
        }
    }
}
