//! Default gamepad bindings for script actions: MultiFunPlayer's layout.
//!
//! Merged into the user's bindings once (see `upgrade_settings`). An action
//! the user already bound is left alone; a default whose chord is already
//! bound to a different action is skipped and reported as a conflict, so an
//! existing binding is never clobbered or doubled up.
//!
//! Xbox indices (see `gamepad.rs`): A 0, Y 3, LB 4, RB 5, Back 8, right stick
//! click 11; right stick X axis 2 (+ right), Y axis 3 (- up); LT axis 4, RT
//! axis 5.

use crate::settings::{AxisDir, ChordPart, GamepadBinding, GamepadBindings};

/// Bump when the default set changes, to merge the new entries once more.
pub const DEFAULT_BINDINGS_VERSION: u32 = 1;

const A: u8 = 0;
const Y: u8 = 3;
const LB: u8 = 4;
const RB: u8 = 5;
const BACK: u8 = 8;
const RS_CLICK: u8 = 11;

fn btn(index: u8) -> ChordPart {
    ChordPart::Button { index }
}

fn axis(index: u8, dir: AxisDir) -> ChordPart {
    ChordPart::Axis { index, dir, threshold: 0.5 }
}

fn lt() -> ChordPart {
    axis(4, AxisDir::Pos)
}

fn rt() -> ChordPart {
    axis(5, AxisDir::Pos)
}

/// (action, binding) in MultiFunPlayer's layout: RB+RT works R2, LB+LT works
/// L0, RB+LB works the global offset.
pub fn default_script_bindings() -> Vec<(String, GamepadBinding)> {
    let rs_up = || axis(3, AxisDir::Neg);
    let rs_down = || axis(3, AxisDir::Pos);
    let rs_right = || axis(2, AxisDir::Pos);
    let rs_left = || axis(2, AxisDir::Neg);
    let mut out = Vec::new();
    for (target, mods) in [("R2", [btn(RB), rt()]), ("L0", [btn(LB), lt()])] {
        let combo = |extra: ChordPart| GamepadBinding::Combo { parts: vec![mods[0].clone(), mods[1].clone(), extra] };
        out.push((format!("patternBlendUp:{target}"), combo(rs_up())));
        out.push((format!("patternBlendDown:{target}"), combo(rs_down())));
        out.push((format!("patternSpeedUp:{target}"), combo(rs_right())));
        out.push((format!("patternSpeedDown:{target}"), combo(rs_left())));
        out.push((format!("scriptOffsetUp:{target}"), combo(btn(Y))));
        out.push((format!("scriptOffsetDown:{target}"), combo(btn(A))));
        out.push((format!("scriptOffsetReset:{target}"), combo(btn(BACK))));
        out.push((format!("patternBlendReset:{target}"), combo(btn(RS_CLICK))));
    }
    let global = |extra: ChordPart| GamepadBinding::Combo { parts: vec![btn(RB), btn(LB), extra] };
    out.push(("scriptOffsetUp:global".into(), global(btn(Y))));
    out.push(("scriptOffsetDown:global".into(), global(btn(A))));
    out.push(("scriptOffsetReset:global".into(), global(btn(BACK))));
    out
}

fn parts_of(b: &GamepadBinding) -> Vec<ChordPart> {
    match b {
        GamepadBinding::Button { index } => vec![ChordPart::Button { index: *index }],
        GamepadBinding::Axis { index, dir, threshold } => {
            vec![ChordPart::Axis { index: *index, dir: *dir, threshold: *threshold }]
        }
        GamepadBinding::Combo { parts } => parts.clone(),
    }
}

/// Same input, ignoring small threshold differences.
fn same_part(a: &ChordPart, b: &ChordPart) -> bool {
    match (a, b) {
        (ChordPart::Button { index: x }, ChordPart::Button { index: y }) => x == y,
        (
            ChordPart::Axis { index: xi, dir: xd, .. },
            ChordPart::Axis { index: yi, dir: yd, .. },
        ) => xi == yi && xd == yd,
        _ => false,
    }
}

/// The same chord, in any order.
pub fn same_chord(a: &GamepadBinding, b: &GamepadBinding) -> bool {
    let (pa, pb) = (parts_of(a), parts_of(b));
    pa.len() == pb.len()
        && pa.iter().all(|p| pb.iter().any(|q| same_part(p, q)))
        && pb.iter().all(|q| pa.iter().any(|p| same_part(p, q)))
}

/// Add the defaults that are free. Returns the conflicts as
/// "action: already used by other-action".
pub fn merge_defaults(bindings: &mut GamepadBindings) -> Vec<String> {
    let mut conflicts = Vec::new();
    for (action, binding) in default_script_bindings() {
        if bindings.0.contains_key(&action) {
            continue; // the user's own choice for this action
        }
        let mut taken: Vec<&String> = bindings
            .0
            .iter()
            .filter(|(_, b)| same_chord(b, &binding))
            .map(|(a, _)| a)
            .collect();
        taken.sort();
        if let Some(other) = taken.first() {
            conflicts.push(format!("{action}: already used by {other}"));
            continue;
        }
        bindings.0.insert(action, binding);
    }
    conflicts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_an_empty_map_without_conflicts() {
        let mut b = GamepadBindings(Default::default());
        assert!(merge_defaults(&mut b).is_empty());
        assert_eq!(b.0.len(), default_script_bindings().len());
        assert_eq!(
            b.0["patternBlendUp:R2"],
            GamepadBinding::Combo { parts: vec![btn(RB), rt(), axis(3, AxisDir::Neg)] }
        );
    }

    #[test]
    fn the_stock_layout_has_no_exact_conflicts() {
        let mut b = GamepadBindings::default();
        let before = b.0.clone();
        assert_eq!(merge_defaults(&mut b), Vec::<String>::new());
        for (k, v) in before {
            assert_eq!(b.0[&k], v, "existing {k} untouched");
        }
    }

    #[test]
    fn a_taken_chord_is_reported_and_left_alone_in_any_order() {
        let mut b = GamepadBindings(Default::default());
        let mine = GamepadBinding::Combo { parts: vec![btn(Y), btn(LB), btn(RB)] };
        b.0.insert("selectPreset:peak".into(), mine.clone());
        let conflicts = merge_defaults(&mut b);
        assert_eq!(conflicts, vec!["scriptOffsetUp:global: already used by selectPreset:peak".to_string()]);
        assert_eq!(b.0["selectPreset:peak"], mine);
        assert!(!b.0.contains_key("scriptOffsetUp:global"));
    }

    #[test]
    fn an_action_the_user_bound_keeps_its_binding() {
        let mut b = GamepadBindings(Default::default());
        b.0.insert("scriptOffsetUp:R2".into(), GamepadBinding::Button { index: 14 });
        merge_defaults(&mut b);
        assert_eq!(b.0["scriptOffsetUp:R2"], GamepadBinding::Button { index: 14 });
    }
}
