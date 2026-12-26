//! Run from the DunitOS checkout with tools/test_dwm_host.sh.
extern crate alloc;
#[allow(dead_code)]
#[path = "../../../../runtime/dunit-render/src/raster.rs"] mod raster;
use raster::{rr_cov, RR_ALL};
#[path = "corner_clip.rs"] mod corner_clip;
use corner_clip::{coverage,write_filtered_row,Shape};

#[test]
fn clipping_the_finished_surface_restores_the_original_backdrop() {
    let (bw,bh)=(41,26);
    for &(rect,radius) in &[((3,4,27,19),7),((-6,-3,31,29),128),
            ((37,18,14,18),6),((3,4,1,7),7),((3,4,27,19),0)] {
        let (x,y,w,h)=rect;
        let r=radius.min(w/2).min(h/2);
        let before:Vec<_>=(0..bw*bh).map(|p|0x273b4d00+(p as u32%255)).collect();
        let mut frame=before.clone();
        let mut saved=vec![];
        let shape=Shape::new(rect,radius);
        shape.capture(&frame,bw,bh,&mut saved);
        for py in y.max(0)..(y+h).min(bh as i32) {
            for px in x.max(0)..(x+w).min(bw as i32) {
                frame[py as usize*bw+px as usize]=0xffedb217;
            }
        }
        shape.composite(&mut frame,bw,bh,&saved);
        for py in 0..bh as i32 {
            for px in 0..bw as i32 {
                let idx=py as usize*bw+px as usize;
                let inside=px>=x && py>=y && px<x+w && py<y+h;
                let cov=if inside { rr_cov(px,py,x,y,w,h,r,RR_ALL) } else {0};
                assert_eq!(frame[idx],coverage(before[idx],0xffedb217,cov));
                assert_eq!(shape.contains(px,py),cov>=128);
            }
        }
        assert!(saved.len()<=4*(r*r) as usize);
    }
}
#[test]
fn rounding_affects_bottom_corners_and_preserves_partial_coverage() {
    let shape=Shape::new((2,2,20,20),8);
    assert!(!shape.contains(2,2) && !shape.contains(21,2));
    assert!(!shape.contains(2,21) && !shape.contains(21,21));
    assert!(shape.contains(12,21));
    assert_eq!(coverage(0x00000000,0xffffffff,128),0x80ffffff);
    assert_eq!(coverage(0xaabbccdd,0xffffffff,0),0xaabbccdd);
}
#[test]
fn clipped_blur_never_writes_a_rectangular_halo() {
    let rect=(-2,-3,16,16);
    let src=[0xffffffffu32;12];
    for y in 0..13 {
        let mut dst=[0x12345678;12];
        write_filtered_row(&mut dst,&src,0,y,rect,7);
        for x in 0..12 {
            assert_eq!(dst[x as usize],coverage(0x12345678,0xffffffff,rr_cov(x,y,-2,-3,16,16,7,RR_ALL)));
        }
    }
    let mut dst=[0;12];
    write_filtered_row(&mut dst,&src,0,0,rect,0);
    assert_eq!(dst,src);
}
