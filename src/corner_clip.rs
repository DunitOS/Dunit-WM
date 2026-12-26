//! Clip the *finished* frame, client and any backdrop filter with the same AA
//! silhouette. Only underlay pixels in the four cut corners are retained.
use super::{rr_cov, RR_ALL};
use alloc::vec::Vec;

#[derive(Clone, Copy)]
pub(super) struct Shape {
    rect: (i32, i32, i32, i32),
    radius: i32,
}
impl Shape {
    pub fn new(rect: (i32, i32, i32, i32), radius: i32) -> Self {
        Self { rect, radius: radius.min(rect.2 / 2).min(rect.3 / 2).max(0) }
    }
    pub fn contains(self, px: i32, py: i32) -> bool {
        let (x, y, w, h) = self.rect;
        px >= x && py >= y && px < x + w && py < y + h
            && rr_cov(px, py, x, y, w, h, self.radius, RR_ALL) >= 128
    }
    fn edges(self, bw: usize, bh: usize, mut visit: impl FnMut(usize,u32)) {
        let (x,y,w,h) = self.rect;
        let r = self.radius;
        if r == 0 { return; }
        for top in [y,y+h-r] {
            for left in [x,x+w-r] {
                for py in top.max(0)..(top+r).min(bh as i32) {
                    for px in left.max(0)..(left+r).min(bw as i32) {
                        let c = rr_cov(px,py,x,y,w,h,r,RR_ALL);
                        if c < 255 { visit(py as usize * bw + px as usize,c); }
                    }
                }
            }
        }
    }
    pub fn capture(self, frame: &[u32], bw: usize, bh: usize, saved: &mut Vec<u32>) {
        saved.clear();
        self.edges(bw,bh,|i,_| saved.push(frame[i]));
    }
    pub fn composite(self, frame: &mut [u32], bw: usize, bh: usize, saved: &[u32]) {
        let mut old = saved.iter().copied();
        self.edges(bw,bh,|i,c| {
            let bg = old.next().unwrap();
            frame[i] = coverage(bg,frame[i],c);
        });
    }
}
/// Interpolate in premultiplied space and return straight ARGB (the renderer's
/// format). A white curve on a transparent snapshot stays white, not grey.
#[inline]
pub(super) fn coverage(bg:u32, fg:u32, c:u32)->u32 {
    if c==0 { return bg; }
    if c==255 { return fg; }
    let da=bg>>24;
    let sa=fg>>24;
    let back=da*(255-c);
    let front=sa*c;
    let weight=back+front;
    if weight==0 { return 0; }
    let ch=|s:u32| (((bg>>s)&255)*back + ((fg>>s)&255)*front + weight/2)/weight;
    (((weight+127)/255)<<24)|(ch(16)<<16)|(ch(8)<<8)|ch(0)
}

/// Replace a span of filtered pixels through the same screen-space mask;
/// interior spans use a plain memcpy.
pub(super) fn write_filtered_row(dst:&mut[u32], src:&[u32], left_x:i32, py:i32,
    rect:(i32,i32,i32,i32), radius:i32) {
    let (x,y,w,h)=rect;
    let c=radius.clamp(0,(w.min(h)/2).max(0));
    if c == 0 || (py >= y+c && py < y+h-c) {
        dst.copy_from_slice(src);
        return;
    }
    let left=(x+c-left_x).clamp(0,dst.len() as i32) as usize;
    let right=(x+w-c-left_x).clamp(0,dst.len() as i32) as usize;
    dst[left..right].copy_from_slice(&src[left..right]);
    for xx in (0..left).chain(right..dst.len()) {
        dst[xx]=coverage(dst[xx],src[xx],rr_cov(left_x+xx as i32,py,x,y,w,h,c,RR_ALL));
    }
}
