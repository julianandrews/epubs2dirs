use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde::Deserialize;

use crate::authority::cache::{CacheStore, CachedHit};
use crate::authority::name::{
    Candidate, Selection, has_title_suffix, parse_name_text, select_match, strip_diacritics,
    to_match,
};
use crate::authority::{AuthorityResolver, Resolution};
use crate::metadata::{Author, is_placeholder_name};

const LC_SUGGEST_URL: &str = "https://id.loc.gov/authorities/names/suggest2";
const CACHE_TTL_SECONDS: u64 = 30 * 24 * 60 * 60;
const RESULT_COUNT: &str = "50";
const RATE_INTERVAL: Duration = Duration::from_millis(200);
const MAX_ATTEMPTS: usize = 3;
const USER_AGENT: &str = concat!("epubs2dirs/", env!("CARGO_PKG_VERSION"));

pub struct LocResolver {
    cache_path: Option<PathBuf>,
    cache: CacheStore,
    agent: ureq::Agent,
    last_request: Option<Instant>,
}

impl LocResolver {
    /// `None` uses an in-memory cache only.
    pub fn new(cache_path: Option<PathBuf>) -> anyhow::Result<Self> {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            .timeout_connect(Some(Duration::from_secs(10)))
            .http_status_as_error(false)
            .build();
        let agent: ureq::Agent = config.into();

        // The cache directory is created lazily by `flush`, so dry runs and
        // read-only previews do not touch the filesystem.
        let cache = cache_path
            .as_deref()
            .map(CacheStore::load)
            .unwrap_or_default();

        Ok(Self {
            cache_path,
            cache,
            agent,
            last_request: None,
        })
    }

    fn lookup(&mut self, query: &str, search_type: &str) -> anyhow::Result<Vec<CachedHit>> {
        let cache_key = format!("names|{search_type}|{RESULT_COUNT}|{query}");
        if let Some(hits) = self.cache.get(&cache_key, CACHE_TTL_SECONDS) {
            tracing::debug!(query, search_type, "authority cache hit");
            return Ok(hits.to_vec());
        }

        let hits = self.fetch(query, search_type)?;
        self.cache.insert(cache_key, hits.clone());
        Ok(hits)
    }

    fn fetch(&mut self, query: &str, search_type: &str) -> anyhow::Result<Vec<CachedHit>> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            self.wait_for_rate_limit();

            let response = self
                .agent
                .get(LC_SUGGEST_URL)
                .query("q", query)
                .query("searchtype", search_type)
                .query("count", RESULT_COUNT)
                .query("usage", "true")
                .header("User-Agent", USER_AGENT)
                .call();

            match response {
                Ok(mut response) => {
                    let status = response.status().as_u16();
                    if status == 200 {
                        let parsed = response
                            .body_mut()
                            .read_to_string()
                            .context("read LC suggest response")
                            .and_then(|body| parse_suggest_json(&body));
                        match parsed {
                            Ok(hits) => return Ok(hits),
                            Err(err) if attempt < MAX_ATTEMPTS => {
                                let wait = backoff(attempt);
                                tracing::warn!(
                                    query,
                                    search_type,
                                    error = %err,
                                    wait_secs = wait.as_secs(),
                                    "LC suggest response was invalid; retrying"
                                );
                                std::thread::sleep(wait);
                                continue;
                            }
                            Err(err) => return Err(err),
                        }
                    }
                    if (status == 429 || (500..=599).contains(&status)) && attempt < MAX_ATTEMPTS {
                        let retry_after = retry_after(&response);
                        let wait = retry_after.unwrap_or_else(|| backoff(attempt));
                        tracing::warn!(
                            query,
                            search_type,
                            status,
                            wait_secs = wait.as_secs(),
                            "LC suggest request failed; retrying"
                        );
                        std::thread::sleep(wait);
                        continue;
                    }
                    bail!(
                        "LC suggest request failed for query {query:?} ({search_type}): HTTP {status}"
                    );
                }
                Err(err) => {
                    if attempt < MAX_ATTEMPTS {
                        let wait = backoff(attempt);
                        tracing::warn!(
                            query,
                            search_type,
                            error = %err,
                            wait_secs = wait.as_secs(),
                            "LC suggest request failed; retrying"
                        );
                        std::thread::sleep(wait);
                        continue;
                    }
                    return Err(err).with_context(|| {
                        format!("query LC suggest service for {query:?} ({search_type})")
                    });
                }
            }
        }
    }

    fn wait_for_rate_limit(&mut self) {
        if let Some(last) = self.last_request {
            let elapsed = last.elapsed();
            if elapsed < RATE_INTERVAL {
                std::thread::sleep(RATE_INTERVAL - elapsed);
            }
        }
        self.last_request = Some(Instant::now());
    }
}

impl AuthorityResolver for LocResolver {
    fn resolve(&mut self, author: &Author) -> anyhow::Result<Resolution> {
        if is_placeholder_name(&author.name) {
            return Ok(Resolution::NotFound);
        }

        let inputs = input_variants(author);
        let queries = query_variants(author);
        let mut candidates_by_uri: BTreeMap<String, Candidate> = BTreeMap::new();
        let mut ambiguous = Vec::new();

        for query in queries {
            let hits = self.lookup(&query.text, query.search_type)?;
            for hit in hits {
                candidates_by_uri.entry(hit.uri.clone()).or_insert_with(|| {
                    Candidate::new(hit.heading, hit.uri, hit.kinds, hit.contributions)
                });
            }

            let candidates: Vec<Candidate> = candidates_by_uri.values().cloned().collect();
            for input in &inputs {
                match select_match(input, &candidates) {
                    Selection::Matched(candidate) => {
                        tracing::debug!(
                            author = %author.name,
                            query = %query.text,
                            search_type = query.search_type,
                            heading = %candidate.heading,
                            "authority match"
                        );
                        return Ok(Resolution::Matched(to_match(candidate)));
                    }
                    Selection::Ambiguous(matches) => {
                        ambiguous = matches
                            .iter()
                            .map(|candidate| to_match(candidate))
                            .collect();
                    }
                    Selection::NotFound => {}
                }
            }
        }

        if !ambiguous.is_empty() {
            ambiguous.sort_by(|a, b| a.heading.cmp(&b.heading));
            ambiguous.dedup_by(|a, b| a.uri == b.uri);
            ambiguous.truncate(10);
            Ok(Resolution::Ambiguous(ambiguous))
        } else {
            Ok(Resolution::NotFound)
        }
    }

    fn flush(&mut self) -> anyhow::Result<()> {
        self.cache.flush(self.cache_path.as_deref())
    }
}

#[derive(Debug, Clone)]
struct Query {
    text: String,
    search_type: &'static str,
}

fn input_variants(author: &Author) -> Vec<crate::authority::name::ParsedName> {
    let mut texts = Vec::new();
    if let Some(file_as) = author
        .file_as
        .as_deref()
        .filter(|value| !value.trim().is_empty() && !is_placeholder_name(value))
    {
        texts.push(file_as.trim());
    }
    if !author.name.trim().is_empty() {
        texts.push(author.name.trim());
    }

    let mut seen = BTreeSet::new();
    let mut inputs = Vec::new();
    for text in texts {
        if seen.insert(text.to_lowercase()) {
            inputs.push(parse_name_text(text, false));
        }
    }
    inputs
}

fn query_variants(author: &Author) -> Vec<Query> {
    let mut queries = Vec::new();
    let mut seen = BTreeSet::new();

    let mut push = |text: &str, search_type: &'static str, queries: &mut Vec<Query>| {
        let text = text.trim();
        if text.is_empty() || is_placeholder_name(text) {
            return;
        }
        let key = format!("{search_type}|{}", text.to_lowercase());
        if seen.insert(key) {
            queries.push(Query {
                text: text.to_string(),
                search_type,
            });
        }
    };

    if let Some(file_as) = author
        .file_as
        .as_deref()
        .filter(|value| !is_placeholder_name(value))
    {
        push(file_as, "leftanchored", &mut queries);
    }
    push(&author.name, "keyword", &mut queries);

    if let Some(inverted) = invert_name(&author.name) {
        push(&inverted, "leftanchored", &mut queries);
        let ascii = strip_diacritics(&inverted);
        if ascii != inverted {
            push(&ascii, "leftanchored", &mut queries);
        }
        if let Some(expanded) = expand_initials(&inverted)
            && expanded != inverted
        {
            push(&expanded, "leftanchored", &mut queries);
        }
    }

    if let Some(expanded) = expand_initials(&author.name)
        && expanded != author.name
    {
        push(&expanded, "keyword", &mut queries);
    }

    queries
}

fn invert_name(name: &str) -> Option<String> {
    if name.contains(',') {
        return None;
    }
    let tokens: Vec<&str> = name.split_whitespace().filter(|t| !t.is_empty()).collect();
    if tokens.len() < 2 {
        return None;
    }

    let suffix = tokens
        .last()
        .map(|token| token.trim_matches(|c: char| matches!(c, ',' | '.')))
        .map(str::to_lowercase)
        .filter(|token| matches!(token.as_str(), "jr" | "sr" | "ii" | "iii" | "iv"));
    let surname_index = if suffix.is_some() {
        tokens.len().checked_sub(2)?
    } else {
        tokens.len() - 1
    };
    let surname = tokens[surname_index];
    let given = tokens[..surname_index].join(" ");
    if given.is_empty() {
        return None;
    }
    if suffix.is_some() {
        Some(format!("{surname}, {given}, {}", tokens[tokens.len() - 1]))
    } else {
        Some(format!("{surname}, {given}"))
    }
}

fn expand_initials(name: &str) -> Option<String> {
    let tokens: Vec<&str> = name.split_whitespace().collect();
    let mut changed = false;
    let expanded: Vec<String> = tokens
        .into_iter()
        .map(|token| {
            if token.len() >= 2
                && token.len() <= 3
                && token.chars().all(|ch| ch.is_ascii_uppercase())
            {
                changed = true;
                let letters: Vec<String> = token.chars().map(|ch| format!("{ch}.")).collect();
                letters.join(" ")
            } else {
                token.to_string()
            }
        })
        .collect();
    changed.then(|| expanded.join(" "))
}

#[derive(Debug, Deserialize)]
struct SuggestResponse {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    hits: Option<Vec<SuggestHit>>,
}

#[derive(Debug, Deserialize)]
struct SuggestHit {
    #[serde(rename = "aLabel", default)]
    a_label: String,
    #[serde(default)]
    uri: String,
    #[serde(default)]
    contributions: Option<u64>,
    #[serde(default)]
    more: Option<More>,
}

#[derive(Debug, Deserialize)]
struct More {
    #[serde(default)]
    rdftypes: Vec<String>,
}

fn parse_suggest_json(body: &str) -> anyhow::Result<Vec<CachedHit>> {
    let response: SuggestResponse =
        serde_json::from_str(body).context("parse LC suggest response JSON")?;
    if response.q.is_none() {
        bail!("LC suggest response is missing its query field");
    }
    let response_hits = response
        .hits
        .ok_or_else(|| anyhow::anyhow!("LC suggest response is missing its hits field"))?;

    let mut hits = Vec::new();
    for hit in response_hits {
        let heading = hit.a_label.trim().to_string();
        let uri = hit.uri.trim().to_string();
        if heading.is_empty() || uri.is_empty() {
            continue;
        }
        let kinds = hit.more.map(|more| more.rdftypes).unwrap_or_default();
        let personal = kinds.iter().any(|kind| kind == "PersonalName");
        if !is_name_type(&kinds) || (personal && has_title_suffix(&heading)) {
            continue;
        }
        hits.push(CachedHit {
            heading,
            uri,
            kinds,
            contributions: hit.contributions.unwrap_or(0),
        });
    }
    Ok(hits)
}

fn is_name_type(kinds: &[String]) -> bool {
    let has_name = kinds.iter().any(|kind| {
        matches!(
            kind.as_str(),
            "PersonalName" | "CorporateName" | "ConferenceName" | "FamilyName" | "Geographic"
        )
    });
    let has_title = kinds
        .iter()
        .any(|kind| kind == "NameTitle" || kind == "Title");
    has_name && !has_title
}

fn retry_after(response: &ureq::http::Response<ureq::Body>) -> Option<Duration> {
    response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(|seconds| Duration::from_secs(seconds.min(30)))
}

fn backoff(attempt: usize) -> Duration {
    Duration::from_secs(1 << (attempt.saturating_sub(1).min(3)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::Author;

    fn author(name: &str, file_as: Option<&str>) -> Author {
        Author {
            name: name.to_string(),
            file_as: file_as.map(str::to_string),
            roles: vec!["aut".to_string()],
        }
    }

    #[test]
    fn query_variants_cover_initials_and_inversion() {
        let queries = query_variants(&author("CJ Cherryh", None));
        let texts: Vec<&str> = queries.iter().map(|q| q.text.as_str()).collect();
        assert!(texts.contains(&"Cherryh, CJ"));
        assert!(texts.contains(&"Cherryh, C. J."));
    }

    #[test]
    fn query_variants_skip_placeholder_file_as() {
        let queries = query_variants(&author("Stanislaw Lem", Some("Unknown")));
        assert!(!queries.iter().any(|q| q.text == "Unknown"));
        assert!(queries.iter().any(|q| q.text == "Lem, Stanislaw"));
    }

    #[test]
    fn parses_and_filters_suggest_payload() {
        let body = r#"{
            "q": "Twain, Mark",
            "hits": [
                {"aLabel":"Twain, Mark, 1835-1910","uri":"n1","more":{"rdftypes":["PersonalName","Authority"]}},
                {"aLabel":"Twain, Mark, 1835-1910. Tom Sawyer","uri":"n2","more":{"rdftypes":["NameTitle","Authority"]}},
                {"aLabel":"Twain (Musical group)","uri":"n3","more":{"rdftypes":["CorporateName","Authority"]}}
            ]
        }"#;
        let hits = parse_suggest_json(body).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].heading, "Twain, Mark, 1835-1910");
        assert!(hits.iter().all(|h| h.uri != "n2"));
        assert!(parse_suggest_json("not json").is_err());
        assert!(parse_suggest_json(r#"{"q":"x"}"#).is_err());
        assert!(parse_suggest_json(r#"{"hits":[]}"#).is_err());
    }

    #[test]
    fn keeps_corporate_date_abbreviation_candidates() {
        let body = r#"{
            "q": "Smith, John",
            "hits": [
                {"aLabel":"Smith, John, 1950- (St. Louis, Mo.)","uri":"n4","more":{"rdftypes":["CorporateName","Authority"]}}
            ]
        }"#;
        assert_eq!(parse_suggest_json(body).unwrap().len(), 1);
    }

    #[test]
    fn input_variants_include_raw_name_for_dirty_file_as() {
        let inputs = input_variants(&author("Mark Twain", Some("Twain, Mark (Author)")));
        assert_eq!(inputs.len(), 2);
        assert!(inputs.iter().any(|input| input.qualifier.is_none()));
    }

    #[test]
    fn constructing_resolver_does_not_create_cache_directory() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("cache/authorities.json");
        let _resolver = LocResolver::new(Some(path.clone())).unwrap();
        assert!(!path.exists());
        assert!(!path.parent().unwrap().exists());
    }
}
