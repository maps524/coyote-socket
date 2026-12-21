//! Which T-Code axes the script player currently drives.
//!
//! While the player owns an axis, inbound WebSocket T-Code for that axis is
//! dropped (`tcode_input.rs`), so a stray MFP or game cannot fight the script.
//! When nothing plays the mask is empty and every command passes untouched.

use std::sync::atomic::{AtomicU8, Ordering};

use crate::processing::TCodeCommand;

pub const AXES: [&str; 6] = ["L0", "L1", "L2", "R0", "R1", "R2"];

static OWNED: AtomicU8 = AtomicU8::new(0);

pub fn axis_index(axis: &str) -> Option<usize> {
    AXES.iter().position(|a| a.eq_ignore_ascii_case(axis))
}

pub fn mask_for<'a>(axes: impl IntoIterator<Item = &'a str>) -> u8 {
    axes.into_iter()
        .filter_map(axis_index)
        .fold(0u8, |m, i| m | (1 << i))
}

pub fn set_owned_mask(mask: u8) {
    OWNED.store(mask, Ordering::Relaxed);
}

pub fn owned_mask() -> u8 {
    OWNED.load(Ordering::Relaxed)
}

pub fn is_owned_in(mask: u8, axis: &str) -> bool {
    axis_index(axis).is_some_and(|i| mask & (1 << i) != 0)
}

/// Drop commands for axes in `mask`; everything else passes in order.
pub fn filter_unowned(commands: Vec<TCodeCommand>, mask: u8) -> Vec<TCodeCommand> {
    if mask == 0 {
        return commands;
    }
    commands
        .into_iter()
        .filter(|c| !is_owned_in(mask, &c.axis))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processing::parse_tcode;

    #[test]
    fn nothing_owned_passes_everything() {
        let cmds = parse_tcode("L0500 R2250 L1999");
        assert_eq!(filter_unowned(cmds.clone(), 0).len(), cmds.len());
    }

    #[test]
    fn owned_axes_are_dropped_and_others_pass() {
        let mask = mask_for(["L0", "R2"]);
        let out = filter_unowned(parse_tcode("L0500 R2250 L1999 R0100"), mask);
        let axes: Vec<&str> = out.iter().map(|c| c.axis.as_str()).collect();
        assert_eq!(axes, vec!["L1", "R0"]);
    }

    #[test]
    fn non_tcode_axes_are_never_owned() {
        let mask = 0xFF;
        assert!(!is_owned_in(mask, "GP_LX"));
        assert!(!is_owned_in(mask, "bp:Vibrate_0"));
        assert!(is_owned_in(mask, "r2"));
    }
}
