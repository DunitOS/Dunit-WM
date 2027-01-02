//! Validated, read-only templates from an isolated Lua reload event.
//! Slots match dwm.motion in the SDK. No live window IDs or commands.
use super::{Animation, Effect, Property};
use alloc::vec::Vec;

pub const OPEN: u32 = 516;
pub const CLOSE: u32 = 517;
pub const MINIMIZE: u32 = 518;
pub const MAXIMIZE: u32 = 519;
pub const LAUNCHER_OPEN: u32 = 520;
pub const LAUNCHER_CLOSE: u32 = 521;
pub const WORKSPACE: u32 = 522;
pub const DOCK_ENTER: u32 = 523;
pub const DOCK_LEAVE: u32 = 524;
pub const GENIE_TAIL: u32 = 525;

#[derive(Default)]
pub struct Profile(Vec<Animation>);

impl Profile {
    pub fn new(actions: Vec<Animation>) -> Result<Self, &'static str> {
        use Property::*;
        for (i, a) in actions.iter().enumerate() {
            if a.window_id != 0 || actions[..i].iter().any(|b|
                a.target == b.target && a.property == b.property)
            {
                return Err("duplicate or window-specific motion template");
            }
            let valid = match (a.target, &a.property) {
                (OPEN, Some(Scale | Opacity)) => a.to == 65535,
                (CLOSE, Some(Scale)) => a.from == 65535,
                (CLOSE, Some(Opacity)) => a.from == 65535 && a.to == 0,
                (DOCK_ENTER, Some(Scale)) => a.from == 65535 && (65535..=98302).contains(&a.to),
                (DOCK_LEAVE, Some(Scale)) => a.to == 65535 && (65535..=98302).contains(&a.from),
                (DOCK_ENTER, Some(TranslationY)) => a.from == 0 && (-32..=0).contains(&a.to),
                (DOCK_LEAVE, Some(TranslationY)) => a.to == 0 && (-32..=0).contains(&a.from),
                (MINIMIZE, None) => true,
                (GENIE_TAIL, None) => a.effect == Effect::Genie,
                (MAXIMIZE, None) => a.effect == Effect::Scale,
                (LAUNCHER_OPEN | WORKSPACE, Some(Opacity)) => a.to == 65535,
                (LAUNCHER_OPEN | WORKSPACE, Some(TranslationX | TranslationY)) => a.to == 0,
                (LAUNCHER_CLOSE, Some(Opacity)) => a.from == 65535 && a.to == 0,
                (LAUNCHER_CLOSE, Some(TranslationX | TranslationY)) => a.from == 0,
                _ => false,
            };
            if !valid { return Err("invalid Lua motion template"); }
        }
        if actions.is_empty() { return Err("empty Lua motion profile"); }
        // An unmatched exit track would leave the next opening hidden,
        // or a dock tile enlarged after the pointer has already left.
        for (enter, leave) in [(LAUNCHER_OPEN, LAUNCHER_CLOSE), (DOCK_ENTER, DOCK_LEAVE)] {
            for a in actions.iter().filter(|a| a.target == enter || a.target == leave) {
                let other = if a.target == enter { leave } else { enter };
                if !actions.iter().any(|b| b.target == other && b.property == a.property
                    && (enter != DOCK_ENTER || (a.from == b.to && a.to == b.from))) {
                    return Err("unpaired motion template");
                }
            }
        }
        if let Some(tail) = actions.iter().find(|a| a.target == GENIE_TAIL) {
            let lead = actions.iter().find(|a| a.target == MINIMIZE && a.effect == Effect::Genie)
                .ok_or("genie tail requires minimize")?;
            if lead.duration_ms != tail.duration_ms
                || lead.curve.windows(2).any(|s| s[0] > s[1])
                || tail.curve.windows(2).any(|s| s[0] > s[1])
                || lead.curve.iter().zip(&tail.curve).any(|(l,t)| l < t)
            {
                return Err("invalid genie edge timing");
            }
        }
        Ok(Self(actions))
    }
    pub fn tracks(&self, slot: u32) -> impl Iterator<Item = &Animation> {
        self.0.iter().filter(move |a| a.target == slot)
    }
    pub fn duration(&self, slot: u32) -> u32 {
        self.tracks(slot).map(|a| a.duration_ms).max().unwrap_or(0)
    }
    pub fn len(&self) -> usize { self.0.len() }
}
