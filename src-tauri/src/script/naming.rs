//! Script filename parsing and media-to-script matching.
//!
//! Port of coyote-socket-web `naming.ts`, `normalise.ts` and
//! `resolveNames.ts`.
//!
//! `<stem>.funscript` is the default track; `<stem>.<suffix>.funscript` is a
//! named track (MFP convention: `.surge`, `.twist`, `.pitch`, ...). A dotted
//! name is ambiguous (`movie.part2.funscript` could be the default script for
//! `movie.part2.mp4` or the `part2` track of `movie.mp4`), so each file has up
//! to two readings and the media name decides which one applies.
//!
//! Matching is two passes: an exact pass on lowercased stems, then (only if
//! the exact pass found nothing) looser passes that ignore runs of separators
//! (spaces, `_`, `-`) and then also `'`, `(` and `)`. The first loose tier that
//! finds anything wins, and only files sharing the first candidate's spelling
//! are taken, so one video never mixes tracks from two differently spelled
//! script sets.

use std::collections::HashSet;

pub const FUNSCRIPT_EXTENSION: &str = ".funscript";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedScriptName {
    /// Lowercased stem.
    pub stem: String,
    /// Lowercased track suffix, or `None` for the default track.
    pub suffix: Option<String>,
}

/// The final path component, accepting both `/` and `\` separators (a DeoVR
/// path or URL from a headset is not a local path).
pub fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rfind(['/', '\\']) {
        Some(i) => &trimmed[i + 1..],
        None => trimmed,
    }
}

pub fn parse_script_filename(filename: &str) -> Option<ParsedScriptName> {
    let base = basename(filename);
    // Everything below slices `lower` only, so byte offsets stay valid even
    // where lowercasing changes a character's length.
    let lower = base.to_lowercase();
    if !lower.ends_with(FUNSCRIPT_EXTENSION) {
        return None;
    }
    let body = &lower[..lower.len() - FUNSCRIPT_EXTENSION.len()];
    if body.is_empty() {
        return None;
    }
    if let Some(dot) = body.rfind('.') {
        if dot > 0 {
            let candidate = &body[dot + 1..];
            let stem = &body[..dot];
            if !candidate.is_empty() && !stem.is_empty() {
                return Some(ParsedScriptName {
                    stem: stem.to_string(),
                    suffix: Some(candidate.to_string()),
                });
            }
        }
    }
    Some(ParsedScriptName { stem: body.to_string(), suffix: None })
}

/// Every way a parsed name can be read. A suffixed name can also be the
/// default script of media whose own stem contains the dot.
pub fn script_readings(name: &ParsedScriptName) -> Vec<ParsedScriptName> {
    match &name.suffix {
        None => vec![name.clone()],
        Some(sfx) => vec![
            ParsedScriptName { stem: format!("{}.{}", name.stem, sfx), suffix: None },
            name.clone(),
        ],
    }
}

/// Stems a media file can be matched under: the whole lowercased basename,
/// plus the basename without its extension when that extension looks like one
/// (1-5 alphanumerics containing at least one letter, so `clip.2` keeps its
/// number).
pub fn media_stems(media_name: &str) -> Vec<String> {
    let base = basename(media_name).to_lowercase();
    if base.is_empty() {
        return Vec::new();
    }
    let mut stems = vec![base.clone()];
    if let Some(dot) = base.rfind('.') {
        if dot > 0 {
            let ext = &base[dot + 1..];
            let looks_like_ext = (1..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
                && ext.chars().any(|c| c.is_ascii_lowercase());
            if looks_like_ext {
                stems.push(base[..dot].to_string());
            }
        }
    }
    stems
}

fn reading_for(name: &ParsedScriptName, stems: &[String]) -> Option<ParsedScriptName> {
    script_readings(name).into_iter().find(|r| stems.contains(&r.stem))
}

/// Collapse runs of whitespace, `_` and `-` to one space and trim.
pub fn separator_insensitive(stem: &str) -> String {
    collapse(stem, |c| c.is_whitespace() || c == '_' || c == '-')
}

/// As [`separator_insensitive`], plus `'`, `(` and `)`.
pub fn punctuation_insensitive(stem: &str) -> String {
    collapse(stem, |c| c.is_whitespace() || matches!(c, '_' | '-' | '\'' | '(' | ')'))
}

fn collapse(stem: &str, is_sep: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(stem.len());
    let mut in_run = false;
    for c in stem.chars() {
        if is_sep(c) {
            if !in_run {
                out.push(' ');
                in_run = true;
            }
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out.trim().to_string()
}

const NORMALISERS: [fn(&str) -> String; 2] = [separator_insensitive, punctuation_insensitive];

/// One script picked for a media file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedScript {
    /// The candidate's key as given to [`resolve_by_name`] (a full path).
    pub key: String,
    /// Track suffix; `None` is the default track.
    pub suffix: Option<String>,
}

/// Pick the scripts for `media_name` from `candidates` (`(key, filename)`
/// pairs; the filename is what is matched, the key is returned). One script
/// per track: on a clash, the first in (filename, input order) wins, so the
/// same library always resolves the same way.
pub fn resolve_by_name(candidates: &[(String, String)], media_name: &str) -> Vec<ResolvedScript> {
    let mut parsed: Vec<(usize, &str, &str, ParsedScriptName)> = candidates
        .iter()
        .enumerate()
        .filter_map(|(i, (key, filename))| {
            let base = basename(filename);
            parse_script_filename(base).map(|n| (i, key.as_str(), base, n))
        })
        .collect();
    parsed.sort_by(|a, b| a.2.cmp(b.2).then(a.0.cmp(&b.0)));

    let stems = media_stems(media_name);
    let mut resolved = Vec::new();
    let mut taken: HashSet<Option<String>> = HashSet::new();

    for (_, key, _, name) in &parsed {
        if let Some(reading) = reading_for(name, &stems) {
            place(&mut resolved, &mut taken, key, reading.suffix);
        }
    }
    if !resolved.is_empty() {
        return resolved;
    }

    for normalise in NORMALISERS {
        let loose: HashSet<String> = stems
            .iter()
            .map(|s| normalise(s))
            .filter(|f| !f.is_empty())
            .collect();
        if loose.is_empty() {
            continue;
        }
        let candidates: Vec<(&str, ParsedScriptName)> = parsed
            .iter()
            .filter_map(|(_, key, _, name)| {
                script_readings(name)
                    .into_iter()
                    .find(|r| {
                        let f = normalise(&r.stem);
                        !f.is_empty() && loose.contains(&f)
                    })
                    .map(|r| (*key, r))
            })
            .collect();
        let Some(spelling) = candidates.first().map(|(_, r)| r.stem.clone()) else {
            continue;
        };
        for (key, reading) in &candidates {
            if same_spelling(&reading.stem, &spelling, &stems) {
                place(&mut resolved, &mut taken, key, reading.suffix.clone());
            }
        }
        return resolved;
    }
    resolved
}

fn same_spelling(a: &str, b: &str, stems: &[String]) -> bool {
    without_media_extension(a, stems) == without_media_extension(b, stems)
}

fn without_media_extension<'a>(stem: &'a str, stems: &[String]) -> &'a str {
    for candidate in stems {
        if let Some(dot) = candidate.rfind('.') {
            if dot == 0 {
                continue;
            }
            let ext = &candidate[dot..];
            if let Some(s) = stem.strip_suffix(ext) {
                return s;
            }
        }
    }
    stem
}

fn place(
    resolved: &mut Vec<ResolvedScript>,
    taken: &mut HashSet<Option<String>>,
    key: &str,
    suffix: Option<String>,
) {
    if taken.contains(&suffix) {
        return;
    }
    taken.insert(suffix.clone());
    resolved.push(ResolvedScript { key: key.to_string(), suffix });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(names: &[&str]) -> Vec<(String, String)> {
        names.iter().map(|n| (format!("X:\\s\\{n}"), n.to_string())).collect()
    }

    fn resolve(names: &[&str], media: &str) -> Vec<(String, Option<String>)> {
        resolve_by_name(&files(names), media)
            .into_iter()
            .map(|r| (basename(&r.key).to_string(), r.suffix))
            .collect()
    }

    #[test]
    fn parses_default_and_suffixed_names() {
        assert_eq!(
            parse_script_filename("CH-Hyper-Bounce.funscript"),
            Some(ParsedScriptName { stem: "ch-hyper-bounce".into(), suffix: None })
        );
        assert_eq!(
            parse_script_filename("E:\\scripts\\Movie.Pitch.FUNSCRIPT"),
            Some(ParsedScriptName { stem: "movie".into(), suffix: Some("pitch".into()) })
        );
        assert_eq!(parse_script_filename("movie.mp4"), None);
        assert_eq!(parse_script_filename(".funscript"), None);
    }

    #[test]
    fn media_stems_drop_only_extension_shaped_suffixes() {
        assert_eq!(media_stems("C:\\v\\Movie.MP4"), vec!["movie.mp4", "movie"]);
        assert_eq!(media_stems("clip.2"), vec!["clip.2"]);
        assert_eq!(media_stems("https://host/x/a%20b.mkv"), vec!["a%20b.mkv", "a%20b"]);
    }

    #[test]
    fn exact_stem_match_with_all_tracks() {
        let r = resolve(
            &["movie.funscript", "movie.pitch.funscript", "movie.twist.funscript", "other.funscript"],
            "D:\\videos\\movie.mp4",
        );
        assert_eq!(
            r,
            vec![
                ("movie.funscript".into(), None),
                ("movie.pitch.funscript".into(), Some("pitch".into())),
                ("movie.twist.funscript".into(), Some("twist".into())),
            ]
        );
    }

    #[test]
    fn matching_is_case_insensitive() {
        let r = resolve(&["CH-Hyper-Bounce.funscript"], "ch-hyper-bounce.MP4");
        assert_eq!(r, vec![("CH-Hyper-Bounce.funscript".into(), None)]);
    }

    #[test]
    fn dotted_media_name_takes_the_whole_name_as_default() {
        let r = resolve(&["movie.part2.funscript"], "movie.part2.mp4");
        assert_eq!(r, vec![("movie.part2.funscript".into(), None)]);
        // ...and the same file is the `part2` track of `movie.mp4`.
        let r = resolve(&["movie.part2.funscript"], "movie.mp4");
        assert_eq!(r, vec![("movie.part2.funscript".into(), Some("part2".into()))]);
    }

    #[test]
    fn movie_mp4_funscript_is_a_default_script() {
        let r = resolve(&["movie.mp4.funscript"], "movie.mp4");
        assert_eq!(r, vec![("movie.mp4.funscript".into(), None)]);
    }

    #[test]
    fn normalised_pass_ignores_separators_only_when_exact_fails() {
        let r = resolve(&["CH Hyper_Bounce.funscript", "ch hyper_bounce.pitch.funscript"], "CH-Hyper-Bounce.mp4");
        assert_eq!(
            r,
            vec![
                ("CH Hyper_Bounce.funscript".into(), None),
                ("ch hyper_bounce.pitch.funscript".into(), Some("pitch".into())),
            ],
            "case differences are the same spelling"
        );
        // An exact hit suppresses the loose pass entirely.
        let r = resolve(&["a-b.funscript", "a b.pitch.funscript"], "a-b.mp4");
        assert_eq!(r, vec![("a-b.funscript".into(), None)]);
    }

    #[test]
    fn loose_pass_does_not_mix_two_spellings() {
        // Both are separator-equivalent to the media, but they are spelled
        // differently from each other: only the first spelling's set is taken.
        let r = resolve(&["a_b.funscript", "a b.pitch.funscript", "a_b.twist.funscript"], "a-b.mp4");
        assert_eq!(
            r,
            vec![("a b.pitch.funscript".into(), Some("pitch".into()))],
            "first candidate in filename order is `a b.pitch`; `a_b.*` is a different spelling"
        );
    }

    #[test]
    fn punctuation_tier_is_a_last_resort() {
        let r = resolve(&["Dont Stop (Remix).funscript"], "Don't Stop Remix.mp4");
        assert!(r.is_empty(), "apostrophe removal joins letters, so this differs: {r:?}");
        let r = resolve(&["Dont Stop (Remix).funscript"], "Dont Stop - Remix.mp4");
        assert_eq!(r, vec![("Dont Stop (Remix).funscript".into(), None)]);
    }

    #[test]
    fn one_file_per_track_deterministically() {
        let names = ["movie.Pitch.funscript", "movie.pitch.funscript"];
        let forward = resolve(&names, "movie.mp4");
        let mut rev = names;
        rev.reverse();
        assert_eq!(resolve(&rev, "movie.mp4"), forward);
        assert_eq!(forward.len(), 1);
    }

    #[test]
    fn ignores_other_media_and_non_scripts() {
        assert!(resolve(&["other.funscript", "movie.mp4", "notes.txt"], "movie.mp4").is_empty());
    }

    #[test]
    fn same_filename_in_two_folders_prefers_the_first_folder() {
        let c = vec![
            ("A:\\one\\m.funscript".to_string(), "m.funscript".to_string()),
            ("B:\\two\\m.funscript".to_string(), "m.funscript".to_string()),
        ];
        let r = resolve_by_name(&c, "m.mp4");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].key, "A:\\one\\m.funscript");
    }
}
