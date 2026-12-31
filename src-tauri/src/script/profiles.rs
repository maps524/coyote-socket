//! Script behavior profiles: named, switchable sets of per-axis offset,
//! pattern shape/speed/blend, global offset, seek ease and the two pattern
//! switches.
//!
//! The live fields of [`ScriptSettings`] are the active profile's working
//! copy. [`sync_active`] writes them back after every edit, so a profile
//! keeps the user's changes; switching loads the other profile's values into
//! the live fields (and is a discrete jump, so the player eases).

use super::pattern::PatternKind;
use crate::settings::{ScriptAxisSettings, ScriptProfile, ScriptSettings};

pub const MFP: &str = "MFP";

fn axis(pattern: PatternKind, speed: f64, blend: f64, offset_ms: f64) -> ScriptAxisSettings {
    ScriptAxisSettings { pattern, pattern_speed: speed, pattern_blend: blend, offset_ms, ..Default::default() }
}

fn profile(name: &str, description: &str, axes: &[(&str, ScriptAxisSettings)]) -> ScriptProfile {
    ScriptProfile {
        name: name.into(),
        description: description.into(),
        axes: axes.iter().map(|(a, s)| (a.to_string(), s.clone())).collect(),
        ..Default::default()
    }
}

/// The profiles a fresh install starts with. "MFP" (first) is the default.
pub fn builtin_profiles() -> Vec<ScriptProfile> {
    use PatternKind::*;
    vec![
        profile(
            MFP,
            "MultiFunPlayer-style: a pattern ready on every axis, surge and sway fully patterned.",
            &[
                ("L0", axis(Saw, 16.0, 0.0, 0.0)),
                ("L1", axis(Triangle, 6.0, 1.0, 0.0)),
                ("L2", axis(Saw, 10.0, 1.0, 0.0)),
                ("R0", axis(Sine, 1.0, 0.0, 0.0)),
                ("R1", axis(Triangle, 1.0, 0.0, -100.0)),
                ("R2", axis(Sine, 16.0, 0.0, 0.0)),
            ],
        ),
        profile("Script pure", "Scripts exactly as written: no patterns, no offsets.", &[]),
        profile(
            "Drift",
            "A slow sine wanders under the stroke script, so long sections feel less mechanical.",
            &[("L0", axis(Sine, 0.5, 0.25, 0.0)), ("R2", axis(Sine, 0.3, 0.2, 0.0))],
        ),
        profile(
            "Pulse",
            "A light once-a-second square beat over the stroke script, for a rhythmic accent.",
            &[("L0", axis(Square, 4.0, 0.15, 0.0))],
        ),
    ]
}

pub fn builtin(name: &str) -> Option<ScriptProfile> {
    builtin_profiles().into_iter().find(|p| p.name.eq_ignore_ascii_case(name))
}

fn index_of(s: &ScriptSettings, name: &str) -> Option<usize> {
    s.profiles.iter().position(|p| p.name.eq_ignore_ascii_case(name))
}

fn snapshot(s: &ScriptSettings, name: &str, description: &str) -> ScriptProfile {
    ScriptProfile {
        name: name.into(),
        description: description.into(),
        global_offset_ms: s.global_offset_ms,
        axes: s.axes.clone(),
        seek_ease_ms: s.seek_ease_ms,
        patterns_while_paused: s.patterns_while_paused,
        patterns_without_script: s.patterns_without_script,
    }
}

fn load(s: &mut ScriptSettings, p: &ScriptProfile) {
    s.active_profile = p.name.clone();
    s.global_offset_ms = p.global_offset_ms;
    s.axes = p.axes.clone();
    s.seek_ease_ms = p.seek_ease_ms;
    s.patterns_while_paused = p.patterns_while_paused;
    s.patterns_without_script = p.patterns_without_script;
}

/// Install the built-in profiles on first run (activating "MFP") and make
/// sure the active profile exists. Returns whether anything changed.
pub fn normalize(s: &mut ScriptSettings) -> bool {
    if s.profiles.is_empty() {
        s.profiles = builtin_profiles();
        let first = s.profiles[0].clone();
        load(s, &first);
        return true;
    }
    if index_of(s, &s.active_profile).is_none() {
        let first = s.profiles[0].clone();
        load(s, &first);
        return true;
    }
    false
}

/// Write the live behavior fields back into the active profile.
pub fn sync_active(s: &mut ScriptSettings) {
    if let Some(i) = index_of(s, &s.active_profile) {
        let description = s.profiles[i].description.clone();
        let name = s.profiles[i].name.clone();
        s.profiles[i] = snapshot(s, &name, &description);
    }
}

pub fn select(s: &mut ScriptSettings, name: &str) -> Result<(), String> {
    let i = index_of(s, name).ok_or_else(|| format!("no profile named {name}"))?;
    sync_active(s);
    let p = s.profiles[i].clone();
    load(s, &p);
    Ok(())
}

/// Select the `n`th profile, counting from 1 (for "select profile N").
pub fn select_number(s: &mut ScriptSettings, n: usize) -> Result<(), String> {
    let name = s
        .profiles
        .get(n.wrapping_sub(1))
        .map(|p| p.name.clone())
        .ok_or_else(|| format!("there is no profile {n}"))?;
    select(s, &name)
}

/// Next (`dir` > 0) or previous profile, wrapping.
pub fn step(s: &mut ScriptSettings, dir: i32) -> Result<(), String> {
    if s.profiles.is_empty() {
        return Err("no profiles".into());
    }
    let len = s.profiles.len() as i32;
    let i = index_of(s, &s.active_profile).unwrap_or(0) as i32;
    let next = (i + dir.signum()).rem_euclid(len) as usize;
    let name = s.profiles[next].name.clone();
    select(s, &name)
}

/// Save the current behavior as a new profile and make it active.
pub fn create(s: &mut ScriptSettings, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("a profile needs a name".into());
    }
    if index_of(s, name).is_some() {
        return Err(format!("a profile named {name} already exists"));
    }
    sync_active(s);
    let p = snapshot(s, name, "");
    s.profiles.push(p);
    s.active_profile = name.to_string();
    Ok(())
}

pub fn delete(s: &mut ScriptSettings, name: &str) -> Result<(), String> {
    let i = index_of(s, name).ok_or_else(|| format!("no profile named {name}"))?;
    if s.profiles.len() <= 1 {
        return Err("the last profile cannot be deleted".into());
    }
    let was_active = s.profiles[i].name.eq_ignore_ascii_case(&s.active_profile);
    s.profiles.remove(i);
    if was_active {
        let first = s.profiles[0].clone();
        load(s, &first);
    }
    Ok(())
}

/// Put a built-in profile back to its shipped values (and load them, if it
/// is the active one).
pub fn restore(s: &mut ScriptSettings, name: &str) -> Result<(), String> {
    let fresh = builtin(name).ok_or_else(|| format!("{name} is not a built-in profile"))?;
    match index_of(s, name) {
        Some(i) => s.profiles[i] = fresh.clone(),
        None => s.profiles.push(fresh.clone()),
    }
    if fresh.name.eq_ignore_ascii_case(&s.active_profile) {
        load(s, &fresh);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> ScriptSettings {
        let mut s = ScriptSettings::default();
        assert!(normalize(&mut s));
        s
    }

    #[test]
    fn first_run_installs_the_builtins_and_activates_mfp() {
        let s = fresh();
        assert_eq!(s.active_profile, MFP);
        assert_eq!(s.profiles.len(), 4);
        assert_eq!(s.axes["L0"].pattern, PatternKind::Saw);
        assert_eq!(s.axes["L0"].pattern_speed, 16.0);
        assert_eq!(s.axes["L1"].pattern_blend, 1.0);
        assert_eq!(s.axes["R1"].offset_ms, -100.0);
        assert!(!s.patterns_while_paused);
        let mut again = s.clone();
        assert!(!normalize(&mut again), "idempotent");
        assert_eq!(again, s);
    }

    #[test]
    fn edits_persist_into_the_active_profile_and_switching_restores_them() {
        let mut s = fresh();
        s.axes.get_mut("L0").unwrap().pattern_blend = 0.3;
        sync_active(&mut s);
        select(&mut s, "Script pure").unwrap();
        assert!(s.axes.is_empty(), "script pure has no patterns");
        select(&mut s, "mfp").unwrap();
        assert_eq!(s.axes["L0"].pattern_blend, 0.3, "the edit came back with the profile");
        restore(&mut s, MFP).unwrap();
        assert_eq!(s.axes["L0"].pattern_blend, 0.0, "restore puts the shipped value back");
    }

    #[test]
    fn step_wraps_and_select_number_counts_from_one() {
        let mut s = fresh();
        step(&mut s, -1).unwrap();
        assert_eq!(s.active_profile, "Pulse");
        step(&mut s, 1).unwrap();
        assert_eq!(s.active_profile, MFP);
        select_number(&mut s, 3).unwrap();
        assert_eq!(s.active_profile, "Drift");
        assert!(select_number(&mut s, 0).is_err());
        assert!(select_number(&mut s, 9).is_err());
    }

    #[test]
    fn create_and_delete() {
        let mut s = fresh();
        s.global_offset_ms = 40.0;
        create(&mut s, "Mine").unwrap();
        assert_eq!(s.active_profile, "Mine");
        assert!(create(&mut s, "mine").is_err(), "names are unique, case-insensitively");
        select(&mut s, MFP).unwrap();
        assert_eq!(s.global_offset_ms, 40.0, "MFP kept the edit made before saving as Mine");
        delete(&mut s, "Mine").unwrap();
        assert_eq!(s.profiles.len(), 4);
        let mut one = fresh();
        one.profiles.truncate(1);
        assert!(delete(&mut one, MFP).is_err());
    }

    #[test]
    fn a_missing_active_profile_falls_back_to_the_first() {
        let mut s = fresh();
        s.active_profile = "gone".into();
        assert!(normalize(&mut s));
        assert_eq!(s.active_profile, MFP);
    }
}
