//! Host regressions import the production effect implementation. The painter
//! stub copies the test client's own surface, allowing lifetime assertions.
extern crate alloc;
use alloc::vec::Vec;
#[path = "animation.rs"] mod animation;
#[path = "lua_policy.rs"] mod lua_policy;
#[derive(Clone, Copy, Default)]
struct Theme { border_focused:u32,border_unfocused:u32,title_focused:u32,title_unfocused:u32 }
fn report_genie(_:u32,_:usize){}
struct Layout;
struct Font;
struct Applications;
#[derive(Clone, Copy, Default)]
struct Effects { blur:bool,blur_radius:i32,shadow:i32,corner_radius:i32 }
#[derive(Clone)]
struct Win { pid:u32,id:u32,cx:i32,cy:i32,sw:i32,sh:i32,border:i32,title_h:i32,opacity:u8,
    alive:bool,minimized:bool,ws:usize,buf_ptr:*const u8,buf_size:usize,surface_w:i32,surface_h:i32 }
impl Win { fn shell_id(&self)->u32 {self.id} fn outer(&self)->(i32,i32,i32,i32){(self.cx-self.border,self.cy-self.border-self.title_h,
    self.sw+2*self.border,self.sh+2*self.border+self.title_h)} }
fn blend_pixel(back:&mut[u32],bw:usize,bh:usize,x:i32,y:i32,pixel:u32){
    if x>=0 && y>=0 && (x as usize)<bw && (y as usize)<bh {back[y as usize*bw+x as usize]=pixel;}
}
mod window_painter {
    use super::*;
    pub fn paint(back:&mut[u32],_bw:usize,_bh:usize,w:&Win,_focused:bool,alpha:i32,
        _theme:&Theme,_layout:&Layout,_skin:&dunit_style::shell::Visuals,_fx:&Effects,_font:Option<&Font>,_apps:&Applications,
        _mx:i32,_my:i32,_backing:&mut Vec<u32>,_logged:&mut bool,_a:&mut Vec<u32>,_b:&mut Vec<u32>){
        let count=(w.surface_w*w.surface_h)as usize;
        assert!(count*4<=w.buf_size);
        let pixels=unsafe{core::slice::from_raw_parts(w.buf_ptr as *const u32,count)};
        for (dst,src) in back.iter_mut().zip(pixels){*dst=((alpha as u32)<<24)|(src&0x00ff_ffff);}
    }
}
#[path = "window_effects.rs"] mod window_effects;
#[test]
fn properties_compose_independent_of_submission_order_and_commit_once(){
    use lua_policy::Property::*;
    let mut f=window_effects::Effects::new();
    assert!(!f.animating(10));
    let w=window();
    let unit=animation::UNIT as i64;
    for (property,from,to) in [(TranslationX,0,5),(Scale,unit,unit*2),(X,10,20),(Width,2,4),
        (Y,10,30),(TranslationY,0,-3),(Height,2,6)] {
        assert!(f.scalar(w.id,property,10,100,from,to,animation::Easing::linear()));
    }
    assert!(f.animating(109));
    assert!(!f.animating(110));
    assert!(f.take_geometry_commits(&[w.clone()],109).is_empty());
    let commits=f.take_geometry_commits(&[w.clone()],110);
    assert_eq!(commits,alloc::vec![window_effects::GeometryCommit{window_id:1,cx:25,cy:27,width:8,height:12}]);
    assert!(f.take_geometry_commits(&[w.clone()],111).is_empty());
    let mut changed=w; changed.cx=25;changed.cy=27;changed.sw=8;changed.sh=12;
    let (visual,_,_)=f.visual(&changed,111,&Theme::default(),&Effects::default());
    assert_eq!((visual.cx,visual.cy,visual.sw,visual.sh),(25,27,8,12));
}
#[test]
fn all_style_properties_keep_final_values_and_color_channels(){
    use lua_policy::Property::*;
    let mut f=window_effects::Effects::new();let w=window();
    for (property,from,to) in [(Opacity,65535,32768),(Blur,0,7),(Shadow,0,12),(CornerRadius,0,17),
        (Color,0xff000000u32 as i64,0xff80c0ffu32 as i64)] {
        assert!(f.scalar(1,property,1,100,from,to,animation::Easing::linear()));
    }
    let (_,theme,style)=f.visual(&w,u64::MAX,&Theme::default(),&Effects::default());
    assert_eq!(theme.title_focused,0xff80c0ff);
    assert!(style.blur);assert_eq!((style.blur_radius,style.shadow,style.corner_radius),(7,12,17));
    assert_eq!(f.alpha(1,u64::MAX),127);
    assert!(!f.scalar(1,Opacity,1,1,-1,1,animation::Easing::linear()));
}
#[test]
fn explicit_geometry_cancellation_drains_only_its_prior_geometry_tracks(){
    use lua_policy::Property::*;
    let mut effects=window_effects::Effects::new();
    let w=window();
    let mut other=w.clone();other.id=w.id+1;
    let unit=animation::UNIT as i64;
    assert!(effects.scalar(w.id,X,10,500,40,90,animation::Easing::linear()));
    assert!(effects.scalar(w.id,Width,10,500,5,50,animation::Easing::linear()));
    assert!(effects.scalar(w.id,Scale,10,500,unit,2*unit,animation::Easing::linear()));
    assert!(effects.scalar(w.id,Opacity,10,500,unit,unit/2,animation::Easing::linear()));
    assert!(effects.scalar(other.id,TranslationY,10,500,0,9,animation::Easing::linear()));
    assert!(effects.cancel_geometry(w.id));
    assert!(!effects.cancel_geometry(w.id));
    let commits=effects.take_geometry_commits(&[w.clone(),other.clone()],511);
    assert_eq!(commits.len(),1);assert_eq!(commits[0].window_id,other.id);
    assert_eq!(effects.alpha(w.id,511),127);
}
#[test]
fn snapshots_survive_client_buffer_retirement_and_reverse(){
    let mut client=alloc::vec![0xff123456u32;4];let mut w=window();
    w.buf_ptr=client.as_ptr()as *const u8;w.buf_size=16;
    let theme=Theme::default();let fx=Effects::default();
    let style=window_effects::PaintStyle{visuals:&skin(),theme:&theme,layout:&Layout,effects:&fx,font:None,apps:&Applications};
    let mut f=window_effects::Effects::new();
    assert!(!f.configure(1,animation::Effect::Fade,100,animation::Easing::linear(),0));
    f.start(&w,&[],0,0,(10,10,1,1),0,100,animation::Effect::Fade,animation::Easing::linear(),true,&style);
    assert!(f.covers(1,1));
    assert_eq!(f.snapshot_geometry(1),Some(((0,0,2,2),(10,10,1,1))));
    assert_eq!(f.snapshot_geometry(99),None);
    let mut other_workspace=alloc::vec![0u32;16*16];
    f.paint(&mut other_workspace,16,16,25,1);
    assert!(other_workspace.iter().all(|pixel|*pixel==0));
    client.fill(0xffabcdef);drop(client);
    let mut frame=alloc::vec![0u32;16*16];f.paint(&mut frame,16,16,25,0);
    let pixel=frame.iter().find(|p|**p!=0).copied().unwrap();
    assert_eq!(pixel&0x00ffffff,0x123456);
    let before=pixel>>24;
    w.minimized=true;f.restore(&w,25,100);
    frame.fill(0);f.paint(&mut frame,16,16,25,0);
    assert_eq!(frame.iter().find(|p|**p!=0).copied().unwrap()>>24,before);
    f.prune(&[w.clone()],1000);assert!(!f.covers(1,1000));
    frame.fill(0);f.paint(&mut frame,16,16,1000,0);assert!(frame.iter().all(|p|*p==0));
}
#[test]
fn unmap_discards_only_its_snapshot_and_geometry_style_tracks() {
    use lua_policy::Property::{Opacity, X};
    let pixels = [0xff123456u32; 4];
    let other_pixels = [0xffabcdefu32; 4];
    let mut w = window();
    w.buf_ptr = pixels.as_ptr() as *const u8; w.buf_size = 16;
    let mut other = w.clone();
    other.id = 2; other.cx = 8; other.buf_ptr = other_pixels.as_ptr() as *const u8;
    let theme = Theme::default(); let fx = Effects::default();
    let style = window_effects::PaintStyle {
        visuals: &skin(), theme: &theme, layout: &Layout, effects: &fx,
        font: None, apps: &Applications,
    };
    let mut effects = window_effects::Effects::new();
    for win in [&w, &other] {
        effects.start(win, &[], 0, 0, win.outer(), 0, 100,
            animation::Effect::Fade, animation::Easing::linear(), true, &style);
        assert!(effects.scalar(win.id, Opacity, 0, 100, 65535, 32768, animation::Easing::linear()));
        assert!(effects.scalar(win.id, X, 0, 100, win.cx as i64, win.cx as i64 + 4, animation::Easing::linear()));
        assert!(effects.covers(win.id, 1));
    }
    effects.surface_lost(w.id);
    effects.surface_lost(w.id); // retry must not affect its neighbour
    assert!(!effects.covers(w.id, 1));
    assert_eq!(effects.snapshot_geometry(w.id), None);
    assert_eq!(effects.alpha(w.id, 100), 255);
    assert_eq!(effects.input_geometry(&w, 100).cx, w.cx);
    assert!(effects.covers(other.id, 1));
    assert!(effects.snapshot_geometry(other.id).is_some());
    assert_eq!(effects.alpha(other.id, 100), 127);
    assert_eq!(effects.input_geometry(&other, 100).cx, other.cx + 4);
    let mut frame = [0u32; 16 * 16];
    effects.paint(&mut frame, 16, 16, 25, 0);
    assert!(frame.iter().all(|pixel| pixel & 0x00ff_ffff != 0x123456));
    assert!(frame.iter().any(|pixel| pixel & 0x00ff_ffff == 0xabcdef));
}

#[test]
fn completed_minimize_retained_only_for_live_minimized_window(){
    let pixels=alloc::vec![0xff123456u32;4];let mut w=window();w.buf_ptr=pixels.as_ptr()as *const u8;w.buf_size=16;
    let theme=Theme::default();let fx=Effects::default();
    let style=window_effects::PaintStyle{visuals:&skin(),theme:&theme,layout:&Layout,effects:&fx,font:None,apps:&Applications};
    let mut f=window_effects::Effects::new();
    f.minimize(&w,&[],0,0,(10,10,1,1),animation::Edge::Bottom,0,100,&style);
    w.minimized=true;f.prune(&[w.clone()],1000);
    assert!(f.configure(1,animation::Effect::Scale,100,animation::Easing::linear(),1000));
    w.alive=false;f.prune(&[w],2000);
    assert!(!f.configure(1,animation::Effect::Fade,100,animation::Easing::linear(),2000));
    f.clear();
    assert!(!f.covers(1,2000));
}
#[test]
fn directional_targets_use_wide_arithmetic(){
    let (effect,curve)=window_effects::preset("genie",(0,0,10,10),(100,0,2,2));
    assert_eq!(effect,animation::Effect::Genie(animation::Edge::Right));
    assert_eq!(curve.sample(0),0);
    assert_eq!(window_effects::target_edge((i32::MIN,0,1,1),(i32::MAX,0,1,1)),animation::Edge::Right);
    assert_eq!(animation::Descriptor::new(animation::Effect::Fade,42,animation::Easing::linear()).unwrap().duration_ms(),42);
}
fn window()->Win {Win{pid:17,id:1,cx:0,cy:0,sw:2,sh:2,border:0,title_h:0,opacity:255,alive:true,minimized:false,ws:0,
    buf_ptr:core::ptr::null(),buf_size:0,surface_w:2,surface_h:2}}

fn skin() -> dunit_style::shell::Visuals {
    let base=dunit_style::parse(include_str!("../../../../assets/dwm/sdk/dark.dss")).unwrap();
    let sheet=dunit_style::parse_with_tokens(include_str!("../../../../assets/dwm/sdk/shell.dss"),&base.tokens).unwrap();
    dunit_style::shell::Visuals::from_tokens(&sheet.tokens).unwrap()
}

fn template(slot: u32, property: Option<lua_policy::Property>, from: i64, to: i64) -> lua_policy::Animation {
    lua_policy::Animation {
        window_id: 0, target: slot, property, from, to, duration_ms: 200,
        effect: if slot == lua_policy::motion::MINIMIZE { lua_policy::Effect::Genie }
                else if slot == lua_policy::motion::MAXIMIZE { lua_policy::Effect::Scale }
                else { lua_policy::Effect::Fade },
        curve: core::array::from_fn(|i| (i * 65535 / 32) as i32),
    }
}

#[test]
fn presentation_never_commits_intermediate_sizes_and_zoom_can_reverse() {
    use lua_policy::{motion::*, Property::*};
    let mut effects = window_effects::Effects::new();
    effects.profile = Profile::new(alloc::vec![
        template(OPEN, Some(Scale), 52428, 65535),
        template(OPEN, Some(Opacity), 0, 65535),
        template(MAXIMIZE, None, 0, 0),
    ]).unwrap();
    let mut w = window();
    w.sw = 500;
    w.sh = 400;
    effects.transition(&w, None, 100, true);
    assert_eq!(effects.input_geometry(&w, 100).outer(), (50,40,400,320));
    assert_eq!(effects.entrance(1,100,255), 0);
    assert_eq!(effects.entrance(1,300,0), 255);
    assert_eq!(effects.logical_geometry(&w, 150).outer(), w.outer());
    assert!(effects.take_geometry_commits(&[w.clone()], 150).is_empty());
    let original = w.outer();
    w.sw = 1000;
    effects.transition(&w, Some(original), 300, true);
    let middle = effects.input_geometry(&w,400).outer();
    assert!((749..=750).contains(&middle.2));
    w.sw = 500;
    effects.transition(&w,Some(middle),400,true);
    assert_eq!(effects.input_geometry(&w,400).outer(), middle);
    assert_eq!(effects.input_geometry(&w,600).outer(), original);
    effects.transition(&w,None,600,false);
    assert_eq!(effects.input_geometry(&w,600).outer(), original);
    assert!(!effects.animating(600));
}

#[test]
fn genie_reverses_twice_without_a_pixel_jump() {
    use lua_policy::motion::*;
    let mut effects = window_effects::Effects::new();
    effects.profile = Profile::new(alloc::vec![template(MINIMIZE,None,0,0)]).unwrap();
    let pixels = [0xff112233u32; 32*32];
    let mut w = window();
    w.buf_ptr = pixels.as_ptr().cast();
    w.buf_size = pixels.len()*4;
    w.sw = 32; w.sh = 32; w.surface_w = 32; w.surface_h = 32;
    let style = window_effects::PaintStyle {
        visuals: &skin(), theme: &Theme::default(), layout: &Layout, effects: &Effects::default(),
        font: None, apps: &Applications,
    };
    let minimize = |e: &mut window_effects::Effects, t| {
        e.minimize(&w,&[],0,0,(80,80,8,8),animation::Edge::Bottom,t,100,&style)
    };
    let frame = |e: &mut window_effects::Effects, t| {
        let mut pixels = alloc::vec![0; 100*100];
        e.paint(&mut pixels,100,100,t,0);
        pixels
    };
    minimize(&mut effects,0);
    let mid = frame(&mut effects,100);
    assert!(mid.iter().filter(|&&c|c != 0).count() > 64);
    effects.restore(&w,100,100);
    assert_eq!(frame(&mut effects,100),mid);
    let back = frame(&mut effects,150);
    assert_ne!(back,mid);
    minimize(&mut effects,150);
    assert_eq!(frame(&mut effects,150),back);
    assert!(!effects.animating(360));
}

#[test]
fn genie_curves_share_a_clock_and_cannot_cross() {
    use lua_policy::motion::*;
    let lead = template(MINIMIZE, None, 0, 0);
    let mut tail = lead.clone();
    tail.target = GENIE_TAIL;
    assert!(Profile::new(alloc::vec![tail.clone()]).is_err());
    tail.duration_ms += 1;
    assert!(Profile::new(alloc::vec![lead.clone(), tail.clone()]).is_err());
    tail.duration_ms = lead.duration_ms;
    tail.curve[16] += 10;
    assert!(Profile::new(alloc::vec![lead.clone(), tail.clone()]).is_err());
    tail.curve[16] -= 20;
    assert!(Profile::new(alloc::vec![lead, tail]).is_ok());
}

#[test]
fn close_scales_and_fades_the_detached_surface_until_retirement() {
    use lua_policy::{motion::*, Property::*};
    let mut effects = window_effects::Effects::new();
    effects.profile = Profile::new(alloc::vec![
        template(CLOSE,Some(Scale),65535,32768),
        template(CLOSE,Some(Opacity),65535,0),
    ]).unwrap();
    let mut w = window();
    let pixels = alloc::vec![0xff123456u32;32*32];
    w.buf_ptr = pixels.as_ptr().cast();
    w.buf_size = pixels.len()*4;
    w.sw = 32; w.sh = 32; w.surface_w = 32; w.surface_h = 32;
    let style = window_effects::PaintStyle {
        visuals: &skin(), theme: &Theme::default(), layout: &Layout, effects: &Effects::default(),
        font: None, apps: &Applications,
    };
    effects.start(&w,&[],0,0,w.outer(),0,80,animation::Effect::Fade,
        animation::Easing::linear(),true,&style);
    drop(pixels);
    let mut frame = [0;32*32];
    effects.prune(&[],100);
    effects.paint(&mut frame,32,32,100,0);
    assert_eq!(frame[0],0);
    assert!((127..=128).contains(&(frame[16*32+16] >> 24)));
    assert_eq!(frame.iter().filter(|&&c|c != 0).count(),24*24);
    effects.prune(&[],200);
    assert!(effects.snapshot_geometry(w.id).is_none());
}
