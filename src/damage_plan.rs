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

}
