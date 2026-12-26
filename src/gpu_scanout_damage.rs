//! Direct scanout damage refers to changes from the previous complete frame.
//! The resident host image of an alternating client backing can be older.
//! Keep bounded per-mapping history since its last successful publication.
use crate::damage_plan::{DirtyRegions, PresentBatch, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Owner {
    pub pid: u32,
    pub connection: u32,
    pub surface: u64,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Backing {
    pub handle: u32,
    // Server enforces monotonically increasing object IDs per connection.
    pub object: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Relation {
    Same,
    Retained,
    New,
}

struct Entry {
    backing: Backing,
    pending: DirtyRegions,
}

// Three small records, independent of the actual driver's cache occupancy.
// Eviction/unknown resources are conservative: the kernel also forces a
// complete upload on newly attached GPU resources regardless of this hint.
const HISTORY_BACKINGS: usize = 3;

pub(super) struct History {
    owner: Option<Owner>,
    entries: [Option<Entry>; HISTORY_BACKINGS],
    last: Option<(Backing, u64)>,
}

pub(super) struct Plan {
    /// Empty is the existing full-transfer syscall convention.
    pub batch: PresentBatch,
    pub relation: Relation,
}

impl History {
    pub const fn new() -> Self {
        Self { owner: None, entries: [const { None }; HISTORY_BACKINGS], last: None }
    }

    pub fn reset(&mut self) {
        if self.owner.is_some() {
            *self = Self::new();
        }
    }

    pub fn plan(
        &mut self,
        owner: Owner,
        backing: Backing,
        commit: u64,
        dirty: &[Rect],
    ) -> Option<Plan> {
        if self.owner != Some(owner) {
            self.reset();
            self.owner = Some(owner);
        }
        if self.last == Some((backing, commit)) && dirty.is_empty() {
            return None;
        }
        // Every accepted change also makes all other previously presented
        // backings stale. Missing damage on a changed commit means full,
        // never infer that untouched regions are current. First/remap/resize
        // and overflow are already represented by full client dirty extent.
        for entry in self.entries.iter_mut().flatten() {
            entry.pending.record(owner.width, owner.height, dirty.iter().copied());
        }

        let Some(entry) = self.entries.iter().flatten().find(|e| e.backing == backing) else {
            return Some(Plan { batch: PresentBatch::default(), relation: Relation::New });
        };
        let relation = if self.last.is_some_and(|(last, _)| last == backing) {
            Relation::Same
        } else {
            Relation::Retained
        };
        let mut batch = PresentBatch::default();
        for &rect in entry.pending.rects() {
            let full = rect.x == 0 && rect.y == 0
                && rect.w == owner.width && rect.h == owner.height;
            if full || !batch.add(rect, owner.width as usize, owner.height as usize) {
                batch = PresentBatch::default();
                break;
            }
        }
        Some(Plan { batch, relation })
    }

    /// Called only after the actual synchronous display present succeeded.
    /// On failure, demotion or lease/mode change the caller resets history.
    pub fn presented(&mut self, backing: Backing, commit: u64) {
        // Oldest to newest; empty prefix or oldest live entry is evicted.
        let slot = self.entries.iter().position(|e| e.as_ref().is_some_and(|e| e.backing == backing))
            .or_else(|| self.entries.iter().position(Option::is_none)).unwrap_or(0);
        self.entries[slot..].rotate_left(1);
        self.entries[HISTORY_BACKINGS - 1] = Some(Entry { backing, pending: DirtyRegions::new() });
        self.last = Some((backing, commit));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const O: Owner = Owner { pid: 9, connection: 3, surface: 1, width: 12, height: 6 };
    const A: Backing = Backing { handle: 17, object: 2 };
    const B: Backing = Backing { handle: 18, object: 3 };
    const R1: Rect = Rect { x: 1, y: 2, w: 2, h: 1 };
    const R2: Rect = Rect { x: 8, y: 4, w: 2, h: 1 };
    fn accept(h: &mut History, owner: Owner, backing: Backing, commit: u64, dirty: &[Rect]) -> Plan {
        let plan = h.plan(owner, backing, commit, dirty).unwrap();
        h.presented(backing, commit);
        plan
    }
    #[test]
    fn alternating_backings_require_both_changes_since_own_last_upload() {
        let mut h = History::new();
        let initial = accept(&mut h,O,A,40,&[]);
        assert!(initial.batch.rects().is_empty());
        assert_eq!(initial.relation,Relation::New);
        let warm = accept(&mut h,O,B,41,&[R1]);
        assert!(warm.batch.rects().is_empty());
        let next = accept(&mut h,O,A,42,&[R2]);
        assert_eq!(next.relation,Relation::Retained);
        assert_eq!(next.batch.rects(), &[[1,2,2,1],[8,4,2,1]]);
        let mut final_image = [0u8; 12*6];
        final_image[2*12+1..2*12+3].fill(4);
        final_image[4*12+8..4*12+10].fill(9);
        let mut shown = [0u8; 12*6];
        for &[x,y,w,hh] in next.batch.rects() {
            for row in y..y+hh {
                let i=(row*12+x) as usize;
                shown[i..i+w as usize].copy_from_slice(&final_image[i..i+w as usize]);
            }
        }
        assert_eq!(shown,final_image);
        let next=accept(&mut h,O,B,43,&[R1]);
        assert_eq!(next.batch.rects(),&[[8,4,2,1],[1,2,2,1]]);
    }
    #[test]
    fn current_backing_keeps_disjoint_areas_and_idle_skips() {
        let mut h=History::new();
        accept(&mut h,O,A,1,&[]);
        assert!(h.plan(O,A,1,&[]).is_none());
        let p=accept(&mut h,O,A,3,&[R1,R2]);
        assert_eq!(p.relation,Relation::Same);
        assert_eq!(p.batch.rects(),&[[1,2,2,1],[8,4,2,1]]);
        // Same commit with continuous legacy damage is still an update.
        assert!(!accept(&mut h,O,A,3,&[R1]).batch.rects().is_empty());
    }
    #[test]
    fn full_unknown_geometry_and_new_object_invalidate_exact_hints() {
        let mut h=History::new();
        accept(&mut h,O,A,1,&[]);
        let full=accept(&mut h,O,A,2,&[]);
        assert!(full.batch.rects().is_empty());
        let alias=Backing{object:4,..A};
        assert_eq!(accept(&mut h,O,alias,3,&[R1]).relation,Relation::New);
        for owner in [Owner{pid:8,..O},Owner{connection:4,..O},Owner{surface:2,..O},Owner{width:24,..O}] {
            assert!(accept(&mut h,owner,alias,4,&[R1]).batch.rects().is_empty());
        }
        h.reset(); // demotion/mode/reset
        assert!(accept(&mut h,O,A,5,&[R2]).batch.rects().is_empty());
    }
    #[test]
    fn bounded_eviction_and_damage_overflow_never_return_stale_partial() {
        let mut h=History::new();
        accept(&mut h,O,A,1,&[]);
        for i in 2..=4 {
            accept(&mut h,O,Backing{handle:17+i as u32,object:3+i},i,&[R1]);
        }
        assert!(accept(&mut h,O,A,5,&[R2]).batch.rects().is_empty());
        let big=Owner{width:100,height:100,..O};
        accept(&mut h,big,A,6,&[]);
        accept(&mut h,big,B,7,&[R1]);
        for i in 0..17 {
            let r=Rect{x:20+i,y:20,w:1,h:1};
            accept(&mut h,big,B,8+i as u64,&[r]);
        }
        assert!(accept(&mut h,big,A,30,&[R2]).batch.rects().is_empty());
    }
    #[test]
    fn failed_submission_does_not_authorize_retained_backing() {
        let mut h=History::new();
        accept(&mut h,O,A,1,&[]);
        assert_eq!(h.plan(O,B,2,&[R1]).unwrap().relation,Relation::New);
        // Caller demotes and clears on failure; no successful record exists.
        h.reset();
        assert_eq!(accept(&mut h,O,B,2,&[R1]).relation,Relation::New);
    }
}
