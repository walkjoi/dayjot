//! Lexical search over the FTS index. The `MATCH` expression is built exactly
//! like `buildFtsMatch` (`packages/core/src/indexing/search-query.ts`) and
//! ranking matches the desktop's palette search (`filtered-search.ts`): exact,
//! prefix, and all-terms title matches lead, then title-boosted bm25 with the
//! same column weights, pinned, recency, and `path`. Folded title recall
//! matches each term at a title word start — except terms in unsegmented
//! scripts, which match anywhere: FTS5's `unicode61` tokenizer cannot match
//! part of an uninterrupted CJK title (`titleRecallNeedles` in
//! `search-query.ts` is the TS twin). Bodies in those scripts get the same
//! substring recall (`buildSubstringMatchSql`). The CLI adds its privacy filter
//! (`notes.is_private = 0`) and FTS5 `snippet()`.

use rusqlite::types::Value;
use rusqlite::{params_from_iter, Connection};

use crate::error::CliError;
use crate::keys::contains_unsegmented_script;

/// Build an FTS5 `MATCH` expression from a free-text query, or `None` when
/// there is nothing to search. Every whitespace-split term is double-quoted
/// (embedded quotes doubled) so user input is matched literally — operators
/// like `AND`/`*` can't change the query's meaning or raise syntax errors.
pub fn build_fts_match(query: &str) -> Option<String> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect();
    if terms.is_empty() {
        return None;
    }
    Some(terms.join(" "))
}

/// One search result row.
#[derive(Debug)]
pub struct SearchHit {
    pub path: String,
    pub title: String,
    /// FTS5 `snippet()` over the indexed plain-text body, or a plain excerpt
    /// around a substring match.
    pub snippet: String,
    /// Title-boosted bm25 score (more negative = better); `0` for title-only
    /// and substring hits.
    pub score: f64,
}

/// The `instr` needles for title recall, one per folded query term — the twin
/// of `titleRecallNeedles` (`search-query.ts`). Matched against
/// `' ' || notes.title_key`: terms in space-delimited scripts carry a leading
/// space so they only match at word starts (`car` finds `Car log`, not
/// `Oscar party`), while unsegmented-script terms match anywhere.
fn title_recall_needles(title_key: &str) -> Vec<String> {
    title_key
        .split_whitespace()
        .map(|term| {
            if contains_unsegmented_script(term) {
                term.to_owned()
            } else {
                format!(" {term}")
            }
        })
        .collect()
}

/// The palette search's bm25 column weights (`filtered-search.ts`): path
/// unranked, title boosted 10× over body. Must stay in lockstep.
const RANK_EXPR: &str = "bm25(search_fts, 0, 10.0, 1.0)";

/// Characters of body text kept before a substring match, and in the whole
/// excerpt. Mirrors `search-query.ts`.
const EXCERPT_LEAD: usize = 20;
const EXCERPT_LENGTH: usize = 60;

/// Ranked, private-excluded search mirroring the desktop palette ordering
/// (`filtered-search.ts`): exact, prefix, and all-terms title matches first,
/// then title-boosted bm25, pinned and recency tiebreakers, then `path`. A
/// materialized CTE runs MATCH once because SQLite rejects it beneath a plain
/// OR and otherwise flattens a derived FTS join into one scan per note. The
/// LEFT JOINs admit rows FTS can't match, which score `0`: title-recall-only
/// rows (empty snippet) and substring matches in unsegmented scripts, the twin
/// of `buildSubstringMatchSql` (`search-query.ts`): `天气` inside
/// `今天天气很好`, with the query's other terms still matched by FTS. The caller re-checks each hit's file
/// frontmatter (the index row may lag a just-flagged note).
pub fn search_index(
    conn: &Connection,
    match_expr: &str,
    title_key: &str,
    limit: usize,
) -> Result<Vec<SearchHit>, CliError> {
    let needles = title_recall_needles(title_key);
    if needles.is_empty() {
        return Ok(Vec::new());
    }
    let title_term_predicate = needles
        .iter()
        .enumerate()
        .map(|(index, _)| format!("instr(' ' || notes.title_key, ?{}) > 0", index + 3))
        .collect::<Vec<String>>()
        .join(" AND ");
    let mut parameters = vec![
        Value::Text(match_expr.to_owned()),
        Value::Text(title_key.to_owned()),
    ];
    parameters.extend(needles.into_iter().map(Value::Text));

    let (unsegmented, segmented): (Vec<&str>, Vec<&str>) = title_key
        .split_whitespace()
        .partition(|term| contains_unsegmented_script(term));
    let mut substring_conditions: Vec<String> = Vec::new();
    // Where the excerpt centers: the first unsegmented term in the body.
    let mut position = "0".to_owned();
    for term in &unsegmented {
        parameters.push(Value::Text((*term).to_owned()));
        let needle = format!("?{}", parameters.len());
        if substring_conditions.is_empty() {
            position = format!("instr(lower(body), {needle})");
        }
        substring_conditions.push(format!("instr(lower(title || ' ' || body), {needle}) > 0"));
    }
    if unsegmented.is_empty() {
        substring_conditions.push("0".to_owned());
    } else if let Some(lexical) = build_fts_match(&segmented.join(" ")) {
        parameters.push(Value::Text(lexical));
        substring_conditions.push(format!("search_fts MATCH ?{}", parameters.len()));
    }
    let substring_predicate = substring_conditions.join(" AND ");

    parameters.push(Value::Integer(limit as i64));
    let limit_parameter = parameters.len();
    let mut statement = conn.prepare(&format!(
        "WITH lexical AS MATERIALIZED (
           SELECT path, snippet(search_fts, 2, '', '', '…', 12) AS snippet,
                  {RANK_EXPR} AS rank
           FROM search_fts
           WHERE search_fts MATCH ?1
         ),
         substring AS MATERIALIZED (
           SELECT path,
                  CASE WHEN {position} > 0 THEN
                    CASE WHEN {position} > {EXCERPT_LEAD} + 1 THEN '…' ELSE '' END
                    || substr(body, max(1, {position} - {EXCERPT_LEAD}), {EXCERPT_LENGTH})
                    || CASE WHEN length(body) >=
                              max(1, {position} - {EXCERPT_LEAD}) + {EXCERPT_LENGTH}
                       THEN '…' ELSE '' END
                  END AS excerpt
           FROM search_fts
           WHERE {substring_predicate}
         )
         SELECT notes.path, notes.title,
                coalesce(lexical.snippet, substring.excerpt, ''), coalesce(lexical.rank, 0)
         FROM notes
         LEFT JOIN lexical ON lexical.path = notes.path
         LEFT JOIN substring ON substring.path = notes.path
         WHERE (lexical.path IS NOT NULL OR substring.path IS NOT NULL OR ({title_term_predicate}))
           AND notes.is_private = 0 AND notes.kind != 'template'
         ORDER BY CASE
                    WHEN notes.title_key = ?2 THEN 0
                    WHEN instr(notes.title_key, ?2) = 1 THEN 1
                    WHEN {title_term_predicate} THEN 2
                    ELSE 3
                  END,
                  coalesce(lexical.rank, 0),
                  notes.is_pinned DESC,
                  notes.mtime DESC,
                  notes.path ASC
         LIMIT ?{limit_parameter}",
    ))?;
    let rows = statement.query_map(params_from_iter(parameters), |row| {
        Ok(SearchHit {
            path: row.get(0)?,
            title: row.get(1)?,
            snippet: row.get(2)?,
            score: row.get(3)?,
        })
    })?;
    let mut hits = Vec::new();
    for row in rows {
        hits.push(row?);
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::{build_fts_match, title_recall_needles};

    /// Parity with `titleRecallNeedles` (`search-query.ts`): space-delimited
    /// terms anchor at word starts (leading space); unsegmented-script terms
    /// match anywhere (no anchor).
    #[test]
    fn needles_match_the_ts_builder() {
        assert_eq!(title_recall_needles("tokyo 東京"), vec![" tokyo", "東京"]);
        assert_eq!(title_recall_needles("car"), vec![" car"]);
        assert_eq!(title_recall_needles(""), Vec::<String>::new());
    }

    /// Parity with `buildFtsMatch` (`search-query.test.ts`) — same inputs,
    /// same expressions, byte for byte.
    #[test]
    fn match_expressions_match_the_ts_builder() {
        assert_eq!(build_fts_match(""), None);
        assert_eq!(build_fts_match("   \t \n "), None);
        assert_eq!(build_fts_match("hello"), Some("\"hello\"".to_string()));
        assert_eq!(
            build_fts_match("cats AND (dogs*)"),
            Some("\"cats\" \"AND\" \"(dogs*)\"".to_string())
        );
        assert_eq!(
            build_fts_match("say \"hi\""),
            Some("\"say\" \"\"\"hi\"\"\"".to_string())
        );
        assert_eq!(
            build_fts_match("  alpha   beta "),
            Some("\"alpha\" \"beta\"".to_string())
        );
    }
}
