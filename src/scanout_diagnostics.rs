//! Bounded phase evidence for the opt-in 1080p scene. It describes compositor
//! work and the logical damage of accepted guest submissions, not host copies.
use core::fmt::{self, Display};

const MAX_REPORTS: u32 = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    frames: u64,
    cursor: u64,
    paints: u64,
    presents: u64,
    accepted: u64,
    direct_presents: u64,
    logical_pixels: u64,
    timed_presents: u64,
    present_ns: u64,
    legacy: LegacyCopies,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LegacyCopies {
    repacked: u64,
    requested: u64,
    accepted: u64,
}

impl LegacyCopies {
    fn add(self, other: Self) -> Option<Self> {
        Some(Self {
            repacked: self.repacked.checked_add(other.repacked)?,
            requested: self.requested.checked_add(other.requested)?,
            accepted: self.accepted.checked_add(other.accepted)?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Backing {
    Initial,
    Replaced,
    Retained,
    Same,
}

impl Backing {
    const fn label(self) -> &'static str {
        match self {
            Self::Initial => "initial",
            Self::Replaced => "replaced",
            Self::Retained => "retained",
            Self::Same => "same",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Transfer {
    // Existing submission cap; diagnostics mirror actual logical request.
    rects: [[u32; 4]; 16],
    count: usize,
    full: bool,
    backing: Backing,
}

pub(super) struct Report {
    seq: u32,
    event: &'static str,
    counts: Counts,
    transfer: Option<Transfer>,
}

impl Display for Report {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let c = self.counts;
        write!(out,
            "seq={} event={} frames={} cursor={} paints={} presents={} accepted={} direct_presents={} logical_pixels={} timed_presents={} present_ns={} repack_bytes={} legacy_requested_bytes={} legacy_accepted_bytes={}",
            self.seq, self.event, c.frames, c.cursor, c.paints, c.presents,
            c.accepted, c.direct_presents, c.logical_pixels, c.timed_presents, c.present_ns,
            c.legacy.repacked, c.legacy.requested, c.legacy.accepted)?;
        if let Some(t) = self.transfer {
            // Preserve the established single/full record exactly. Multi
            // requests report all submitted extents, not a bounding guess.
            out.write_str(if t.count == 1 { " rect=" } else { " rects=" })?;
            for (i, &[x,y,w,h]) in t.rects[..t.count].iter().enumerate() {
                if i != 0 { out.write_str(";")?; }
                write!(out, "{x},{y},{w},{h}")?;
            }
            write!(out, " full={} backing={}", u8::from(t.full), t.backing.label())?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Trace {
    seq: u32,
    counts: Counts,
    overlay: bool,
    direct: bool,
    // These are accumulated as rendering happens, but committed only after
    // recording any overlay edge. The opening frame is not cursor-only work.
    presents: u64,
    accepted: u64,
    timed_presents: u64,
    present_ns: u64,
    legacy: LegacyCopies,
    transfer: Option<Transfer>,
}

impl Trace {
    pub fn present(&mut self, succeeded: bool, elapsed_ns: Option<u64>) {
        self.presents = self.presents.saturating_add(1);
        self.accepted = self.accepted.saturating_add(u64::from(succeeded));
        if let (true, Some(ns)) = (succeeded, elapsed_ns) {
            self.timed_presents = self.timed_presents.saturating_add(1);
            self.present_ns = self.present_ns.saturating_add(ns);
        }
    }

    pub fn legacy_present(&mut self, payload_bytes: usize, repacked: bool, accepted: bool) {
        let bytes = payload_bytes as u64;
        let delta = LegacyCopies {
            repacked: if repacked { bytes } else { 0 },
            requested: bytes,
            accepted: if accepted { bytes } else { 0 },
        };
        if let Some(total) = self.legacy.add(delta) {
            self.legacy = total;
        } else {
            self.overflow();
        }
    }

    pub fn direct_present(&mut self, damage: &[[u32; 4]], width: u32, height: u32, backing: Backing) {
        if self.transfer.is_some() || damage.len() > 16 || width == 0 || height == 0
            || damage.iter().any(|&[x,y,w,h]| w == 0 || h == 0
                || x.checked_add(w).is_none_or(|right| right > width)
                || y.checked_add(h).is_none_or(|bottom| bottom > height))
        {
            // Never omit an unexpected second present or a rectangle.
            self.overflow();
            return;
        }
        let full = damage.is_empty();
        let mut rects = [[0;4];16];
        let count = if full {
            rects[0] = [0,0,width,height];
            1
        } else {
            rects[..damage.len()].copy_from_slice(damage);
            damage.len()
        };
        self.transfer = Some(Transfer { rects, count, full, backing });
    }

    // Mark compromised evidence even if it happens before the next report.
    fn overflow(&mut self) {
        if self.seq <= MAX_REPORTS + 1 {
            self.seq = MAX_REPORTS + 1;
        }
    }

    fn emit(&mut self, event: &'static str, transfer: Option<Transfer>, mut report: impl FnMut(Report)) {
        if self.seq == MAX_REPORTS {
            self.overflow();
        }
        if self.seq > MAX_REPORTS + 1 {
            return;
        }
        if self.seq > MAX_REPORTS {
            report(Report { seq: self.seq, event: "overflow", counts: self.counts, transfer: None });
        } else {
            report(Report { seq: self.seq, event, counts: self.counts, transfer });
        }
        self.seq += 1;
    }

    pub fn frame(&mut self, overlay: bool, cursor: bool, direct: bool, painted: bool,
                 mut report: impl FnMut(Report)) {
        if self.seq == 0 {
            self.emit("start", None, &mut report);
        }
        if overlay != self.overlay {
            self.overlay = overlay;
            self.emit(if overlay { "overlay-open" } else { "overlay-close" }, None, &mut report);
        }
        let transfer = self.transfer.take();
        self.counts.frames = self.counts.frames.saturating_add(1);
        self.counts.cursor = self.counts.cursor.saturating_add(u64::from(cursor));
        self.counts.paints = self.counts.paints.saturating_add(u64::from(painted));
        self.counts.presents = self.counts.presents.saturating_add(core::mem::take(&mut self.presents));
        self.counts.accepted = self.counts.accepted.saturating_add(core::mem::take(&mut self.accepted));
        self.counts.timed_presents = self.counts.timed_presents
            .saturating_add(core::mem::take(&mut self.timed_presents));
        self.counts.present_ns = self.counts.present_ns
            .saturating_add(core::mem::take(&mut self.present_ns));
        if let Some(total) = self.counts.legacy.add(core::mem::take(&mut self.legacy)) {
            self.counts.legacy = total;
        } else {
            self.overflow();
        }
        if let Some(t) = transfer {
            self.counts.direct_presents = self.counts.direct_presents.saturating_add(1);
            let area = t.rects[..t.count].iter().fold(0u64, |sum, r|
                sum.saturating_add(u64::from(r[2]) * u64::from(r[3])));
            self.counts.logical_pixels = self.counts.logical_pixels.saturating_add(area);
        }
        if direct != self.direct {
            self.direct = direct;
            self.emit(if direct { "promote" } else { "demote" }, transfer, &mut report);
        } else if transfer.is_some() {
            self.emit("direct-present", transfer, &mut report);
        } else if self.seq == MAX_REPORTS + 1 {
            self.emit("overflow", None, &mut report);
        }
    }
}
