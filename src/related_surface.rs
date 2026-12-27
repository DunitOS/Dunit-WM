//! Native parent-linked surfaces. Only accepted protocol relations enter the scene.
use super::*;
use gui_protocol_v1::server::SurfaceRelation;
use gui_protocol_v1::wire::{ROLE_POPUP,ROLE_WINDOW_MODAL,ROLE_APPLICATION_MODAL};
use crate::surface_image::SurfaceKey;

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
enum Modality { None, Window, Application }

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub(super) struct Relation {
    pub parent:SurfaceKey,
    pub popup:bool,
    modal:Modality,
    pub x:i32,
    pub y:i32,
}
impl Relation {
    pub fn new(conn:u32,r:SurfaceRelation)->Option<Self>{
        Some(Self{parent:SurfaceKey::new(conn,r.parent)?,popup:r.role==ROLE_POPUP,modal:match r.role{ROLE_WINDOW_MODAL=>Modality::Window,ROLE_APPLICATION_MODAL=>Modality::Application,_=>Modality::None},x:r.x,y:r.y})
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
fn modal_scope(wins:&[Win],i:usize)->Modality {
    wins.get(i).and_then(|w|w.related).map_or(Modality::None,|r|r.modal)
}
fn has_modal(wins:&[Win])->bool{wins.iter().any(|w|w.alive&&w.related.is_some_and(|r|r.modal!=Modality::None))}
fn same_connection(wins:&[Win],i:usize,j:usize)->bool{
    wins.get(i).and_then(|w|w.surface).zip(wins.get(j).and_then(|w|w.surface))
        .is_some_and(|(a,b)|a.connection()==b.connection())
}
fn newest_modal(wins:&[Win],z:&[usize],predicate:impl Fn(usize)->bool)->Option<usize>{
    z.iter().copied().filter(|&i|predicate(i)&&wins.get(i).is_some_and(|w|visible(wins,i,w.ws)))
        .max_by_key(|&i|wins[i].surface.map(|key|key.object()).unwrap_or(0))
}
/// Modal scope is compositor-owned and limited to the authenticated connection.
/// A modal in a different workspace still blocks same-app input, but may not
/// receive input while hidden by workspace selection. Minimized/unmapped owner
/// groups are ineligible. Within a scope, newest live modal wins; descendants
/// of the active modal remain interactive (including its popup menus).
pub(super) fn modal_blocker(wins:&[Win],z:&[usize],target:usize)->Option<usize>{
    if !has_modal(wins){return None;}
    let app=newest_modal(wins,z,|i|modal_scope(wins,i)==Modality::Application&&same_connection(wins,i,target));
    if let Some(i)=app {
        if i!=target&&!descendant(wins,target,i){return Some(i);}
    }
    let group=root(wins,target);
    let modal=newest_modal(wins,z,|i|modal_scope(wins,i)==Modality::Window&&root(wins,i)==group
        && app.is_none_or(|a|descendant(wins,i,a)));
    modal.filter(|&i|i!=target&&!descendant(wins,target,i))
}
/// Resolve nested modal focus without ever dispatching to an intermediate
/// blocked modal; no focus crosses the selected desktop workspace.
pub(super) fn keyboard_target(wins:&[Win],z:&[usize],mut target:usize,ws:usize)->Option<usize>{
    for _ in 0..=8 {
        if let Some(next)=modal_blocker(wins,z,target){target=next;}
        else{return visible(wins,target,ws).then_some(target);}
    }
    None
}
/// Focus-cycle candidates are visible root groups with a reachable keyboard
/// target in that same group. A blocked application-modal sibling must not
/// occupy a cycle slot: regrouping it would raise the already-focused modal.
pub(super) fn focus_cycle_eligible(wins:&[Win],z:&[usize],i:usize,ws:usize)->bool{
    visible(wins,i,ws)&&root(wins,i)==i
        && keyboard_target(wins,z,i,ws).is_some_and(|target|root(wins,target)==i)
}
/// Consume a blocked pointer edge without forwarding made-up coordinates.
/// A normal close of the modal owner remains advisory and child-first.
pub(super) fn block_press(server:&mut Server,clients:&mut[ClientState],wins:&[Win],z:&mut Vec<usize>,
    effects:&window_effects::Effects,now:u64,ws:usize,x:i32,y:i32,left:bool,
    skin:&dunit_style::shell::Visuals,theme:&Theme,fx:&Effects)->bool{
    if !has_modal(wins){return false;}
    let Some(hit)=z.iter().rev().copied().find(|&i|visible(wins,i,ws)&&
        !effects.covers(wins[i].shell_id(),now)&&window_painter::accepts_point(effects,&wins[i],now,theme,fx,x,y,false)) else{return false;};
    let Some(blocker)=modal_blocker(wins,z,hit) else{return false;};
    if left&&descendant(wins,blocker,hit)&&effects.input_geometry(&wins[hit],now).in_close(x,y,skin){
        request_window_close(server,clients,&wins[close_target(wins,z,blocker)]);
    }
    if visible(wins,blocker,ws){
        z.retain(|&i|i!=blocker);z.push(blocker);
        reorder_groups(wins,z,false);
    }
    true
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
    // A user-selected blocked same-app root raises the actual modal owner
    // group without moving it above an unrelated foreground group.
    let modal=has_modal(wins);
    if modal {
    let old_groups=groups.clone();
    for r in old_groups {
        let Some(m)=newest_modal(wins,&old,|i|modal_scope(wins,i)==Modality::Application&&same_connection(wins,i,r)) else{continue;};
        let owner=root(wins,m);
        let Some(from)=groups.iter().position(|&i|i==owner) else{continue;};
        let Some(to)=groups.iter().rposition(|&i|same_connection(wins,i,owner)) else{continue;};
        if from<to{groups.remove(from);groups.insert(to,owner);}
    }
    }
    z.clear();
    for r in groups {
        let group_begin=z.len();
        if old.contains(&r){z.push(r);}
        for _ in 0..8 {
            for &i in &old {
                if root(wins,i)!=r || z.contains(&i){continue;}
                if parent_index(wins,i).is_some_and(|p|z.contains(&p)){z.push(i);}
            }
        }
        // Keep the live modal subtree above any same-group nonmodal
        // sibling, then prefer any nested modal within its ancestry.
        if modal {
        let mut target=r;
        for _ in 0..8 {
            let Some(m)=modal_blocker(wins,&old,target) else{break;};
            if root(wins,m)!=r || m==target {break;}
            let mut active=Vec::new();
            let mut other=Vec::new();
            for &i in &z[group_begin..]{
                if i==m||descendant(wins,i,m){active.push(i);}else{other.push(i);}
            }
            z.truncate(group_begin);z.extend(other);z.extend(active);
            target=m;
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
    z.iter().rev().copied().find(|&i|wins[i].is_popup()&&visible(wins,i,ws)&&root(wins,i)==active&&modal_blocker(wins,z,i).is_none())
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
