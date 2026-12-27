extern crate alloc;
use dunit_render::raster::{rr_cov,RR_ALL};
use dunit_render::liquid_glass::{Material,refract,glint};
fn backdrop(w:usize,h:usize)->Vec<u32>{
    (0..w*h).map(|p|{
        let x=p%w;let y=p/w;
        0xff000000|((x as u32%256)<<16)|((y as u32%256)<<8)|((x+y) as u32%256)
    }).collect()
}
#[test]
fn lens_displaces_real_backdrop_samples_and_preserves_center(){
    let (w,h)=(144,112);let r=(20,15,100,82);
    let source=backdrop(w,h);let mut dest=source.clone();
    let mut a=vec![];let mut b=vec![];
    assert!(refract(&mut dest,w,h,r,20,Material::new(14,18,0),0,0,&mut a,&mut b));
    let idx=|x:usize,y:usize|y*w+x;
    let g=|p:u32|(p>>8)&255;
    let red=|p:u32|(p>>16)&255;
    assert!(g(dest[idx(65,18)])+5<g(source[idx(65,18)]));
    assert!(red(dest[idx(24,56)])+5<red(source[idx(24,56)]));
    assert!(g(dest[idx(65,94)])>g(source[idx(65,94)])+5);
    assert_eq!(dest[idx(70,56)],source[idx(70,56)]);
    for y in 0..h as i32 {for x in 0..w as i32 {
        if x<r.0||y<r.1||x>=r.0+r.2||y>=r.1+r.3||rr_cov(x,y,r.0,r.1,r.2,r.3,20,RR_ALL)==0{
            assert_eq!(dest[idx(x as usize,y as usize)],source[idx(x as usize,y as usize)]);
        }
    }}
    let mut second=source.clone();
    assert!(refract(&mut second,w,h,r,20,Material::new(14,18,0),0,0,&mut a,&mut b));
    assert_eq!(dest,second,"scratch reuse deterministic");
}
#[test]
fn zero_defaults_extremes_and_screen_clipping_are_safe() {
    let (w,h)=(62,38);let source=backdrop(w,h);
    let mut a=vec![];let mut b=vec![];let mut dest=source.clone();
    assert!(!refract(&mut dest,w,h,(0,0,62,38),64,Material::new(0,12,0),0,0,&mut a,&mut b));
    glint(&mut dest,w,h,(0,0,62,38),64,Material::new(0,12,0));
    assert_eq!(dest,source);
    assert_eq!(Material::new(i32::MAX,i32::MIN,i32::MAX),Material::new(24,1,255));
    for r in [(-18,-16,48,38),(46,24,64,72),(10,10,1,1),(3,3,7,5)] {
        let mut dest=source.clone();let m=Material::new(24,36,255);
        assert!(refract(&mut dest,w,h,r,64,m,32,4,&mut a,&mut b));
        glint(&mut dest,w,h,r,64,m);
        let radius=64.min(r.2.min(r.3)/2);
        for y in 0..h as i32{for x in 0..w as i32{
            if x<r.0||y<r.1||x>=r.0+r.2||y>=r.1+r.3||rr_cov(x,y,r.0,r.1,r.2,r.3,radius,RR_ALL)==0{
                assert_eq!(dest[y as usize*w+x as usize],source[y as usize*w+x as usize]);
            }
        }}
    }
    assert!(!refract(&mut dest,w,h,(i32::MAX,0,1,1),2,Material::new(24,36,255),32,4,&mut a,&mut b));
}
#[test]
fn directional_glint_without_tint_or_leaks(){
    let (w,h)=(75,64);let r=(8,8,56,48);
    let before=vec![0xff445566;w*h];let mut img=before.clone();
    glint(&mut img,w,h,r,12,Material::new(0,24,180));
    assert_ne!(before,img);
    assert!(img[9*w+35]>before[9*w+35]);
    assert!(img[54*w+35]<before[54*w+35]);
    assert_eq!(img[32*w+36],before[32*w+36]);
    assert_eq!(img[8*w+8],before[8*w+8]);
}
#[test]
fn immutable_padding_allows_adjacent_structure_to_bend_inside_glass(){
    let(w,h)=(80,60);let r=(24,12,42,38);
    let mut bg=vec![0xff000000;w*h];
    for y in 0..h {for x in 8..24{bg[y*w+x]=0xffffffff;}}
    let mut dst=bg.clone();let mut a=vec![];let mut b=vec![];
    assert!(refract(&mut dst,w,h,r,5,Material::new(15,18,0),1,1,&mut a,&mut b));
    assert!(dst[31*w+27]&255>160);
    assert_eq!(dst[31*w+20],bg[31*w+20]);
    assert_eq!(dst[31*w+44],bg[31*w+44]);
}

#[test]
fn physical_profiles_bend_actual_edges_without_changing_center_or_outside(){
    use dunit_style::shell::{GlassMaterial,GlassPreset};
    let (w,h)=(144,112);let r=(20,15,100,82);
    let bg=backdrop(w,h);let mut regular=bg.clone();let mut clear=bg.clone();
    let mut a=vec![];let mut b=vec![];
    for (dst,preset) in [(&mut regular,GlassPreset::Regular),(&mut clear,GlassPreset::Clear)]{
        let material=Material::from_style(GlassMaterial::preset(preset));
        assert!(refract(dst,w,h,r,20,material,0,0,&mut a,&mut b));
        assert_eq!(dst[56*w+70],bg[56*w+70]);
        assert_ne!(dst[19*w+70],bg[19*w+70]);
        for y in 0..h as i32{for x in 0..w as i32{
            if rr_cov(x,y,r.0,r.1,r.2,r.3,20,RR_ALL)==0{assert_eq!(dst[y as usize*w+x as usize],bg[y as usize*w+x as usize]);}
        }}
    }
    assert_ne!(regular,clear);
}
#[test]
fn adaptive_tint_and_pointer_glow_are_bounded_and_directional(){
    use dunit_style::shell::{GlassPreset,GlassMaterial};
    use dunit_render::liquid_glass::{adaptive_tint,glint_interactive};
    let (w,h)=(100,80);let r=(10,10,80,60);
    let material=GlassMaterial::preset(GlassPreset::Regular);
    let bright=vec![0xffeeeeee;w*h];let dark=vec![0xff202020;w*h];
    assert!(adaptive_tint(&bright,w,h,w,r,material,0xffffffff)>>24>
        adaptive_tint(&dark,w,h,w,r,material,0xffffffff)>>24);
    assert!(adaptive_tint(&dark,w,h,w,r,material,0xff000000)>>24>
        adaptive_tint(&bright,w,h,w,r,material,0xff000000)>>24);
    let mut a=dark.clone();let mut b=dark.clone();
    glint_interactive(&mut a,w,h,r,20,Material::from_style(material),Some((14,38)));
    glint_interactive(&mut b,w,h,r,20,Material::from_style(material),Some((84,38)));
    assert_ne!(a,b);assert_eq!(a[40*w+50],dark[40*w+50]);
    let mut extreme=dark.clone();
    glint_interactive(&mut extreme,w,h,r,20,Material::from_style(material),Some((i32::MIN,i32::MAX)));
    let mut absent=dark.clone();
    glint_interactive(&mut absent,w,h,r,20,Material::from_style(material),None);
    assert_eq!(extreme,absent);
    for y in 0..h as i32{for x in 0..w as i32{
        if rr_cov(x,y,r.0,r.1,r.2,r.3,20,RR_ALL)==0{assert_eq!(a[y as usize*w+x as usize],dark[y as usize*w+x as usize]);}
    }}
}
#[test]
fn sdk_convenience_respects_clip_and_none_preserves_pixels(){
    use dunit_style::{Color,shell::GlassPreset};
    use dunit_render::Surface;
    use dunit_ui::Rect;
    let (w,h)=(100,80);
    let bg=backdrop(w,h);let mut dest=bg.clone();
    let rect=Rect{x:10.,y:10.,w:80.,h:60.};
    let clip=Rect{x:30.,y:20.,w:40.,h:40.};
    {
        let mut surface=Surface::new(&mut dest,w,h);
        surface.glass_effect(rect,GlassPreset::None,Color::rgb(255,255,255));
    }
    assert_eq!(dest,bg);
    {
        let mut surface=Surface::new(&mut dest,w,h);
        surface.with_clip(clip,|s|s.glass_effect(rect,GlassPreset::Regular,Color::rgb(255,255,255)));
    }
    assert_ne!(dest,bg);
    for y in 0..h{for x in 0..w{if !(30..70).contains(&x)||!(20..60).contains(&y){assert_eq!(dest[y*w+x],bg[y*w+x]);}}}
}

#[test]
fn zero_displacement_preserves_active_sdk_blur_and_clip() {
    use dunit_style::{Color, shell::{GlassMaterial, GlassPreset}};
    use dunit_render::Surface;
    use dunit_ui::Rect;
    let (w,h)=(96,72);
    let source=(0..w*h).map(|p| if (p%w+p/w)%2==0 {0xff000000} else {0xffffffff}).collect::<Vec<_>>();
    let mut glass=GlassMaterial::preset(GlassPreset::Regular);
    glass.refraction=0; glass.highlight=0;
    let mut blurred=source.clone();
    let mut sharp=source.clone();
    let rect=Rect{x:8.,y:8.,w:80.,h:52.};
    let clip=Rect{x:18.,y:20.,w:40.,h:28.};
    for (out,r) in [(&mut blurred,4),(&mut sharp,0)] {
        Surface::new(out,w,h).with_clip(clip,|s|{
            s.liquid_glass(rect,8.,glass,r,Color::rgb(235,235,235),Some(Color::rgba(0,0,0,0)));
        });
    }
    assert_ne!(blurred[32*w+32],sharp[32*w+32]);
    assert!((blurred[32*w+32]&255).abs_diff(blurred[32*w+33]&255)<10);
    for y in 0..h { for x in 0..w {
        if !(18..58).contains(&x)||!(20..48).contains(&y){assert_eq!(blurred[y*w+x],source[y*w+x]);}
    }}
}

#[test]
fn four_k_bands_use_original_halos_no_seams_or_silent_skip() {
    use dunit_style::shell::{GlassMaterial,GlassPreset};
    let (w,h)=(3840usize,2160usize);
    let at=|x:usize,y:usize|0xff000000|(((x*13+y*23) as u32 &255)<<16)|
        (((x*73+y*37) as u32 &255)<<8)|((x^(y*11)) as u32&255);
    let mut dst=(0..w*h).map(|i|at(i%w,i/w)).collect::<Vec<_>>();
    let glass=Material::from_style(GlassMaterial::preset(GlassPreset::Regular));
    let rect=(0,0,w as i32,h as i32);
    let (mut a,mut b)=(vec![],vec![]);
    assert!(refract(&mut dst,w,h,rect,52,glass,5,2,&mut a,&mut b));
    assert!(a.len()<=4*1024*1024 && b.len()<=4*1024*1024);
    let pad=glass.strength as usize+11;
    let band=(4*1024*1024/w)-3*pad;
    for center in [band,2*band] {
        let start=center-60;
        let cw=112;let ch=120;
        let mut tile=(0..cw*ch).map(|i|at(i%cw,i/cw+start)).collect::<Vec<_>>();
        let mut ta=vec![]; let mut tb=vec![];
        assert!(refract(&mut tile,cw,ch,(0,-(start as i32),w as i32,h as i32),52,glass,5,2,&mut ta,&mut tb));
        for y in 50..70 {
            for x in 0..70 { assert_eq!(dst[(start+y)*w+x],tile[y*cw+x],"tile mismatch at {},{}",x,start+y); }
        }
        assert_ne!(dst[center*w+5],at(5,center));
    }
}

#[path="glass_cache.rs"]
mod glass_cache;
use dunit_style::shell::{GlassMaterial,GlassPreset};
use glass_cache::{Backend,Begin,Cache,Key};
fn memo_key()->Key{
    Key{backend:Backend::Cpu,screen:(190,150),rect:(30,20,112,96),radius:18,
        glass:GlassMaterial{refraction:8,edge_width:14,highlight:165,preset:GlassPreset::Regular},
        blur:2,passes:1}
}
fn actual_optics(buf:&mut[u32],key:Key,a:&mut Vec<u32>,b:&mut Vec<u32>){
    assert!(refract(buf,key.screen.0,key.screen.1,key.rect,key.radius,
        Material::from_style(key.glass),key.blur,key.passes,a,b));
}
#[test]
fn actual_cpu_cached_backdrop_matches_reference_including_halo_and_live_glint(){
    let key=memo_key();let (bw,bh)=key.screen;
    let input=backdrop(bw,bh);let mut a=vec![];let mut b=vec![];
    let mut expected=input.clone();actual_optics(&mut expected,key,&mut a,&mut b);
    let mut cache=Cache::default();let mut first=input.clone();
    assert_eq!(cache.begin(&mut first,key),Begin::Capture);
    actual_optics(&mut first,key,&mut a,&mut b);cache.finish(&first,key);
    assert_eq!(expected,first);
    for pointer in [None,Some((37,21)),Some((140,100)),Some((180,140))]{
        let mut hit=input.clone();assert_eq!(cache.begin(&mut hit,key),Begin::Hit);
        let mut comparison=expected.clone();
        let m=Material::from_style(key.glass);
        dunit_render::liquid_glass::glint_interactive(&mut hit,bw,bh,key.rect,key.radius,m,pointer);
        dunit_render::liquid_glass::glint_interactive(&mut comparison,bw,bh,key.rect,key.radius,m,pointer);
        assert_eq!(hit,comparison,"pointer highlight is painted live above cached optics");
    }
    // A changed input pixel outside the rectangle but inside the true optical
    // support must invalidate and produce exactly the ordinary render.
    let mut changed=input.clone();changed[60*bw+29]^=0x00ffffff;
    let mut expected=changed.clone();actual_optics(&mut expected,key,&mut a,&mut b);
    assert_eq!(cache.begin(&mut changed,key),Begin::Capture);
    actual_optics(&mut changed,key,&mut a,&mut b);cache.finish(&changed,key);
    assert_eq!(changed,expected);
    // Geometry intersecting the screen boundary must use the existing
    // renderer's clipping, never substitute a cached rectangular result.
    let mut clipped=key;clipped.rect=(-1,20,112,96);
    let mut actual=input.clone();let mut expected=input.clone();
    assert_eq!(cache.begin(&mut actual,clipped),Begin::Bypass);
    actual_optics(&mut actual,clipped,&mut a,&mut b);
    actual_optics(&mut expected,clipped,&mut a,&mut b);
    assert_eq!(actual,expected);
}
#[test]
#[ignore="host microbenchmark; no timing threshold in CI"]
fn measure_repeated_small_card_cpu_path(){
    use std::{hint::black_box,time::Instant};
    let k=memo_key();let input=backdrop(k.screen.0,k.screen.1);
    let mut dest=input.clone();let mut a=vec![];let mut b=vec![];
    let mut reference=input.clone();actual_optics(&mut reference,k,&mut a,&mut b);
    let mut cache=Cache::default();
    let mut base_ns=vec![];let mut memo_ns=vec![];
    for _ in 0..800 {
        dest.copy_from_slice(&input);
        let t=Instant::now();actual_optics(&mut dest,k,&mut a,&mut b);
        base_ns.push(t.elapsed().as_nanos());
        assert_eq!(dest,reference);black_box(&dest);
        dest.copy_from_slice(&input);
        let t=Instant::now();
        match cache.begin(&mut dest,k){
            Begin::Hit=>{},
            Begin::Capture=>{actual_optics(&mut dest,k,&mut a,&mut b);cache.finish(&dest,k);}
            Begin::Bypass=>panic!("small card must qualify"),
        }
        memo_ns.push(t.elapsed().as_nanos());
        assert_eq!(dest,reference);black_box(&dest);
    }
    base_ns.sort_unstable();memo_ns.sort_unstable();
    println!("[GLASS-CACHE-HOST] 800 repeats baseline median={}ns p95={}ns cache median={}ns p95={}ns; exact pixels",base_ns[400],base_ns[760],memo_ns[400],memo_ns[760]);
}

#[test]
fn titlebar_glass_only_rounds_top_and_has_no_lower_rim() {
    use dunit_render::liquid_glass::{refract_open_bottom,glint_open_bottom};
    use dunit_render::raster::RR_TOP;
    let (w,h)=(144,90);let r=(20,15,100,32);let radius=14;
    let source=backdrop(w,h);let mut open=source.clone();let mut closed=source.clone();
    let mut a=vec![];let mut b=vec![];
    let glass=Material::new(14,12,180);
    assert!(refract_open_bottom(&mut open,w,h,r,radius,glass,0,0,&mut a,&mut b));
    assert!(refract(&mut closed,w,h,r,radius,glass,0,0,&mut a,&mut b));
    let idx=|x:usize,y:usize|y*w+x;
    assert_ne!(open[idx(65,16)],source[idx(65,16)]);
    assert_eq!(open[idx(65,46)],source[idx(65,46)],"joined bottom has no vertical lens");
    assert_ne!(closed[idx(65,46)],source[idx(65,46)],"control: closed body refracts lower edge");
    assert_ne!(open[idx(20,46)],source[idx(20,46)],"square lower corner receives side lens");
    assert_eq!(closed[idx(20,46)],source[idx(20,46)],"control: closed rounded corner is clipped");
    let plain=vec![0xff445566;w*h];let mut rim=plain.clone();
    glint_open_bottom(&mut rim,w,h,r,radius,glass);
    assert_ne!(rim[idx(65,15)],plain[idx(65,15)]);
    assert_eq!(rim[idx(65,46)],plain[idx(65,46)],"straight seam has no specular line");
    for y in 0..h as i32{for x in 0..w as i32{
        if x<r.0||y<r.1||x>=r.0+r.2||y>=r.1+r.3||rr_cov(x,y,r.0,r.1,r.2,r.3,radius,RR_TOP)==0{
            assert_eq!(rim[idx(x as usize,y as usize)],plain[idx(x as usize,y as usize)]);
            assert_eq!(open[idx(x as usize,y as usize)],source[idx(x as usize,y as usize)]);
        }
    }}
}
