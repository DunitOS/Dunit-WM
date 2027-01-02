//! Native declarative desktop widgets. Widgets are painted below windows; the
//! caller must route only unobscured pointer events. No worker runs in paint.
use super::*;
use alloc::{format, string::String, vec, vec::Vec};
use core::cell::RefCell;
use dunit_style::{cascade::NodeStyle, Cascade, Style};
use settings::widget_tree::{Action, Align, ImageFit, Kind, Node, Placed, Rect, Source, WidgetSpec};
#[path="widget_primitives.rs"] mod primitives;

pub const TARGET_BASE: u32 = 1152;
pub const TARGET_END: u32 = 1663;
const MAX_WIDGETS: usize = 8;
const NODES_PER_WIDGET: usize = 64;
const DIRECTORY_LIMIT: usize = 64;
pub const USER_WIDGETS_DIR: &str = "/persist/config/dwm/widgets";
const DOCUMENT_LIMIT: usize = 64 * 1024;
const IMAGE_BUDGET: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Hit {
    pub target: u32,
    pub slider: bool,
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Sample {
    memory: Option<u32>,
    process: Option<u64>,
    uptime: Option<u64>,
    unix: Option<u64>,
}
impl Sample {
    fn read() -> Self {
        let mut stats=libdunit::SystemStats::default();
        let valid=libdunit::get_system_stats(&mut stats)>=0;
        let mut clock=[0u64;2];
        let unix=(libdunit::syscall2(libdunit::SYSCALL_CLOCK_GET_TIME,0,clock.as_mut_ptr() as usize)>=0)
            .then_some(clock[0]);
        Self {
            memory: (valid&&stats.pmm_total_bytes>0).then(||stats.memory_used_percent()),
            process: valid.then(||stats.live_processes()),
            uptime: (valid&&stats.uptime_available!=0&&stats.uptime_hz>0)
                .then(||stats.uptime_ticks/stats.uptime_hz),
            unix,
        }
    }
}
struct NodePaint {
    normal: Style,
    hover: Style,
    image: Option<dunit_image::Image>,
    action: Option<settings::policy::Action>,
    lua_text: Option<String>,
    lua_color: Option<u32>,
}
type Glass = dunit_style::shell::GlassMaterial;

struct Widget {
    spec: WidgetSpec,
    normal: Style,
    nodes: Vec<NodePaint>,
    rect: Rect,
    placed: Vec<Placed>,
    stats: Sample,
    sampled_at: Option<u64>,
    lua_at: Vec<Option<u64>>,
    backdrop: RefCell<crate::glass_cache::Cache>,
}
#[derive(Default)]
pub struct DesktopWidgets {
    widgets: Vec<Widget>,
    // Complete wallpaper + widgets only. Never store client or panel pixels.
    backdrop: Vec<u32>,
    backdrop_key: Option<(usize, usize, u64, bool)>,
    revision: u64,
    area: Option<Rect>,
    hover: Option<Hit>,
    pointer: Option<(usize,i32,i32)>,
}
fn widget_optics(w:&Widget,base:Glass,fx:&Effects)->(Glass,i32) {
    let glass=base.with_style(&w.normal);
    let radius=style_number(&w.normal,"corner-radius",glass.radius(fx.widget_radius()),0,64);
    (glass,radius)
}
fn target(widget:usize,node:usize)->u32 {
    TARGET_BASE+(widget*NODES_PER_WIDGET+node) as u32
}
fn indices(target_id:u32)->Option<(usize,usize)> {
    if !(TARGET_BASE..=TARGET_END).contains(&target_id) { return None; }
    let i=(target_id-TARGET_BASE) as usize;
    Some((i/NODES_PER_WIDGET,i%NODES_PER_WIDGET))
}
pub fn is_desktop_target(target_id:u32)->bool { indices(target_id).is_some() }
fn tuple(r:Rect)->(i32,i32,i32,i32) { (r.x,r.y,r.w,r.h) }
fn contains(r:Rect,x:i32,y:i32)->bool {
    r.w>0 && r.h>0 && x>=r.x && y>=r.y && x<r.x+r.w && y<r.y+r.h
}
fn style_color(style:&Style,key:&str,fallback:u32)->u32 {
    style.color(key).map(|c|((c.a as u32)<<24)|((c.r as u32)<<16)|((c.g as u32)<<8)|c.b as u32).unwrap_or(fallback)
}
fn style_number(style:&Style,key:&str,fallback:i32,lo:i32,hi:i32)->i32 {
    style.number(key).filter(|v|v.is_finite()).map(|v|v as i32).unwrap_or(fallback).clamp(lo,hi)
}
fn tag(kind:Kind)->&'static str {
    match kind {Kind::Row=>"Row",Kind::Column=>"Column",Kind::Grid=>"Grid",Kind::Text=>"Text",
        Kind::Stack=>"Stack",Kind::Image=>"Image",Kind::Button=>"Button",Kind::Check=>"Check",Kind::Slider=>"Slider",Kind::Progress=>"Progress",Kind::Ring=>"Ring",Kind::Calendar=>"Calendar",Kind::Clock=>"Clock"}
}
fn resolve(cascade:&Cascade,kind:&str,id:&str,class:&str,hover:bool)->Style {
    let classes:Vec<&str>=class.split_whitespace().collect();
    cascade.resolve(&NodeStyle{element:kind,id:Some(id),classes:&classes,
        states:if hover {&["hover"]}else{&[]}})
}
fn load_image(path:&str)->Option<dunit_image::Image>{
    // SVG rasterization is bounded by the requested side; RGBA is fixed 32x32.
    // Preflight legacy bitmap dimensions and bytes before allocating its pixel buffer.
    if path.ends_with(".bmp"){
        let bytes=libdunit::read_binary(path,1024*1024)?;
        if bytes.len()<54||bytes.get(..2)!=Some(b"BM"){return None;}
        let width=i32::from_le_bytes(bytes.get(18..22)?.try_into().ok()?);
        let height=i32::from_le_bytes(bytes.get(22..26)?.try_into().ok()?);
        if !(1..=512).contains(&width)||!(1..=512).contains(&height.checked_abs()?){return None;}
        crate::desktop_resources::image_result(path,dunit_image::decode(&bytes))
    }else{
        crate::desktop_resources::image_result(path,dunit_image::load(path,128,128))
    }
}
fn allowed(action:&str,apps:&Applications)->bool {
    settings::policy::action(action,apps).is_ok()
}
fn catalog(dir:&str)->Result<(usize,Vec<String>),&'static str>{
    let mut entries=vec![libdunit::DirEntry::empty();DIRECTORY_LIMIT+1];
    let count=libdunit::readdir(dir,&mut entries);
    if count==libdunit::ENOENT{return Ok((0,Vec::new()));}
    if count<0{return Err("directory unreadable");}
    if count as usize>DIRECTORY_LIMIT{return Err("directory exceeds file limit");}
    let mut ids:Vec<String>=entries[..count as usize].iter()
        .filter(|e|e.file_type==libdunit::FILE_TYPE_FILE)
        .filter_map(|e|e.name().strip_suffix(".toml"))
        .filter(|s|!s.is_empty()&&s.len()<=48&&s.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_'||b==b'-'))
        .map(String::from).collect();
    ids.sort();ids.dedup();
    Ok((count as usize,ids))
}
/// Return one sorted entry per ID; a persistent user document owns its ID.
/// Invalid user documents are subsequently rejected rather than executing the
/// stock document's potentially different actions.
fn merge_catalog(system:Vec<String>,user:Vec<String>)->Vec<(String,bool)>{
    let mut entries:Vec<(String,bool)>=system.into_iter().map(|id|(id,false)).collect();
    for id in user{
        if let Some(record)=entries.iter_mut().find(|r|r.0==id){record.1=true;}
        else{entries.push((id,true));}
    }
    entries.sort_by(|a,b|a.0.cmp(&b.0));
    entries
}
impl DesktopWidgets {
    /// Resolve a bounded catalog at configuration load. Existing v1 clock /
    /// monitor files have no version marker and are handled by the legacy path.
    /// Invalid individual files do not remove other widgets or the shell.
    pub fn load(cfg:&settings::Config)->Self {
        let mut out=Self::default();
        let directory = cfg.settings.widgets.directory.as_str();
        let (system_count,system)=match catalog(directory){
            Ok(found)=>found,
            Err(reason)=>{libdunit::println(&format!("gui_server: system widget catalog rejected: {}",reason));(0,Vec::new())}
        };
        let user=match catalog(USER_WIDGETS_DIR){
            Ok((count,ids)) if count.saturating_add(system_count)<=DIRECTORY_LIMIT=>ids,
            Ok(_)=>{libdunit::println("gui_server: user widget catalog rejected: combined file budget exceeded");Vec::new()},
            Err(reason)=>{libdunit::println(&format!("gui_server: user widget catalog rejected: {}",reason));Vec::new()}
        };
        let names=merge_catalog(system,user);
        let mut cascade=Cascade::new();
        if !cfg.shell.stylesheet.is_empty() {
            if let (Ok(profile),Some(bytes))=(crate::shell_theme::prepare(cfg),
                libdunit::read_binary(&cfg.shell.stylesheet,DOCUMENT_LIMIT)) {
                if let Ok(source)=core::str::from_utf8(&bytes) {
                    if let Ok(sheet)=dunit_style::parse_with_tokens(source,&profile.tokens) {
                        cascade.push(sheet);
                    }
                }
            }
        }
        let mut image_used=0usize;
        for (id,user) in names {
            let dir=if user{USER_WIDGETS_DIR}else{directory};
            let path=format!("{}/{}.toml",dir,id);
            let bytes=match libdunit::read_binary_checked(&path,settings::widget_tree::MAX_DOCUMENT){
                Ok(bytes)=>bytes,Err(code)=>{libdunit::println(&format!("gui_server: widget {} read rejected errno={}",path,code));continue;}
            };
            let source=match core::str::from_utf8(&bytes){
                Ok(text)=>text,Err(_)=>{libdunit::println(&format!("gui_server: widget {} UTF-8 rejected",path));continue;}
            };
            match settings::widget_tree::document_version(source){
                Ok(Some(2))=>{},
                Ok(_)=>{if user{libdunit::println(&format!("gui_server: user widget {} rejected: expected version=2",id));}continue;}
                Err(e)=>{libdunit::println(&format!("gui_server: widget {} version rejected {}: {}",path,e.line,e.reason));continue;}
            }
            if out.widgets.len() >= MAX_WIDGETS {
                libdunit::println("gui_server: desktop widget catalog exceeds active widget budget");
                break;
            }
            let spec=match WidgetSpec::parse(&id,source,|action|allowed(action,&cfg.apps)) {
                Ok(spec)=>spec,
                Err(e)=>{libdunit::println(&format!("gui_server: widget {} rejected {}: {}",path,e.line,e.reason));continue;}
            };
            if !spec.enabled {continue;}
            // Root styling is independent from its layout element.
            let normal=resolve(&cascade,"Widget",&id,&spec.nodes[spec.root].class,false);
            let mut nodes=Vec::with_capacity(spec.nodes.len());
            for n in &spec.nodes {
                let action=match &n.action {
                    Action::Desktop(command)=>settings::policy::action(command,&cfg.apps).ok(),
                    _=>None,
                };
                let image=if n.kind==Kind::Image && !n.image.is_empty() && image_used<IMAGE_BUDGET {
                    // Raster data has intrinsic dimensions; cap retained images
                    // across all widgets and fail closed for an unavailable asset.
                    let loaded=load_image(&n.image);
                    loaded.and_then(|im|{
                        let used=im.pixels.len().saturating_mul(4);
                        if image_used.saturating_add(used)>IMAGE_BUDGET{None}
                        else{image_used+=used;Some(im)}
                    })
                }else{None};
                nodes.push(NodePaint{
                    normal:resolve(&cascade,tag(n.kind),&n.id,&n.class,false),
                    hover:resolve(&cascade,tag(n.kind),&n.id,&n.class,true),
                    image,action,lua_text:None,lua_color:None,
                });
            }
            let count=nodes.len();
            libdunit::println(&format!("gui_server: native widget {} ready nodes={} source={}",id,count,if user{"user"}else{"system"}));
            out.widgets.push(Widget{spec,normal,nodes,rect:Rect{x:0,y:0,w:0,h:0},placed:Vec::new(),
                stats:Sample::default(),sampled_at:None,lua_at:vec![None;count],backdrop:RefCell::default()});
        }
        out
    }
    /// Preserve only a matching widget/state ID with the same declared bounds.
    /// A reload changing the schema gets its explicitly configured initial value.
    pub fn adopt_states(&mut self,old:&Self){
        for w in &mut self.widgets {
            let Some(prior)=old.widgets.iter().find(|p|p.spec.id==w.spec.id)else{continue};
            for state in &mut w.spec.states {
                if let Some(value)=prior.spec.states.iter().find(|s|s.id==state.id&&s.min==state.min&&s.max==state.max) {
                    state.value=value.value;
                }
            }
        }
    }
    pub fn empty(&self)->bool {self.widgets.is_empty()}
    pub fn revision(&self)->u64 {self.revision}
    pub fn refractive(&self,skin:&dunit_style::shell::Visuals)->bool{
        self.widgets.iter().any(|w|{let g=skin.glass(&w.normal); g.refraction>0 || g.physical()})
    }
    fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.backdrop_key = None;
    }

    /// The scene epoch covers theme, wallpaper, font and style reloads.
    /// Quick settings can also toggle blur without replacing the scene.
    pub fn restore_base(&self, back: &mut [u32], bw: usize, bh: usize, epoch: u64, blur: bool) -> bool {
        if self.backdrop_key != Some((bw, bh, epoch, blur)) || self.backdrop.len() != back.len() {
            return false;
        }
        back.copy_from_slice(&self.backdrop);
        true
    }

    pub fn remember_base(&mut self, back: &[u32], bw: usize, bh: usize, epoch: u64, blur: bool) {
        // Limit this optional cache to 16 MiB. A miss is a normal repaint.
        if back.len() > 4 * 1024 * 1024 || bw.checked_mul(bh) != Some(back.len()) {
            return;
        }
        self.backdrop_key = None;
        self.backdrop.clear();
        if self.backdrop.try_reserve_exact(back.len()).is_err() { return; }
        self.backdrop.extend_from_slice(back);
        self.backdrop_key = Some((bw, bh, epoch, blur));
    }
    /// Positions are relative to the available desktop excluding reserved
    /// panels/docks. Clamp rather than generating input outside the viewport.
    pub fn reflow(&mut self,bw:usize,bh:usize,ins:&Insets) {
        let area=Rect{x:ins.left.max(0),y:ins.top.max(0),
            w:(bw as i32-ins.left-ins.right).max(0),h:(bh as i32-ins.top-ins.bottom).max(0)};
        if self.area.is_some_and(|old|tuple(old)==tuple(area)) {return;}
        self.area=Some(area);
        self.hover=None;
        self.pointer=None;
        for w in &mut self.widgets {
            w.rect=w.spec.card_rect(area);
            w.placed=if w.rect.w>0&&w.rect.h>0 {w.spec.layout(w.rect)}else{Vec::new()};
        }
        self.changed();
    }
    /// At most one real stats syscall on each frame when one or more widgets
    /// actually reach their independently configured sampling deadline.
    pub fn refresh(&mut self,now:u64,clock_valid:bool)->bool {
        let due=|w:&Widget|w.spec.nodes.iter().any(|n|needs_time(n)||matches!(n.source,
            Source::MemoryPercent|Source::ProcessCount|Source::UptimeSeconds)) && (w.sampled_at.is_none() ||
            (clock_valid && now.saturating_sub(w.sampled_at.unwrap_or(now))>=w.spec.refresh_ms as u64));
        if !self.widgets.iter().any(due){return false;}
        let sample=Sample::read();
        let mut changed=false;
        for w in self.widgets.iter_mut().filter(|w|due(w)){
            w.sampled_at=Some(now);
            let mut selected=Sample::default();
            for node in &w.spec.nodes {
                if needs_time(node) {selected.unix=sample.unix;}
                match node.source{
                    Source::MemoryPercent=>selected.memory=sample.memory,
                    Source::ProcessCount=>selected.process=sample.process,
                    Source::UptimeSeconds=>selected.uptime=sample.uptime,
                    _=>{},
                }
            }
            if w.stats!=selected {w.stats=selected;changed=true;}
        }
        if changed{self.changed();}
        changed
    }
    pub fn hit(&self,x:i32,y:i32,fx:&Effects,base:Glass)->Option<Hit>{
        for (i,w) in self.widgets.iter().enumerate().rev(){
            let (_,radius)=widget_optics(w,base,fx);
            if !corner_clip::Shape::new(tuple(w.rect),radius).contains(x,y){continue;}
            // Topmost widget owns its rectangle; don't hit through a label or gap.
            return w.placed.iter().rev().find_map(|p|{
                if !contains(p.rect,x,y){return None}
                let kind=w.spec.nodes[p.node].kind;
                matches!(kind,Kind::Button|Kind::Check|Kind::Slider).then(||Hit{target:target(i,p.node),slider:kind==Kind::Slider})
            });
        }
        None
    }
    pub fn set_hover(&mut self,hover:Option<Hit>){
        if self.hover!=hover {self.hover=hover;self.changed();}
    }
    /// Keep a quantized live pointer only over a physical glass surface;
    /// otherwise there is no optical redraw cost from ordinary mouse motion.
    pub fn set_pointer(&mut self,pointer:Option<(i32,i32)>,fx:&Effects,base:Glass){
        let next=pointer.and_then(|(x,y)|self.widgets.iter().enumerate().rev().find_map(|(i,w)|{
            let (glass,radius)=widget_optics(w,base,fx);
            // The first shaped surface occludes every lower widget, even
            // when the top surface has no glass material.
            corner_clip::Shape::new(tuple(w.rect),radius).contains(x,y)
                .then_some((i,glass))
        }).and_then(|(i,glass)|glass.physical().then_some((i,x/8*8+4,y/8*8+4))));
        if next!=self.pointer{self.pointer=next;self.changed();}
    }
    pub fn activate(&mut self,hit:Hit,x:i32)->Option<settings::policy::Action>{
        let (i,n)=indices(hit.target)?;
        let w=self.widgets.get_mut(i)?;
        let node=w.spec.nodes.get(n)?;
        let rect=w.placed.iter().find(|p|p.node==n)?.rect;
        let mut changed=false;
        let mut result=None;
        let (state,value)=if node.kind==Kind::Slider{
            if let Source::State(s)=node.source{
                let state=w.spec.states.get(s)?;
                let width=rect.w.saturating_sub(1).max(1);
                let offset=(x-rect.x).clamp(0,width);
                let value=state.min as i64+(state.max as i64-state.min as i64)*offset as i64/width as i64;
                (Some(s),value as i32)
            }else{(None,0)}
        }else if matches!(node.kind,Kind::Button|Kind::Check){
            match &node.action{
                Action::SetState(s,v)=>(Some(*s),*v),
                Action::ToggleState(s)=>{
                    let state=w.spec.states.get(*s)?;
                    (Some(*s),if state.value==state.min{state.max}else{state.min})
                }
                Action::Desktop(_)=>{result=w.nodes[n].action.clone();(None,0)}
                Action::None=>(None,0),
            }
        }else{return None};
        if let Some(state)=state {
            let old=w.spec.states.get(state)?.value;
            if w.spec.set_state(state,value) {
                changed=old!=w.spec.states[state].value;
                if changed{libdunit::println(&format!("gui_server: desktop widget {} state {}={}",
                    w.spec.id,w.spec.states[state].id,w.spec.states[state].value));}
            }
        }
        if changed {self.changed();}
        result
    }
    /// Publish stable names alongside disjoint numeric IDs in the sandbox event
    /// context. The IDs are deterministic within a loaded catalog; Lua workers
    /// are cancelled on reload before any new mapping is installed.
    pub fn identities(&self)->Vec<(u32,String)>{
        let mut names=Vec::new();
        for(i,w)in self.widgets.iter().enumerate(){
            for(n,node)in w.spec.nodes.iter().enumerate(){
                names.push((target(i,n),format!("{}.{}",w.spec.id,node.id)));
            }
        }
        names
    }
    pub fn due_lua(&mut self,now:u64,clock_valid:bool)->Vec<u32>{
        let mut due=Vec::new();
        for(i,w)in self.widgets.iter_mut().enumerate(){
            for(n,node)in w.spec.nodes.iter().enumerate(){
                if node.source!=Source::LuaText{continue}
                if w.lua_at[n].is_none() || (clock_valid&&now.saturating_sub(w.lua_at[n].unwrap_or(now))>=w.spec.refresh_ms as u64){
                    if due.len()>=16 {return due;}
                    w.lua_at[n]=Some(now);
                    due.push(target(i,n));
                }
            }
        }
        due
    }
    /// Validate the whole desktop portion of a Lua batch before the caller
    /// commits any shell, window or desktop mutation. Native sources cannot
    /// be overwritten by Lua. Unknown target/style/payload leaves state intact.
    pub fn validate_updates(&self,updates:&[lua_policy::WidgetUpdate])->Result<(),&'static str>{
        for update in updates {
            let(i,n)=indices(update.target).ok_or("not a desktop widget target")?;
            let node=self.widgets.get(i).and_then(|w|w.spec.nodes.get(n)).ok_or("unknown desktop widget target")?;
            if node.source!=Source::LuaText || node.kind!=Kind::Text{
                return Err("target is not a Lua text node");
            }
            if update.text.len()>256 || update.text.chars().any(char::is_control) {return Err("invalid desktop widget text");}
        }
        Ok(())
    }
    pub fn apply_updates(&mut self,updates:&[lua_policy::WidgetUpdate])->Result<(),&'static str>{
        self.validate_updates(updates)?;
        let mut changed=false;
        for u in updates {
            let(i,n)=indices(u.target).unwrap();
            let node=&mut self.widgets[i].nodes[n];
            if node.lua_text.as_ref()!=Some(&u.text){node.lua_text=Some(u.text.clone());changed=true;}
            if let Some(color)=u.color{if node.lua_color!=Some(color){node.lua_color=Some(color);changed=true;}}
        }
        if changed{self.changed();}
        Ok(())
    }
    pub fn paint(&self,back:&mut[u32],bw:usize,bh:usize,theme:&Theme,fx:&Effects,
        skin:&dunit_style::shell::Visuals,font:Option<&Font>,a:&mut Vec<u32>,b:&mut Vec<u32>){
        for(i,w)in self.widgets.iter().enumerate(){
            if w.rect.w<=0||w.rect.h<=0{continue;}
            let r=tuple(w.rect);
            let (glass,radius)=widget_optics(w,skin.glass_material(),fx);
            let blur=if fx.blur{style_number(&w.normal,"blur-radius",glass.blur_radius(fx.blur_radius),0,24)}else{0};
            // Shade the transparent corner cutouts too; a rectangular inner
            // shadow hole would create a visible square halo around the card.
            let shadow=style_number(&w.normal,"shadow",fx.shadow,0,64);
            let shadow_alpha=style_number(&w.normal,"shadow-opacity",fx.shadow_alpha,0,255);
            draw_shape_shadow(skin,back,bw,bh,r.0,r.1,r.2,r.3,radius,shadow,shadow_alpha,true);
            let need=(r.2.max(0) as usize).saturating_mul(r.3.max(0) as usize);
            if need>0&&need<=1024*1024&&blur>0 {
                if a.len()<need{a.resize(need,0);}
                if b.len()<need{b.resize(need,0);}
            }
            glass_backdrop_cached(back,bw,bh,r,radius,blur,fx.blur_iters,glass,a,b,
                &mut w.backdrop.borrow_mut());
            let default_tint=if glass.physical(){crate::liquid_glass::adaptive_tint(back,bw,bh,bw,r,glass,theme.panel_text)}
                else{(fx.menu_alpha as u32)<<24|(theme.menu&0xffffff)};
            let tint=glass.tint_argb(style_color(&w.normal,"background",default_tint));
            let shape=corner_clip::Shape::new(r,radius);
            let mut corners=Vec::new();
            shape.capture(back,bw,bh,&mut corners);
            // Square surface painted once then final shared mask avoids
            // compositing the tint twice at anti-aliased outer corners.
            fill_rrect(back,bw,bh,r.0,r.1,r.2,r.3,0,RR_ALL,tint);
            // Optical edge shading is a material layer, not a filter on text
            // or images. Keep all foreground content above its specular pass.
            let pointer=self.pointer.and_then(|(owner,x,y)|(owner==i).then_some((x,y)));
            crate::liquid_glass::glint_interactive(back,bw,bh,r,radius,crate::liquid_glass::Material::from_style(glass),pointer);
            for p in &w.placed{
                if p.rect.w<=0||p.rect.h<=0{continue;}
                let node=&w.spec.nodes[p.node];
                let visual=&w.nodes[p.node];
                let hot=self.hover.is_some_and(|h|h.target==target(i,p.node));
                let style=if hot{&visual.hover}else{&visual.normal};
                paint_node(back,bw,bh,w,p,node,visual,style,theme,skin,font,hot);
            }
            shape.composite(back,bw,bh,&corners);
            glass_edge(back,bw,bh,r,radius,fx.glass_edge_alpha);
        }
    }
}
fn number(w:&Widget,n:&Node)->Option<i64>{
    match n.source{
        Source::Literal=>Some(n.value as i64),
        Source::MemoryPercent=>w.stats.memory.map(i64::from),
        Source::ProcessCount=>w.stats.process.map(|v|v.min(i64::MAX as u64) as i64),
        Source::UptimeSeconds=>w.stats.uptime.map(|v|v.min(i64::MAX as u64) as i64),
        Source::State(i)=>w.spec.states.get(i).map(|s|s.value as i64),
        Source::LuaText|Source::Date|Source::Time|Source::Weekday=>None,
    }
}
fn needs_time(n:&Node)->bool{
    matches!(n.kind,Kind::Calendar|Kind::Clock)||matches!(n.source,Source::Date|Source::Time|Source::Weekday)
}
fn local_time(w:&Widget,n:&Node)->Option<primitives::Civil>{
    w.stats.unix.and_then(|sec|primitives::Civil::at(sec,n.timezone_minutes))
}
fn value_text(w:&Widget,n:&Node,paint:&NodePaint)->String{
    match n.source{
        Source::Literal=>n.text.clone(),
        Source::LuaText=>paint.lua_text.clone().unwrap_or_else(||n.text.clone()),
        Source::Date=>local_time(w,n).map_or_else(||format!("{}Unavailable",n.text),|d|format!("{}{} {}",n.text,primitives::MONTHS[d.month as usize-1],d.day)),
        Source::Time=>local_time(w,n).map_or_else(||format!("{}--:--",n.text),|d|format!("{}{:02}:{:02}",n.text,d.hour,d.minute)),
        Source::Weekday=>local_time(w,n).map_or_else(||format!("{}Unavailable",n.text),|d|format!("{}{}",n.text,primitives::WEEKDAYS[d.weekday as usize])),
        Source::MemoryPercent=>w.stats.memory.map_or_else(||format!("{}Unavailable",n.text),|v|format!("{}{}%",n.text,v)),
        Source::UptimeSeconds=>w.stats.uptime.map_or_else(||format!("{}Unavailable",n.text),|v|format!("{}{:02}:{:02}:{:02}",n.text,v/3600,(v/60)%60,v%60)),
        _=>number(w,n).map_or_else(||format!("{}Unavailable",n.text),|v|format!("{}{}",n.text,v)),
    }
}
fn paint_node(back:&mut[u32],bw:usize,bh:usize,w:&Widget,p:&Placed,n:&Node,paint:&NodePaint,
    style:&Style,theme:&Theme,skin:&dunit_style::shell::Visuals,font:Option<&Font>,hot:bool){
    let r=p.rect;let rt=tuple(r);
    let radius=style_number(style,"corner-radius",6,0,64);
    let fg=paint.lua_color.unwrap_or_else(||style_color(style,"color",n.color.unwrap_or(theme.panel_text)));
    let bg=style_color(style,"background",if n.kind==Kind::Button{
        if hot{((skin.widget_button_hover_alpha as u32)<<24)|(theme.menu_hover&0x00ff_ffff)}else{((skin.widget_button_alpha as u32)<<24)|(theme.taskbtn&0x00ff_ffff)}
    }else{0});
    if bg>>24!=0{
        fill_rrect(back,bw,bh,r.x,r.y,r.w,r.h,radius,RR_ALL,bg);
    }
    match n.kind{
        Kind::Text|Kind::Button=>{
            if let Some(font)=font {
                let px=style_number(style,"font-size",if n.font_px>0{n.font_px as i32}else{14},6,64).min(r.h.max(1)) as f32;
                let text=value_text(w,n,paint);
                let width=text_width_ttf(font,&text,px);
                let align=if n.kind==Kind::Button && n.align==Align::Start{Align::Center}else{n.align};
                let x=match align{Align::Start=>r.x+2,Align::Center=>r.x+((r.w-width)/2).max(2),Align::End=>r.x+(r.w-width-2).max(2)};
                let baseline=r.y+((r.h+px as i32)/2).min(r.h);
                draw_text_ttf_alpha_clipped(back,bw,bh,font,x,baseline,px,&text,fg,fg>>24,rt);
            }
        }
        Kind::Image=>{
            if let Some(im)=&paint.image{
                if n.image_fit==ImageFit::Cover {
                    primitives::cover(back,bw,bh,r,im);
                }else{
                    let width=(r.w as i64).min(r.h as i64*im.width as i64/im.height.max(1) as i64).max(1) as i32;
                    let height=(r.h as i64).min(r.w as i64*im.height as i64/im.width.max(1) as i64).max(1) as i32;
                    blit_icon(back,bw,bh,&im.pixels,im.width,im.height,r.x+(r.w-width)/2,r.y+(r.h-height)/2,width,height);
                }
            }
        }
        Kind::Calendar=>{
            if let Some(font)=font {primitives::calendar(back,bw,bh,r,local_time(w,n),n.monday_first,font,fg,
                style_color(style,"fill-color",theme.launcher),skin.widget_accent_text);}
        }
        Kind::Clock=>{
            if let Some(d)=local_time(w,n){
                let seconds=d.hour as u64*3600+d.minute as u64*60+d.second as u64;
                primitives::clock(back,bw,bh,r,seconds,n.numbered,font,fg,style_color(style,"fill-color",theme.launcher),skin);
            }else if let Some(font)=font{primitives::label(back,bw,bh,r,font,"--:--",14,fg);}
        }
        Kind::Check=>{
            let checked=number(w,n)==Some(1);
            let accent=style_color(style,"fill-color",theme.launcher);
            if let Some(font)=font{primitives::check(back,bw,bh,r,font,&n.text,checked,fg,accent,skin.widget_accent_text,skin.widget_check_empty);}
        }
        Kind::Ring=>{
            primitives::ring(back,bw,bh,r,number(w,n),n.min,n.max,
                style_color(style,"track-color",((skin.widget_track_alpha as u32)<<24)|(theme.taskbtn&0x00ff_ffff)),
                style_color(style,"fill-color",theme.launcher),fg,font);
        }
        Kind::Slider|Kind::Progress=>{
            let value=number(w,n);
            let h=r.h.min(8).max(1);
            let y=r.y+(r.h-h)/2;
            let col=style_color(style,"track-color",((skin.widget_track_alpha as u32)<<24)|(theme.taskbtn&0x00ff_ffff));
            let accent=style_color(style,"fill-color",theme.launcher);
            fill_rrect(back,bw,bh,r.x,y,r.w,h,h/2,RR_ALL,col);
            if let Some(v)=value{
                let amount=(v.clamp(n.min as i64,n.max as i64)-n.min as i64)*r.w as i64/
                    (n.max as i64-n.min as i64).max(1);
                if amount>0{fill_rrect(back,bw,bh,r.x,y,amount as i32,h,h/2,RR_ALL,accent);}
                if n.kind==Kind::Slider{
                    let diameter=r.h.min(14).min(r.w).max(1);
                    let x=(r.x+amount as i32-diameter/2).clamp(r.x,r.x+r.w-diameter);
                    fill_rrect(back,bw,bh,x,r.y+(r.h-diameter)/2,diameter,diameter,diameter/2,RR_ALL,fg);
                }
            }else if let Some(font)=font{
                draw_text_ttf_alpha_clipped(back,bw,bh,font,r.x,r.y+r.h-1,12.0,"Unavailable",fg,fg>>24,rt);
            }
        }
        Kind::Row|Kind::Column|Kind::Grid|Kind::Stack=>{}
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    fn runtime(doc:&str)->DesktopWidgets{
        let spec=WidgetSpec::parse("test",doc,|s|s=="launch:gui_settings").unwrap();
        let nodes=spec.nodes.iter().map(|n|NodePaint{
            normal:Style::default(),hover:Style::default(),image:None,
            action:match &n.action{Action::Desktop(s)=>Some(settings::policy::Action::Launch(s.strip_prefix("launch:").unwrap().into())),_=>None},
            lua_text:None,lua_color:None,
        }).collect::<Vec<_>>();
        let count=nodes.len();
        let mut rt=DesktopWidgets::default();
        rt.widgets.push(Widget{spec,normal:Style::default(),nodes,
            rect:Rect::default(),placed:Vec::new(),stats:Sample::default(),
            sampled_at:None,lua_at:vec![None;count],backdrop:RefCell::default()});
        rt.reflow(800,600,&Insets{left:10,right:0,top:20,bottom:0});
        rt
    }
    const CONTROLS:&str=r#"
[widget]
version = 2
width = 200
height = 100
root = "root"
[states.level]
min=0
max=100
initial=25
[nodes.root]
kind="column"
children=["slider","reset","launch"]
[nodes.slider]
kind="slider"
source="state:level"
size=32
[nodes.reset]
kind="button"
action="state:level:25"
size=28
text="Reset"
[nodes.launch]
kind="button"
action="launch:gui_settings"
text="Open Settings"
"#;
    #[test]
    fn retained_base_excludes_later_paint_and_invalidates_on_widget_or_scene_changes() {
        let mut rt = runtime(CONTROLS);
        let mut frame = [1,2,3,4];
        rt.remember_base(&frame,2,2,7,true);
        frame.fill(99);
        assert!(!rt.restore_base(&mut frame,2,2,8,true));
        assert!(!rt.restore_base(&mut frame,2,2,7,false));
        assert!(!rt.restore_base(&mut frame,4,1,7,true));
        assert_eq!(frame,[99;4]);
        assert!(rt.restore_base(&mut frame,2,2,7,true));
        assert_eq!(frame,[1,2,3,4]);
        rt.set_hover(Some(Hit {target:TARGET_BASE,slider:false}));
        assert!(!rt.restore_base(&mut frame,2,2,7,true));
        rt.remember_base(&frame,2,2,7,true);
        rt.reflow(640,480,&Insets{left:10,right:0,top:20,bottom:0});
        assert!(!rt.restore_base(&mut frame,2,2,7,true));
    }

    #[test]fn inherited_glass_tracks_topmost_surface_and_motion_only_once(){
        use dunit_style::shell::GlassPreset;
        let fx=Effects::baseline();
        let base=Glass::preset(GlassPreset::Regular);
        let mut rt=runtime(CONTROLS);
        rt.set_pointer(Some((30,40)),&fx,base);
        assert_eq!(rt.pointer,Some((0,28,44)));
        let rev=rt.revision();
        rt.set_pointer(Some((31,42)),&fx,base);
        assert_eq!(rt.revision(),rev);
        let mut top=runtime(CONTROLS).widgets.pop().unwrap();
        let mut cascade=Cascade::new();
        cascade.push(dunit_style::parse("Widget { liquid-glass: none; }").unwrap());
        top.normal=resolve(&cascade,"Widget","","",false);
        rt.widgets.push(top);
        rt.set_pointer(Some((30,40)),&fx,base);
        assert_eq!(rt.pointer,None,"opaque top card must occlude the bottom glint");
        rt.widgets.pop();
        rt.set_pointer(Some((30,40)),&fx,Glass::default());
        assert_eq!(rt.pointer,None);
    }
    #[test]fn pointer_shape_state_and_action(){
        let mut rt=runtime(CONTROLS);
        let fx=Effects::baseline();
        assert_eq!(rt.hit(10,20,&fx,Glass::default()),None,"transparent rounded corner must reject");
        let slider=rt.hit(110,35,&fx,Glass::default()).unwrap();
        assert!(slider.slider);
        let rev=rt.revision();
        assert_eq!(rt.activate(slider,200),None);
        assert!(rt.widgets[0].spec.states[0].value>=95);
        assert!(rt.revision()>rev);
        let rev=rt.revision();
        rt.activate(slider,200);
        rt.reflow(800,600,&Insets{left:10,right:0,top:20,bottom:0});
        assert_eq!(rt.revision(),rev,"unchanged state/reflow stable");
        let reset=rt.hit(110,70,&fx,Glass::default()).unwrap();
        rt.activate(reset,110);
        assert_eq!(rt.widgets[0].spec.states[0].value,25);
        let launch=rt.hit(110,107,&fx,Glass::default()).unwrap();
        assert_eq!(rt.activate(launch,110),Some(settings::policy::Action::Launch("gui_settings".into())));
    }
    #[test]fn atomic_lua_batch_and_target_namespaces(){
        let mut rt=runtime(r#"
[widget]
version=2
root="root"
[nodes.root]
kind="column"
children=["lua","memory"]
[nodes.lua]
kind="text"
source="lua"
text="Initial"
[nodes.memory]
kind="text"
source="memory_percent"
"#);
        let good=lua_policy::WidgetUpdate{target:1153,text:"Update".into(),color:None};
        let native=lua_policy::WidgetUpdate{target:1154,text:"fake stats".into(),color:None};
        let rev=rt.revision();
        assert!(rt.apply_updates(&[good.clone(),native]).is_err());
        assert_eq!(rt.widgets[0].nodes[1].lua_text,None);
        assert_eq!(rt.revision(),rev);
        rt.apply_updates(&[good]).unwrap();
        assert_eq!(rt.widgets[0].nodes[1].lua_text.as_deref(),Some("Update"));
        assert!(rt.revision()>rev);
        for id in [0,1,512,513,1024,1087,1151,1664]{assert!(!is_desktop_target(id));}
        assert!(is_desktop_target(1152)&&is_desktop_target(1663));
        assert_eq!(rt.identities()[1],(1153,"test.lua".into()));
        assert_eq!(rt.due_lua(100,true),vec![1153]);
        assert!(rt.due_lua(101,true).is_empty());
        assert_eq!(rt.due_lua(1100,true),vec![1153]);
    }
    #[test]fn checklist_interaction_and_wall_time_not_spoofable(){
        let mut rt=runtime(r#"
[widget]
version=2
root="root"
width=200
height=120
[states.done]
min=0
max=1
initial=0
[nodes.root]
kind="column"
children=["date","check"]
[nodes.date]
kind="text"
source="date"
timezone_minutes=300
[nodes.check]
kind="check"
source="state:done"
text="Test"
"#);
        rt.widgets[0].stats.unix=Some(1709164800);
        let widget=&rt.widgets[0];
        assert_eq!(value_text(widget,&widget.spec.nodes[1],&widget.nodes[1]),"February 29");
        assert!(rt.validate_updates(&[lua_policy::WidgetUpdate{target:1153,text:"fake".into(),color:None}]).is_err());
        let hit=rt.hit(100,110,&Effects::baseline(),Glass::default()).unwrap();
        rt.activate(hit,100);
        assert_eq!(rt.widgets[0].spec.states[0].value,1);
        rt.activate(hit,100);
        assert_eq!(rt.widgets[0].spec.states[0].value,0);
    }
    #[test]fn catalog_user_layer_shadows_and_sorts(){
        let ids=merge_catalog(vec!["z".into(),"system".into()],vec!["a".into(),"system".into()]);
        assert_eq!(ids,vec![("a".into(),true),("system".into(),true),("z".into(),false)]);
    }
}
