//! Native parent-linked surfaces. Only accepted protocol relations enter the scene.
use super::*;
use gui_protocol_v1::server::SurfaceRelation;
use gui_protocol_v1::wire::ROLE_POPUP;
use crate::surface_image::SurfaceKey;

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub(super) struct Relation {
    pub parent:SurfaceKey,
    pub popup:bool,
    pub x:i32,
    pub y:i32,
}
impl Relation {
    pub fn new(conn:u32,r:SurfaceRelation)->Option<Self>{
        Some(Self{parent:SurfaceKey::new(conn,r.parent)?,popup:r.role==ROLE_POPUP,x:r.x,y:r.y})
    }
}
fn parent_index(wins:&[Win],i:usize)->Option<usize>{
    let relation=wins.get(i)?.related?;
    wins.iter().position(|w|w.surface==Some(relation.parent))
}
/// A related window is eligible for focus only while its entire parent
/// chain is alive and visible in the same workspace. This also covers a
/// keyboard workspace/minimize action occurring before the next scene sync.
pub(super) fn visible(wins:&[Win],mut i:usize,ws:usize)->bool{
    for _ in 0..=8 {
        let Some(w)=wins.get(i) else{return false;};
        if !w.alive||w.minimized||w.ws!=ws{return false;}
        if !w.is_related(){return true;}
        let Some(p)=parent_index(wins,i) else{return false;};
        i=p;
    }
    false
}
fn root(wins:&[Win],mut i:usize)->usize{
    // Server already enforces fresh IDs, immutable parent and depth <=8.
    for _ in 0..8 { if let Some(p)=parent_index(wins,i){i=p;}else{break;} }
    i
}
fn descendant(wins:&[Win],mut i:usize,parent:usize)->bool{
    for _ in 0..8 { if let Some(p)=parent_index(wins,i){if p==parent{return true;}i=p;}else{break;} }
    false
}
/// Restore parent-local placement, inherited workspace/visibility and contiguous
/// parent-before-child z groups after desktop input or geometry policy.
pub(super) fn sync(wins:&mut [Win],z:&mut Vec<usize>,effects:&window_effects::Effects,
    now:u64,bw:usize,bh:usize,ins:&Insets){
    if !wins.iter().any(|w|w.is_related()){return;}
    // Relations arrive parent-first on the protocol. Iterate by depth to
    // tolerate a shell session rebuilt in a different row order.
    let right=(bw as i32-ins.right).max(ins.left+1);
    let bottom=(bh as i32-ins.bottom).max(ins.top+1);
    for _ in 0..8 {
        for i in 0..wins.len() {
            let Some(rel)=wins[i].related else{continue;};
            let Some(pi)=parent_index(wins,i) else { wins[i].minimized=true;continue; };
            let parent=effects.input_geometry(&wins[pi],now);
            let w=&mut wins[i];
            w.ws=parent.ws;
            w.minimized=!parent.alive || parent.minimized;
            // Keep the content and any chrome inside the real work area.
            // Oversized content is scaled, not privileged to cover the shell.
            w.sw=w.surface_w.max(1).min((right-ins.left-2*w.border).max(1));
            w.sh=w.surface_h.max(1).min((bottom-ins.top-w.title_h-2*w.border).max(1));
            let x=(parent.cx as i64+rel.x as i64*parent.sw as i64/parent.surface_w.max(1) as i64)
                .clamp(i32::MIN as i64,i32::MAX as i64) as i32;
            let y=(parent.cy as i64+rel.y as i64*parent.sh as i64/parent.surface_h.max(1) as i64)
                .clamp(i32::MIN as i64,i32::MAX as i64) as i32;
            let minx=ins.left+w.border;
            let miny=ins.top+w.title_h+w.border;
            w.cx=x.clamp(minx,(right-w.sw-w.border).max(minx));
            w.cy=y.clamp(miny,(bottom-w.sh-w.border).max(miny));
        }
    }
    reorder_groups(wins,z,false);
}

/// A normal raise of any member moves its whole group. Focus cycling instead
/// rotates the visible *root* slots, then orders children under that root
/// sequence so a background popup cannot undo a selected root raise.
fn reorder_groups(wins:&[Win],z:&mut Vec<usize>,root_slots:bool){
    if !wins.iter().any(|w|w.is_related()){return;}
    let old=z.clone();
    let mut groups=Vec::new();
    if root_slots {
        for &i in &old {if root(wins,i)==i {groups.push(i);}}
    } else {
        for &i in &old {
            let r=root(wins,i);
            groups.retain(|&j|j!=r);groups.push(r);
        }
    }
    z.clear();
    for r in groups {
        if old.contains(&r){z.push(r);}
        for _ in 0..8 {
            for &i in &old {
                if root(wins,i)!=r || z.contains(&i){continue;}
                if parent_index(wins,i).is_some_and(|p|z.contains(&p)){z.push(i);}
            }
        }
    }
    // Parked rows are still needed by index bookkeeping, not paint/input.
    for i in old {if !z.contains(&i){z.push(i);}}
}
pub(super) fn reorder_after_root_cycle(wins:&[Win],z:&mut Vec<usize>){
    reorder_groups(wins,z,true);
}

/// Only the active foreground group may own an outside-dismiss policy.
/// A refused popup in a raised-away background group cannot consume an
/// unrelated foreground click.
pub(super) fn active_popup(wins:&[Win],z:&[usize],ws:usize)->Option<usize>{
    let active=root(wins,z.iter().rev().copied().find(|&i|visible(wins,i,ws))?);
    z.iter().rev().copied().find(|&i|wins[i].is_popup()&&visible(wins,i,ws)&&root(wins,i)==active)
}
/// A normal close of an owner is advisory and child-first. The application
/// remains responsible for explicitly destroying descendants before the owner.
pub(super) fn close_target(wins:&[Win],z:&[usize],owner:usize)->usize {
    z.iter().rev().copied().find(|&i|wins[i].alive&&descendant(wins,i,owner))
        .unwrap_or(owner)
}
/// One outside press dismisses the highest visible popup (advisory close),
/// not the peer. Allow dragging its root titlebar to demonstrate anchoring.
pub(super) fn dismiss_outside(server:&mut Server,clients:&mut [ClientState],wins:&[Win],
    z:&[usize],effects:&window_effects::Effects,now:u64,ws:usize,x:i32,y:i32,
    left:bool,skin:&dunit_style::shell::Visuals,theme:&Theme,fx:&Effects)->bool{
    let Some(i)=active_popup(wins,z,ws) else{return false;};
    let hit=z.iter().rev().copied().find(|&j| visible(wins,j,ws)
        && window_painter::accepts_point(effects,&wins[j],now,theme,fx,x,y,false));
    if hit.is_some_and(|j|j==i||descendant(wins,j,i)){return false;}
    let r=root(wins,i);
    let parent=effects.input_geometry(&wins[r],now);
    if left&&hit==Some(r)&&parent.in_title(x,y)&&!parent.in_close(x,y,skin)&&!parent.in_min(x,y,skin)&&!parent.in_max(x,y,skin){return false;}
    request_window_close(server,clients,&wins[close_target(wins,z,i)]);
    true
}
