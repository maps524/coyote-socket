//! Funscript parsing.
//!
//! Port of coyote-socket-web `src/lib/script/funscript.ts`. A funscript is a
//! JSON file whose only load-bearing field is `actions: [{ at, pos }]`, `at`
//! in milliseconds from media start and `pos` on a 0-100 scale. Files in the
//! wild are messy (unsorted actions, duplicate timestamps, `pos` outside
//! 0-100, `at` as a string, nulls in the array), so parsing is total: it
//! returns a result, never panics, and normalises whatever survives into a
//! shape the sampler can consume without re-checking it.
//!
//! Parsing happens at load time only. The tick path calls
//! [`super::sampler::Sampler::sample`], which cannot fail.

use serde_json::Value;

/// One scripted position. `at` is ms from media start; `pos` is 0-100.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Action {
    pub at: f64,
    pub pos: f64,
}

/// A parsed, normalised funscript.
///
/// Guarantees on `actions`, relied on by the sampler:
///   - sorted ascending by `at`
///   - every `at` strictly greater than the previous (duplicates collapsed)
///   - every `at` finite and >= 0
///   - every `pos` finite and within 0-100
///
/// `inverted` and `range` are carried as the file declared them and **not
/// applied**, for the same reason the web app gives: MFP ignores them too, and
/// applying them would make this player disagree with the authoring tool.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Funscript {
    pub actions: Vec<Action>,
    pub inverted: Option<bool>,
    pub range: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// The bytes are not JSON.
    NotJson,
    /// Valid JSON, but not an object.
    NotAnObject,
    /// An object with no `actions` array.
    MissingActions,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ParseError::NotJson => "not JSON",
            ParseError::NotAnObject => "not a JSON object",
            ParseError::MissingActions => "no `actions` array (not a funscript)",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarningCode {
    Empty,
    Unsorted,
    DuplicateTimestamps,
    PosClamped,
    DroppedActions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Warning {
    pub code: WarningCode,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub script: Funscript,
    pub warnings: Vec<Warning>,
}

const POS_MAX: f64 = 100.0;

/// Parse funscript JSON text. Never panics.
pub fn parse_funscript(text: &str) -> Result<Parsed, ParseError> {
    // Some editors write a UTF-8 BOM, which serde_json rejects.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let raw: Value = serde_json::from_str(text).map_err(|_| ParseError::NotJson)?;
    parse_funscript_value(&raw)
}

/// Parse an already-decoded JSON value. Same contract as [`parse_funscript`].
pub fn parse_funscript_value(raw: &Value) -> Result<Parsed, ParseError> {
    let record = raw.as_object().ok_or(ParseError::NotAnObject)?;
    let raw_actions = record
        .get("actions")
        .and_then(Value::as_array)
        .ok_or(ParseError::MissingActions)?;

    let mut warnings = Vec::new();
    let (actions, dropped, clamped) = normalise_actions(raw_actions, &mut warnings);
    if dropped > 0 {
        warnings.push(Warning { code: WarningCode::DroppedActions, count: dropped });
    }
    if clamped > 0 {
        warnings.push(Warning { code: WarningCode::PosClamped, count: clamped });
    }
    if actions.is_empty() {
        warnings.push(Warning { code: WarningCode::Empty, count: 0 });
    }

    Ok(Parsed {
        script: Funscript {
            actions,
            inverted: record.get("inverted").and_then(Value::as_bool),
            range: record
                .get("range")
                .and_then(Value::as_f64)
                .filter(|r| r.is_finite()),
        },
        warnings,
    })
}

/// Build a `Funscript` from actions already in hand (tests, generators).
/// Runs the same normalisation as parsing.
#[cfg(test)]
pub fn funscript_from_actions(input: &[(f64, f64)]) -> Funscript {
    let values: Vec<Value> = input
        .iter()
        .map(|(at, pos)| serde_json::json!({ "at": at, "pos": pos }))
        .collect();
    let (actions, _, _) = normalise_actions(&values, &mut Vec::new());
    Funscript { actions, ..Default::default() }
}

/// Sort, dedupe, clamp and drop.
///
/// The sort is stable on original file order, and duplicates collapse to the
/// one later in the file (editors append; the later entry is the newer edit).
fn normalise_actions(input: &[Value], warnings: &mut Vec<Warning>) -> (Vec<Action>, usize, usize) {
    let mut dropped = 0usize;
    let mut clamped = 0usize;
    let mut kept: Vec<Action> = Vec::with_capacity(input.len());

    for entry in input {
        let Some(obj) = entry.as_object() else {
            dropped += 1;
            continue;
        };
        let at = obj.get("at").and_then(coerce_number);
        let pos = obj.get("pos").and_then(coerce_number);
        // A negative timestamp has no meaning against a media clock that
        // starts at zero, and an unparseable one has none at all.
        let (Some(at), Some(pos)) = (at, pos) else {
            dropped += 1;
            continue;
        };
        if at < 0.0 {
            dropped += 1;
            continue;
        }
        let mut p = pos;
        if p < 0.0 {
            p = 0.0;
            clamped += 1;
        } else if p > POS_MAX {
            p = POS_MAX;
            clamped += 1;
        }
        kept.push(Action { at, pos: p });
    }

    let unsorted = kept.windows(2).any(|w| w[1].at < w[0].at);
    if unsorted {
        // `sort_by` is stable, so duplicates keep file order and "later in
        // the file wins" below stays well defined.
        kept.sort_by(|a, b| a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal));
        warnings.push(Warning { code: WarningCode::Unsorted, count: kept.len() });
    }

    let mut actions: Vec<Action> = Vec::with_capacity(kept.len());
    let mut duplicates = 0usize;
    for a in kept {
        if let Some(last) = actions.last_mut() {
            if last.at == a.at {
                *last = a;
                duplicates += 1;
                continue;
            }
        }
        actions.push(a);
    }
    if duplicates > 0 {
        warnings.push(Warning { code: WarningCode::DuplicateTimestamps, count: duplicates });
    }
    (actions, dropped, clamped)
}

/// Numbers, and strings that are unambiguously numbers. `""`, `"  "` and
/// booleans are not coerced: that would silently turn junk into `0`.
fn coerce_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                return None;
            }
            t.parse::<f64>().ok().filter(|f| f.is_finite())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ats(p: &Parsed) -> Vec<f64> {
        p.script.actions.iter().map(|a| a.at).collect()
    }

    fn has(p: &Parsed, code: WarningCode) -> Option<usize> {
        p.warnings.iter().find(|w| w.code == code).map(|w| w.count)
    }

    #[test]
    fn parses_a_well_formed_script() {
        let p = parse_funscript(r#"{"actions":[{"at":0,"pos":0},{"at":500,"pos":100}]}"#).unwrap();
        assert_eq!(p.script.actions, vec![Action { at: 0.0, pos: 0.0 }, Action { at: 500.0, pos: 100.0 }]);
        assert!(p.warnings.is_empty());
    }

    #[test]
    fn rejects_non_json_non_object_and_missing_actions() {
        assert_eq!(parse_funscript("not json"), Err(ParseError::NotJson));
        assert_eq!(parse_funscript("[1,2]"), Err(ParseError::NotAnObject));
        assert_eq!(parse_funscript("null"), Err(ParseError::NotAnObject));
        assert_eq!(parse_funscript(r#"{"version":"1.0"}"#), Err(ParseError::MissingActions));
        assert_eq!(parse_funscript(r#"{"actions":{}}"#), Err(ParseError::MissingActions));
    }

    #[test]
    fn tolerates_a_utf8_bom() {
        let p = parse_funscript("\u{feff}{\"actions\":[{\"at\":1,\"pos\":2}]}").unwrap();
        assert_eq!(p.script.actions.len(), 1);
    }

    #[test]
    fn sorts_unsorted_actions_and_says_so() {
        let p = parse_funscript(r#"{"actions":[{"at":300,"pos":1},{"at":100,"pos":2},{"at":200,"pos":3}]}"#).unwrap();
        assert_eq!(ats(&p), vec![100.0, 200.0, 300.0]);
        assert_eq!(has(&p, WarningCode::Unsorted), Some(3));
    }

    #[test]
    fn duplicate_timestamps_collapse_to_the_later_entry_in_the_file() {
        // Out of order AND duplicated: the stable sort must keep file order
        // between the two at=100 entries so the later one (pos 90) wins.
        let p = parse_funscript(
            r#"{"actions":[{"at":200,"pos":5},{"at":100,"pos":10},{"at":100,"pos":90}]}"#,
        )
        .unwrap();
        assert_eq!(p.script.actions, vec![Action { at: 100.0, pos: 90.0 }, Action { at: 200.0, pos: 5.0 }]);
        assert_eq!(has(&p, WarningCode::DuplicateTimestamps), Some(1));
    }

    #[test]
    fn clamps_pos_into_0_100() {
        let p = parse_funscript(r#"{"actions":[{"at":0,"pos":-5},{"at":10,"pos":150}]}"#).unwrap();
        assert_eq!(p.script.actions[0].pos, 0.0);
        assert_eq!(p.script.actions[1].pos, 100.0);
        assert_eq!(has(&p, WarningCode::PosClamped), Some(2));
    }

    #[test]
    fn drops_junk_entries_and_coerces_numeric_strings() {
        let p = parse_funscript(
            r#"{"actions":[null,1,{"at":"50","pos":" 20 "},{"at":"","pos":1},{"at":true,"pos":1},{"at":-1,"pos":1},{"pos":1},{"at":60,"pos":30}]}"#,
        )
        .unwrap();
        assert_eq!(p.script.actions, vec![Action { at: 50.0, pos: 20.0 }, Action { at: 60.0, pos: 30.0 }]);
        assert_eq!(has(&p, WarningCode::DroppedActions), Some(6));
    }

    #[test]
    fn empty_actions_is_valid_but_flagged() {
        let p = parse_funscript(r#"{"actions":[]}"#).unwrap();
        assert!(p.script.actions.is_empty());
        assert_eq!(has(&p, WarningCode::Empty), Some(0));
    }

    #[test]
    fn carries_but_does_not_apply_inverted_and_range() {
        let p = parse_funscript(r#"{"inverted":true,"range":90,"actions":[{"at":0,"pos":10}]}"#).unwrap();
        assert_eq!(p.script.inverted, Some(true));
        assert_eq!(p.script.range, Some(90.0));
        assert_eq!(p.script.actions[0].pos, 10.0, "inverted must not be applied");
    }

    #[test]
    fn output_invariants_hold_for_messy_input() {
        let p = parse_funscript(
            r#"{"actions":[{"at":5,"pos":200},{"at":1,"pos":-3},{"at":5,"pos":7},{"at":3,"pos":50},{"at":1,"pos":4}]}"#,
        )
        .unwrap();
        let a = &p.script.actions;
        for w in a.windows(2) {
            assert!(w[1].at > w[0].at, "strictly increasing");
        }
        for x in a {
            assert!(x.at.is_finite() && x.at >= 0.0);
            assert!((0.0..=100.0).contains(&x.pos));
        }
    }
}
