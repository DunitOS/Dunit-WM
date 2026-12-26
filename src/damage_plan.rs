//! Pure conservative content-damage planner. Fallback means full composition,
//! never a partial image with stale occlusion, transparency or overlays.
extern crate alloc;
use alloc::vec::Vec;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}
impl Rect {
    fn contains(self, inner: Self) -> bool {
        self.w > 0 && self.h > 0 && inner.w > 0 && inner.h > 0
            && inner.x >= self.x && inner.y >= self.y
            && i64::from(inner.x) + i64::from(inner.w) <= i64::from(self.x) + i64::from(self.w)
            && i64::from(inner.y) + i64::from(inner.h) <= i64::from(self.y) + i64::from(self.h)
    }
    pub fn intersects(self, b: Self) -> bool {
        self.w > 0
            && self.h > 0
            && b.w > 0
            && b.h > 0
            && self.x as i64 + (self.w as i64) > b.x as i64
            && b.x as i64 + (b.w as i64) > self.x as i64
            && self.y as i64 + (self.h as i64) > b.y as i64
            && b.y as i64 + (b.h as i64) > self.y as i64
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Surface {
    pub content: Rect,
    pub cover: Rect,
    pub width: u32,
    pub height: u32,
    pub opaque: bool,
}
pub struct Update {
    pub surface: usize,
    pub rect: Rect,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Copy {
    pub surface: usize,
    pub x: u32,
    pub y: u32,
    pub destination: Rect,
}
pub struct Plan<'a> {
    pub copies: &'a [Copy],
    pub pixels: u64,
    pub occluded_pixels: u64,
}

#[derive(Default)]
pub struct Planner {
    copies: Vec<Copy>,
}

impl Planner {
    /// Retain the copy buffer between frames, but publish only a complete plan.
    pub fn plan(
        &mut self,
        surfaces: &[Surface],
        updates: &[Update],
        blockers: &[Rect],
        width: u32,
        height: u32,
    ) -> Option<Plan<'_>> {
        self.copies.clear();
        match plan_copies(&mut self.copies, surfaces, updates, blockers, width, height) {
            Some((pixels, occluded_pixels)) => Some(Plan {
                copies: &self.copies,
                pixels,
                occluded_pixels,
            }),
            None => {
                self.copies.clear();
                None
            }
        }
    }
}

fn plan_copies(
    copies: &mut Vec<Copy>,
    surfaces: &[Surface],
    updates: &[Update],
    blockers: &[Rect],
    width: u32,
    height: u32,
) -> Option<(u64, u64)> {
    let mut pixels = 0u64;
    let mut occluded_pixels = 0u64;
    for u in updates {
        let s = surfaces.get(u.surface)?;
        let r = u.rect;
        if !s.opaque
            || s.content.w != s.width
            || s.content.h != s.height
            || r.x < 0
            || r.y < 0
            || r.w == 0
            || r.h == 0
            || r.x as u64 + r.w as u64 > s.width as u64
            || r.y as u64 + r.h as u64 > s.height as u64
        {
            return None;
        }
        let left = s.content.x as i64 + r.x as i64;
        let top = s.content.y as i64 + r.y as i64;
        let x = left.max(0).min(width as i64);
        let y = top.max(0).min(height as i64);
        let right = (left + r.w as i64).max(0).min(width as i64);
        let bottom = (top + r.h as i64).max(0).min(height as i64);
        if right <= x || bottom <= y {
            continue;
        }
        let d = Rect {
            x: x as i32,
            y: y as i32,
            w: (right - x) as u32,
            h: (bottom - y) as u32,
        };
        if blockers.iter().any(|b| b.intersects(d)) {
            return None;
        }
        // Walk above the dirty client in paint order. Only the FIRST
        // intersecting cover can establish complete occlusion: an intervening
        // translucent/rounded/frame/shadow layer may depend on the dirty
        // pixels, including nearby visible output. Never skip past it to a
        // later opaque window. The full planner remains conservative for
        // partial overlaps and complex surfaces.
        if let Some(upper) = surfaces[u.surface + 1..].iter().find(|s| s.cover.intersects(d)) {
            if upper.opaque
                && upper.content.w == upper.width
                && upper.content.h == upper.height
                && upper.cover.contains(upper.content)
                && upper.content.contains(d)
            {
                occluded_pixels = occluded_pixels.checked_add(u64::from(d.w) * u64::from(d.h))?;
                continue;
            }
            return None;
        }
        copies.push(Copy {
            surface: u.surface,
            x: (r.x as i64 + x - left) as u32,
            y: (r.y as i64 + y - top) as u32,
            destination: d,
        });
        pixels = pixels.checked_add(u64::from(d.w) * u64::from(d.h))?;
    }
    Some((pixels, occluded_pixels))
}

/// Existing DisplayPresentShared ABI permits at most 16 rectangles. An empty
/// list means a FULL transfer there, so an empty retained plan never calls it.
const MAX_PRESENT_REGIONS: usize = 16;
/// Region accumulation for the CPU texture's accepted but not-yet-composed
/// commits. Keep disjoint areas disjoint: their bounding rectangle can cover
/// millions of unaffected pixels or intersect an unrelated overlay. The
/// existing publication budget bounds storage; overflow or a changed extent
/// conservatively means the complete *current* image, never lost damage.
pub(crate) struct DirtyRegions {
    rects: [Rect; MAX_PRESENT_REGIONS],
    len: usize,
    extent: Option<(u32, u32)>,
}
impl DirtyRegions {
    const EMPTY_RECT: Rect = Rect { x: 0, y: 0, w: 0, h: 0 };
    pub const fn new() -> Self {
        Self { rects: [Self::EMPTY_RECT; MAX_PRESENT_REGIONS], len: 0, extent: None }
    }
    pub fn clear(&mut self) {
        self.len = 0;
        self.extent = None;
    }
    pub fn is_empty(&self) -> bool { self.len == 0 }
    pub fn rects(&self) -> &[Rect] { &self.rects[..self.len] }
    fn full(&mut self, width: u32, height: u32) {
        self.extent = Some((width, height));
        self.rects[0] = Rect { x: 0, y: 0, w: width, h: height };
        self.len = 1;
    }
    /// Empty protocol damage means full. Rectangles refer to a complete
    /// authoritative texture and may accumulate across multiple commits.
    pub fn record(&mut self, width: u32, height: u32, rects: impl IntoIterator<Item = Rect>) {
        let extent = (width, height);
        let full = Rect { x: 0, y: 0, w: width, h: height };
        let mut rects = rects.into_iter().peekable();
        if self.extent.is_some_and(|old| old != extent) || rects.peek().is_none() {
            self.full(width, height);
            return;
        }
        self.extent = Some(extent);
        for rect in rects {
            if !full.contains(rect) {
                self.full(width, height);
                return;
            }
            if self.rects().iter().any(|&old| old.contains(rect)) { continue; }
            let mut n = 0;
            for i in 0..self.len {
                let old = self.rects[i];
                if !rect.contains(old) {
                    self.rects[n] = old;
                    n += 1;
                }
            }
            if n == MAX_PRESENT_REGIONS {
                self.full(width, height);
                return;
            }
            self.rects[n] = rect;
            self.len = n + 1;
        }
    }
}

#[derive(Default)]
pub(crate) struct PresentBatch {
    rects: [[u32; 4]; MAX_PRESENT_REGIONS],
    len: usize,
}

pub(crate) enum Submission<'a> {
    Shared { rects: &'a [[u32; 4]], pixels: u64 },
    Legacy([u32; 4]),
}

fn wire_contains(a:[u32;4],b:[u32;4])->bool{
    a[0]<=b[0]&&a[1]<=b[1]
        && u64::from(a[0])+u64::from(a[2])>=u64::from(b[0])+u64::from(b[2])
        && u64::from(a[1])+u64::from(a[3])>=u64::from(b[1])+u64::from(b[3])
}
impl PresentBatch {
    pub fn len(&self)->usize{self.len}
    pub fn rects(&self)->&[[u32;4]]{&self.rects[..self.len]}
    pub fn pixels(&self)->u64 {
        // Viewport extents are validated by add; use wide saturating sum
        // for even a synthetic host input at maximum u32 geometry.
        self.rects[..self.len].iter().fold(0u64,|sum,r|
            sum.saturating_add(u64::from(r[2])*u64::from(r[3])))
    }
    /// Accumulate the EXACT visible regions from the finished CPU image.
    /// Drop only duplicates/fully contained rectangles; do not bridge holes
    /// or silently truncate an overflowing list. Caller falls back to full.
    pub fn add(&mut self,r:Rect,width:usize,height:usize)->bool{
        if r.w==0||r.h==0{return true;}
        let (Ok(x),Ok(y))=(u32::try_from(r.x),u32::try_from(r.y))else{return false;};
        let Some(right)=x.checked_add(r.w)else{return false;};
        let Some(bottom)=y.checked_add(r.h)else{return false;};
        if right as usize>width||bottom as usize>height{return false;}
        let rect=[x,y,r.w,r.h];
        if self.rects[..self.len].iter().any(|&a|wire_contains(a,rect)){return true;}
        // No changes to the batch on an invalid/overflow request.
        let remaining=self.rects[..self.len].iter().filter(|&&a|!wire_contains(rect,a)).count();
        if remaining==MAX_PRESENT_REGIONS{return false;}
        let mut n=0;
        for i in 0..self.len{
            let a=self.rects[i];
            if !wire_contains(rect,a){self.rects[n]=a;n+=1;}
        }
        self.rects[n]=rect;self.len=n+1;
        true
    }
    /// A shared submission either succeeds as one request or reports failure
    /// to the full compositor. NEVER switch to the kernel framebuffer with
    /// only a partial image after any shared error. The caller owns a complete
    /// CPU repaint and may safely transition on a successful full present.
    pub fn dispatch(&self,shared:bool,mut submit:impl FnMut(Submission<'_>)->bool)->bool{
        if self.len==0{return true;}
        if shared{
            return submit(Submission::Shared{rects:self.rects(),pixels:self.pixels()});
        }
        for &rect in &self.rects[..self.len]{
            if !submit(Submission::Legacy(rect)){return false;}
        }
        true
    }
}

/// Limit optional old-frame comparison to the same 8 Mi-pixel budget as
/// retained desktop transform layers. Larger modes keep the full path.
const MAX_SNAPSHOT_PIXELS: usize = 8 * 1024 * 1024;

/// One-shot snapshot of an actually published complete CPU image. It is
/// captured only for a proven eligible optical-only retained scene and consumed
/// after the *entire* normal painter finishes. No estimate of the optical halo,
/// compositing order, overlapping blur read, or cursor footprint is needed.
#[derive(Default)]
pub(crate) struct PixelSnapshot {
    pixels: Vec<u32>,
    extent: Option<(usize, usize)>,
}
impl PixelSnapshot {
    pub fn invalidate(&mut self) {
        self.extent = None;
    }
    pub fn capture(&mut self, back: &[u32], width: usize, height: usize) -> bool {
        self.invalidate();
        if width == 0 || height == 0 || width > i32::MAX as usize
            || height > i32::MAX as usize || width.checked_mul(height) != Some(back.len())
            || back.len() > MAX_SNAPSHOT_PIXELS {
            return false;
        }
        self.pixels.clear();
        if self.pixels.try_reserve_exact(back.len()).is_err() {
            return false;
        }
        self.pixels.extend_from_slice(back);
        self.extent = Some((width, height));
        true
    }
    /// A valid empty batch means the new final pixels are identical; None
    /// requires the existing complete-frame publication. A changed band spans
    /// contiguous dirty rows, bounding the actual changed columns, not guessed
    /// component geometry. Bands are disjoint, bounded, and use final pixels.
    pub fn take_batch(&mut self, back: &[u32], width: usize, height: usize) -> Option<PresentBatch> {
        if self.extent.take() != Some((width, height)) || self.pixels.len() != back.len() {
            return None;
        }
        let mut batch = PresentBatch::default();
        let mut run: Option<(usize, usize, usize, usize)> = None;
        let mut finish = |(left, right, top, bottom): (usize,usize,usize,usize)| {
            batch.add(Rect { x: left as i32, y: top as i32,
                w: (right-left) as u32, h: (bottom-top) as u32 }, width, height)
        };
        for (y, (old, new)) in self.pixels.chunks_exact(width).zip(back.chunks_exact(width)).enumerate() {
            if old == new {
                if let Some(r) = run.take() { if !finish(r) { return None; } }
                continue;
            }
            // Equal rows use the optimized slice comparison. Only dirty rows
            // need their precise first/last changed pixel found.
            let left = old.iter().zip(new).position(|(a,b)| a != b)?;
            let right = old.iter().zip(new).rposition(|(a,b)| a != b)? + 1;
            run = Some(match run {
                Some((l,r,t,_)) => (l.min(left), r.max(right), t, y+1),
                None => (left, right, y, y+1),
            });
        }
        if let Some(r) = run { if !finish(r) { return None; } }
        // Bounded publication is worthwhile only for a minority of the frame.
        // A broad optical interaction or fragmented update is safely full.
        if batch.pixels() > back.len() as u64 / 2 { return None; }
        Some(batch)
    }
}

pub fn apply(
    copy: Copy,
    source: &[u32],
    sw: usize,
    sh: usize,
    back: &mut [u32],
    bw: usize,
    bh: usize,
) -> bool {
    let d = copy.destination;
    if source.len() != sw.saturating_mul(sh)
        || back.len() != bw.saturating_mul(bh)
        || d.x < 0
        || d.y < 0
        || d.x as u64 + d.w as u64 > bw as u64
        || d.y as u64 + d.h as u64 > bh as u64
        || copy.x as u64 + d.w as u64 > sw as u64
        || copy.y as u64 + d.h as u64 > sh as u64
    {
        return false;
    }
    for row in 0..d.h as usize {
        let src = (copy.y as usize + row) * sw + copy.x as usize;
        let dst = (d.y as usize + row) * bw + d.x as usize;
        // Match the full painter's XRGB semantics: the unused source byte must
        // not become framebuffer alpha or affect subsequent overlay blending.
        for (target, pixel) in back[dst..dst + d.w as usize]
            .iter_mut()
            .zip(&source[src..src + d.w as usize])
        {
            *target = 0xff00_0000 | pixel;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    fn surface() -> Surface {
        Surface {
            content: Rect {
                x: 10,
                y: 10,
                w: 20,
                h: 20,
            },
            cover: Rect {
                x: 8,
                y: 2,
                w: 24,
                h: 30,
            },
            width: 20,
            height: 20,
            opaque: true,
        }
    }
    #[test]
    fn disjoint_damage_across_commits_is_exact_and_warm_bounded() {
        let mut dirty = DirtyRegions::new();
        assert!(dirty.is_empty());
        let a = Rect { x: 64, y: 64, w: 64, h: 64 };
        let b = Rect { x: 2400, y: 1340, w: 64, h: 64 };
        dirty.record(2600, 1500, [a]);
        dirty.record(2600, 1500, [b, a]); // duplicate previous commit
        assert_eq!(dirty.rects(), &[a, b]);
        dirty.record(2600, 1500, [Rect { x: 65, y: 65, w: 1, h: 1 }]);
        assert_eq!(dirty.rects(), &[a, b]);
        let cover = Rect { x: 63, y: 63, w: 65, h: 65 };
        dirty.record(2600, 1500, [cover]);
        assert_eq!(dirty.rects(), &[b, cover]);
        dirty.clear();
        assert!(dirty.is_empty());
        dirty.record(2600, 1500, [a,b]);
        assert_eq!(dirty.rects(), &[a,b]);
    }
    #[test]
    fn overflow_and_geometry_turns_never_drop_accepted_damage() {
        let mut dirty = DirtyRegions::new();
        for x in 0..MAX_PRESENT_REGIONS as i32 {
            dirty.record(40,20,[Rect{x,y:0,w:1,h:1}]);
        }
        assert_eq!(dirty.rects().len(),MAX_PRESENT_REGIONS);
        dirty.record(40,20,[Rect{x:32,y:0,w:1,h:1}]);
        assert_eq!(dirty.rects(),&[Rect{x:0,y:0,w:40,h:20}]);
        dirty.record(40,20,[Rect{x:1,y:0,w:1,h:1}]);
        assert_eq!(dirty.rects(),&[Rect{x:0,y:0,w:40,h:20}]);
        dirty.record(9,8,[Rect{x:1,y:1,w:1,h:1}]);
        assert_eq!(dirty.rects(),&[Rect{x:0,y:0,w:9,h:8}]);
        dirty.clear();
        dirty.record(9,8,[]);
        assert_eq!(dirty.rects(),&[Rect{x:0,y:0,w:9,h:8}]);
        dirty.clear();
        dirty.record(9,8,[Rect{x:-1,y:0,w:1,h:1}]);
        assert_eq!(dirty.rects(),&[Rect{x:0,y:0,w:9,h:8}]);
    }
    #[test]
    fn large_4k_disjoint_updates_do_not_cross_untouched_blockers_or_widen_damage() {
        let (bw,bh)=(3840usize,2160usize);
        let lower=Surface {
            content:Rect{x:100,y:140,w:2600,h:1500},
            cover:Rect{x:88,y:100,w:2624,h:1552},
            width:2600,height:1500,opaque:true,
        };
        let middle=Surface {
            content:Rect{x:1200,y:700,w:400,h:320},
            cover:Rect{x:1188,y:660,w:424,h:372},
            width:400,height:320,opaque:false,
        };
        let a=Rect{x:64,y:64,w:64,h:64};
        let b=Rect{x:2400,y:1340,w:64,h:64};
        let mut dirty=DirtyRegions::new();
        dirty.record(lower.width,lower.height,[a,b]);
        let edits:Vec<_>=dirty.rects().iter().map(|&rect|Update{surface:0,rect}).collect();
        let mut painter=Planner::default();
        let widened=Update{surface:0,rect:Rect{x:64,y:64,w:2400,h:1340}};
        assert!(painter.plan(&[lower,middle],&[widened],&[],bw as u32,bh as u32).is_none());
        let p=painter.plan(&[lower,middle],&edits,&[],bw as u32,bh as u32).unwrap();
        assert_eq!(p.pixels,8192);
        let mut batch=PresentBatch::default();
        let mut image=alloc::vec![0xff304258;lower.width as usize*lower.height as usize];
        let mut retained=alloc::vec![0xff09101a;bw*bh];
        // Compose a trustworthy independent reference scene: lower opaque,
        // static overlay with an unrelated translucent region in the gap.
        let paint=|back:&mut[u32],source:&[u32]|{
            back.fill(0xff09101a);
            for y in 0..lower.height as usize {
                let dst=(lower.content.y as usize+y)*bw+lower.content.x as usize;
                back[dst..dst+lower.width as usize].copy_from_slice(&source[y*lower.width as usize..(y+1)*lower.width as usize]);
            }
            for y in middle.cover.y as usize..(middle.cover.y as usize+middle.cover.h as usize) {
                for x in middle.cover.x as usize..(middle.cover.x as usize+middle.cover.w as usize) {
                    let p=&mut back[y*bw+x];
                    *p=0xff000000|((*p&0x00fefefe)>>1)|0x00101010;
                }
            }
        };
        paint(&mut retained,&image);
        for (r,color) in [(a,0xffe3a72d),(b,0xffde497a)] {
            for y in r.y as usize..(r.y as usize+r.h as usize) {
                let at=y*lower.width as usize+r.x as usize;
                image[at..at+r.w as usize].fill(color);
            }
        }
        for &copy in p.copies {
            assert!(apply(copy,&image,lower.width as usize,lower.height as usize,&mut retained,bw,bh));
            assert!(batch.add(copy.destination,bw,bh));
        }
        assert_eq!((batch.len(),batch.pixels()),(2,8192));
        let mut full=alloc::vec![0;bw*bh];
        paint(&mut full,&image);
        assert_eq!(retained,full,"retained renderer must match independent full 4K scene");
    }
    #[test]
    fn row_updates_only_declared_pixels_and_matches_full_redraw() {
        let s = surface();
        let mut image = alloc::vec![1;400];
        let mut back = alloc::vec![0;1600];
        apply(
            Copy {
                surface: 0,
                x: 0,
                y: 0,
                destination: s.content,
            },
            &image,
            20,
            20,
            &mut back,
            40,
            40,
        );
        let mut full = back.clone();
        image[40..60].fill(9);
        let mut planner = Planner::default();
        let p = planner.plan(
            &[s],
            &[Update {
                surface: 0,
                rect: Rect {
                    x: 0,
                    y: 2,
                    w: 20,
                    h: 1,
                },
            }],
            &[],
            40,
            40,
        )
        .unwrap();
        assert_eq!(p.pixels, 20);
        assert!(apply(p.copies[0], &image, 20, 20, &mut back, 40, 40));
        // Independent full XRGB redraw, including the ignored alpha byte.
        for y in 0..20 {
            for x in 0..20 {
                full[(10 + y) * 40 + 10 + x] = 0xff00_0000 | image[y * 20 + x];
            }
        }
        assert_eq!(back, full);
    }
    #[test]
    fn overlap_transparency_scaling_cursor_and_shell_force_full() {
        let s = surface();
        let u = [Update {
            surface: 0,
            rect: Rect {
                x: 0,
                y: 2,
                w: 20,
                h: 1,
            },
        }];
        let mut planner = Planner::default();
        let mut upper = s;
        upper.cover = Rect {
            x: 20,
            y: 12,
            w: 10,
            h: 10,
        };
        assert!(planner.plan(&[s, upper], &u, &[], 40, 40).is_none());
        assert!(planner.plan(&[s], &u, &[upper.cover], 40, 40).is_none());
        assert!(planner.plan(&[Surface { opaque: false, ..s }], &u, &[], 40, 40).is_none());
        assert!(planner.plan(&[Surface { width: 40, ..s }], &u, &[], 40, 40).is_none());
    }
    #[test]
    fn offscreen_clipping_adjusts_source_coordinates() {
        let s = Surface {
            content: Rect {
                x: -10,
                y: -5,
                w: 20,
                h: 20,
            },
            ..surface()
        };
        let mut planner = Planner::default();
        let p = planner.plan(
            &[s],
            &[Update {
                surface: 0,
                rect: Rect {
                    x: 0,
                    y: 0,
                    w: 20,
                    h: 20,
                },
            }],
            &[],
            40,
            40,
        )
        .unwrap();
        assert_eq!((p.copies[0].x, p.copies[0].y), (10, 5));
        assert_eq!(p.pixels, 150);
        let mut back = alloc::vec![0;1600];
        let src: Vec<u32> = (0..400).collect();
        assert!(apply(p.copies[0], &src, 20, 20, &mut back, 40, 40));
        assert_eq!(back[0], 0xff00_006e);
    }
    #[test]
    fn malformed_source_or_damage_never_writes() {
        let mut planner = Planner::default();
        let s = surface();
        assert!(planner.plan(
            &[s],
            &[Update {
                surface: 0,
                rect: Rect {
                    x: 19,
                    y: 0,
                    w: 2,
                    h: 1
                }
            }],
            &[],
            40,
            40
        )
        .is_none());
        let mut back = alloc::vec![7;1600];
        assert!(!apply(
            Copy {
                surface: 0,
                x: 0,
                y: 0,
                destination: s.content
            },
            &[],
            20,
            20,
            &mut back,
            40,
            40
        ));
        assert!(back.iter().all(|p| *p == 7));
    }

    #[test]
    fn warm_plans_reuse_storage_and_failed_frames_leave_no_stale_copies() {
        let surface = surface();
        let update = Update {
            surface: 0,
            rect: Rect {
                x: 2,
                y: 1,
                w: 3,
                h: 2,
            },
        };
        let invalid = Update {
            surface: 0,
            rect: Rect { x: -1, ..update.rect },
        };
        let updates: [Update; 12] = core::array::from_fn(|_| Update {
            surface: update.surface,
            rect: update.rect,
        });
        let mut planner = Planner::default();
        let first = planner.plan(&[surface], &updates, &[], 40, 40).unwrap();
        assert_eq!(first.pixels, 72);
        assert!(first.copies.iter().all(|copy| copy.destination == Rect {
            x: 12, y: 11, w: 3, h: 2,
        }));
        let ptr = first.copies.as_ptr();
        let capacity = planner.copies.capacity();
        let first_and_rejected = [
            Update { surface: update.surface, rect: update.rect },
            invalid,
        ];
        for _ in 0..128 {
            assert!(planner.plan(&[surface], &first_and_rejected, &[], 40, 40).is_none());
            assert!(planner.copies.is_empty());
            let empty = planner.plan(&[surface], &[], &[], 40, 40).unwrap();
            assert!(empty.copies.is_empty());
            assert_eq!(empty.pixels, 0);
            let accepted = planner.plan(&[surface], &updates, &[], 40, 40).unwrap();
            assert_eq!(accepted.copies.as_ptr(), ptr);
            assert_eq!(accepted.copies.len(), 12);
            assert_eq!(accepted.pixels, 72);
            assert_eq!(planner.copies.capacity(), capacity);
        }
    }

    #[test]
    fn large_4k_hidden_update_matches_independent_full_redraw_and_reveal() {
        let (bw,bh)=(3840usize,2160usize);
        let lower=Surface{content:Rect{x:100,y:140,w:2400,h:1500},
            cover:Rect{x:80,y:100,w:2440,h:1560},width:2400,height:1500,opaque:true};
        let upper=Surface{content:Rect{x:800,y:550,w:1200,h:900},
            cover:Rect{x:780,y:510,w:1240,h:960},width:1200,height:900,opaque:true};
        let hidden=Rect{x:900,y:550,w:64,h:64};
        let mut lower_image=alloc::vec![0x00304050;lower.width as usize*lower.height as usize];
        let upper_image=alloc::vec![0x0020a070;upper.width as usize*upper.height as usize];
        let paint=|back:&mut[u32],show_upper:bool,lower_pixels:&[u32]|{
            back.fill(0xff09101a);
            for (s,pixels) in [(lower,lower_pixels),(upper,&upper_image)] {
                if s==upper&&!show_upper{continue;}
                assert!(apply(Copy{surface:0,x:0,y:0,destination:s.content},pixels,
                    s.width as usize,s.height as usize,back,bw,bh));
            }
        };
        let mut retained=alloc::vec![0;bw*bh];
        paint(&mut retained,true,&lower_image);
        for y in hidden.y as usize..(hidden.y as usize+hidden.h as usize) {
            let at=y*lower.width as usize+hidden.x as usize;
            lower_image[at..at+hidden.w as usize].fill(0x00e3a72d);
        }
        let mut planner=Planner::default();
        let p=planner.plan(&[lower,upper],&[Update{surface:0,rect:hidden}],&[],bw as u32,bh as u32).unwrap();
        assert_eq!(p.pixels,0);assert_eq!(p.occluded_pixels,4096);assert!(p.copies.is_empty());
        let mut full=alloc::vec![0;bw*bh];
        paint(&mut full,true,&lower_image);
        assert_eq!(retained,full,"the hidden update cannot change any displayed pixel");
        paint(&mut full,false,&lower_image);
        let at=(lower.content.y as usize+hidden.y as usize)*bw+lower.content.x as usize+hidden.x as usize;
        assert_eq!(retained[at],0xff20a070);
        assert_eq!(full[at],0xffe3a72d,"fresh lower image survives occlusion and reveal");
    }
    #[test]
    fn only_first_intersecting_complete_trustworthy_content_can_occlude() {
        let lower=surface();
        let upper=Surface{content:Rect{x:10,y:12,w:20,h:18},cover:Rect{x:8,y:4,w:24,h:30},
            width:20,height:18,opaque:true};
        let hidden=Update{surface:0,rect:Rect{x:2,y:4,w:4,h:3}};
        let mut planner=Planner::default();
        let u=[hidden];
        let p=planner.plan(&[lower,upper],&u,&[],40,40).unwrap();
        assert_eq!((p.pixels,p.occluded_pixels),(0,12));
        let through=Surface{opaque:false,..upper};
        assert!(planner.plan(&[lower,through,upper],&u,&[],40,40).is_none());
        let scaled=Surface{width:24,..upper};
        assert!(planner.plan(&[lower,scaled],&u,&[],40,40).is_none());
        let invalid_cover=Surface{cover:Rect{x:12,y:14,w:4,h:3},..upper};
        assert!(planner.plan(&[lower,invalid_cover],&u,&[],40,40).is_none());
        let partially_hidden=Update{surface:0,rect:Rect{x:2,y:0,w:4,h:5}};
        assert!(planner.plan(&[lower,upper],&[partially_hidden],&[],40,40).is_none());
        assert!(planner.plan(&[lower,upper],&u,&[upper.cover],40,40).is_none());
        let upper_update=Update{surface:1,rect:Rect{x:0,y:0,w:3,h:2}};
        let both=[Update{surface:0,rect:u[0].rect},upper_update];
        let p=planner.plan(&[lower,upper],&both,&[],40,40).unwrap();
        assert_eq!((p.pixels,p.occluded_pixels),(6,12));
        assert_eq!(p.copies.len(),1);assert_eq!(p.copies[0].surface,1);
    }

    #[test]
    fn exact_mixed_client_cursor_regions_are_one_shared_submission() {
        let mut batch=PresentBatch::default();
        for r in [Rect{x:2,y:1,w:3,h:2},Rect{x:10,y:5,w:2,h:3},
            Rect{x:0,y:0,w:1,h:2},Rect{x:14,y:8,w:1,h:1}]{
            assert!(batch.add(r,16,10));
        }
        // A cursor rectangle already covered by client damage never adds
        // a second transfer. Holes between disjoint rects are not widened.
        assert!(batch.add(Rect{x:3,y:1,w:1,h:1},16,10));
        assert_eq!((batch.len(),batch.pixels()),(4,15));
        let before=alloc::vec![0xff010203;160];
        let mut expected=before.clone();
        // Independent fully composed final CPU image, not generated from
        // the batch under test.
        for (i,pixel) in expected.iter_mut().enumerate(){
            let(x,y)=(i%16,i/16);
            if ((2..5).contains(&x)&&(1..3).contains(&y))
                ||((10..12).contains(&x)&&(5..8).contains(&y))
                ||(x==0&&y<2)||(x==14&&y==8){
                *pixel=0xff705030+i as u32;
            }
        }
        let mut shown=before;
        let mut calls=0;
        assert!(batch.dispatch(true,|call|{
            calls+=1;
            let Submission::Shared{rects,pixels}=call else{panic!("one shared call")};
            assert_eq!(rects.len(),4);assert_eq!(pixels,15);
            for &[x,y,w,h] in rects {
                for yy in y..y+h{
                    let start=(yy*16+x)as usize;
                    shown[start..start+w as usize].copy_from_slice(&expected[start..start+w as usize]);
                }
            }
            true
        }));
        assert_eq!(calls,1);assert_eq!(shown,expected);
        assert_eq!(shown[4*16+7],0xff010203,"no damage widening");
        let mut calls=0;
        assert!(batch.dispatch(false,|call|{
            calls+=1;
            let Submission::Legacy([_,_,w,h])=call else{panic!("ordinary legacy")};
            assert!(w>0&&h>0);true
        }));
        assert_eq!(calls,4);
    }
    #[test]
    fn failed_shared_partial_never_switches_to_stale_legacy_buffer() {
        let mut batch=PresentBatch::default();
        let patch=Rect{x:3,y:3,w:2,h:2};
        assert!(batch.add(patch,8,8));
        let mut legacy_calls=0;
        let mut shared_calls=0;
        assert!(!batch.dispatch(true,|submission|{
            match submission {
                Submission::Shared{..}=>{shared_calls+=1;false},
                Submission::Legacy(_)=>{legacy_calls+=1;true}
            }
        }));
        assert_eq!((shared_calls,legacy_calls),(1,0));
        // A separate framebuffer was never populated with the previous
        // shared scene. The old partial fallback would report success
        // while many displayed pixels stayed stale. Only full is correct.
        let mut final_image=alloc::vec![0xff445566u32;64];
        let mut old_fallback=alloc::vec![0xff000000u32;64];
        for y in 3..5 {for x in 3..5{
            let i=y*8+x;final_image[i]=0xffaabbcc;
            old_fallback[i]=final_image[i];
        }}
        assert_ne!(old_fallback,final_image);
        old_fallback.copy_from_slice(&final_image);
        assert_eq!(old_fallback,final_image);
    }
    #[test]
    fn completed_optical_pixels_cover_propagated_changes_without_geometry_assumptions() {
        let (w,h) = (128usize,64usize);
        let old = alloc::vec![0xff123456;w*h];
        let mut new = old.clone();
        // A changed rim, separate later blur propagation beyond its footprint,
        // plus an independently composed distant software cursor.
        for (x,y) in [(7,3),(18,3),(8,4),(22,4),(24,17),(25,18),(107,57),(108,58)] {
            new[y*w+x] ^= 0x0000ffff;
        }
        let mut snap = PixelSnapshot::default();
        assert!(snap.capture(&old,w,h));
        let batch = snap.take_batch(&new,w,h).unwrap();
        assert_eq!(batch.rects(), &[[7,3,16,2],[24,17,2,2],[107,57,2,2]]);
        let mut display = old.clone();
        for &[x,y,rw,rh] in batch.rects() {
            for i in y as usize..(y+rh) as usize {
                let a = i*w+x as usize;
                display[a..a+rw as usize].copy_from_slice(&new[a..a+rw as usize]);
            }
        }
        assert_eq!(display,new);
        assert!(snap.take_batch(&new,w,h).is_none()); // one-shot
        assert!(snap.capture(&new,w,h));
        assert_eq!(snap.take_batch(&new,w,h).unwrap().len(),0);
    }
    #[test]
    fn optical_snapshot_rejects_stale_geometry_fragmentation_and_broad_damage() {
        let (w,h)=(64usize,64usize);
        let old=alloc::vec![0u32;w*h];
        let mut snap=PixelSnapshot::default();
        assert!(snap.capture(&old,w,h));
        assert!(snap.take_batch(&old,32,128).is_none()); // same length, different mode
        assert!(!snap.capture(&old,usize::MAX,2));
        assert!(snap.take_batch(&old,w,h).is_none());
        assert!(snap.capture(&old,w,h));
        snap.invalidate();
        assert!(snap.take_batch(&old,w,h).is_none());
        let mut fragmented=old.clone();
        for y in (0..34).step_by(2) { fragmented[y*w+1]=1; }
        assert!(snap.capture(&old,w,h));
        assert!(snap.take_batch(&fragmented,w,h).is_none()); // 17 disjoint bands
        assert!(snap.capture(&old,w,h));
        let changed=alloc::vec![1u32;w*h];
        assert!(snap.take_batch(&changed,w,h).is_none());
    }
    #[test]
    fn batch_bound_and_geometry_rejections_are_transactional() {
        let mut batch=PresentBatch::default();
        assert!(batch.dispatch(true,|_|panic!("empty shared array requests full")));
        for x in 0..16 {assert!(batch.add(Rect{x,y:0,w:1,h:1},32,8));}
        let before=batch.rects;
        assert!(!batch.add(Rect{x:16,y:0,w:1,h:1},32,8));
        assert!(!batch.add(Rect{x:-1,y:0,w:1,h:1},32,8));
        assert!(!batch.add(Rect{x:31,y:0,w:2,h:1},32,8));
        assert_eq!(batch.rects,before);assert_eq!(batch.len(),16);
        // Containing a group of already accepted rectangles safely frees
        // slots without painting more than the explicitly added new region.
        assert!(batch.add(Rect{x:0,y:0,w:16,h:1},32,8));
        assert_eq!((batch.len(),batch.pixels()),(1,16));
        assert!(batch.add(Rect{x:20,y:3,w:2,h:2},32,8));
        let mut calls=0;
        assert!(!batch.dispatch(false,|_|{calls+=1;false}));
        assert_eq!(calls,1);
    }

}
