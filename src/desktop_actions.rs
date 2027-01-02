//! All configured commands converge on the existing window/protocol operations.
use super::*;
use alloc::string::String;
pub struct Context<'a> {
    pub session: &'a mut Session,
    pub policy: &'a settings::policy::PolicyConfig,
    pub server: &'a mut Server,
    pub clients: &'a mut Vec<ClientState>,
    pub wins: &'a mut Vec<Win>,
    pub z: &'a mut Vec<usize>,
    pub apps: &'a Applications,
    pub shell: &'a shell_runtime::Shell,
    pub effects: &'a mut window_effects::Effects,
    pub back: &'a [u32],
    pub bw: usize,
    pub bh: usize,
    pub now: u64,
    pub duration: u32,
    pub theme: &'a Theme,
    pub ly: &'a Layout,
    pub fx: &'a Effects,
    pub font: Option<&'a Font>,
    pub ws: &'a mut usize,
    pub ws_tick: &'a mut u64,
    pub menu: &'a mut bool,
    pub menu_sel: &'a mut usize,
    pub entries: &'a mut Vec<usize>,
    pub next_id: &'a mut u32,
    pub notifs: &'a mut Vec<Toast>,
    pub notifications: &'a settings::Notifications,
    pub lua_requests: &'a mut lua_policy::Requests,
}
pub fn run(action: settings::policy::Action, c: &mut Context) {
    use settings::policy::Action;
    let allow_related=matches!(&action,Action::Close);
    let focus =
        c.z.iter()
            .rev()
            .copied()
            .find(|&i| c.wins[i].alive && !c.wins[i].minimized && c.wins[i].ws == *c.ws
                && (allow_related||!c.wins[i].is_related()));
    let save = matches!(&action, Action::Close | Action::Maximize);
    match action {
        Action::LuaKey => return, // only the physical keyboard path can dispatch callbacks
        Action::Launcher => {
            *c.menu = true;
            *c.menu_sel = 0;
            *c.entries = c.apps.launcher.clone();
        }
        Action::Workspace(ws) => {
            if ws<c.apps.workspaces && *c.ws != ws {
                *c.ws_tick = c.now;
                *c.ws = ws;
            }
        }
        Action::WorkspaceCycle(direction)=>{
            let ws=settings::window_navigation::cycle_workspace(*c.ws,c.apps.workspaces,direction);
            if *c.ws!=ws{*c.ws_tick=c.now;*c.ws=ws;}
        }
        Action::MoveWorkspace(ws)=>{
            move_workspace(c,focus,ws);
        }
        Action::MoveWorkspaceCycle(direction)=>{
            let ws=settings::window_navigation::cycle_workspace(*c.ws,c.apps.workspaces,direction);
            move_workspace(c,focus,ws);
        }
        Action::FocusCycle(direction)=>{
            let visible:Vec<bool>=c.wins.iter().enumerate().map(|(i,_)|crate::related_surface::focus_cycle_eligible(c.wins,c.z,i,*c.ws)).collect();
            if let Some(i)=settings::window_navigation::cycle_focus(c.z,&visible,direction){
                crate::related_surface::reorder_after_root_cycle(c.wins,c.z);
                libdunit::println(&alloc::format!("gui_server: focus cycle pid={} workspace={}",c.wins[i].pid,*c.ws+1));
            }
        }
        Action::ToggleFloating=>{
            if let Some(i)=focus{
                let w=&mut c.wins[i];
                let detach=!w.lua_floating||w.state==WinState::Tiled;
                w.lua_floating=detach;
                if detach&&w.state!=WinState::Floating{
                    set_window_state(c.server,c.clients,w,WinState::Floating,c.bw,c.bh,c.ly,&c.shell.insets);
                }
                c.lua_requests.reset();
                libdunit::println(&alloc::format!("gui_server: floating pid={} detached={}",w.pid,u8::from(detach)));
            }
        }
        Action::Launch(id) => {
            if let Some(app) = c.apps.apps.iter().position(|a| a.id == id) {
                try_launch(
                    c.server,
                    c.clients,
                    c.apps,
                    app,
                    *c.ws,
                    c.next_id,
                    c.ly.max_windows,
                    c.notifs,
                    c.notifications,
                    c.now,
                );
            }
        }
        Action::Retile => {
            if let Some(i) = focus {
                c.wins[i].lua_floating = false;
                c.lua_requests.reset();
            }
        }
        Action::Maximize => {
            if let Some(i) = focus {
                let from = c.effects.input_geometry(&c.wins[i], c.now).outer();
                toggle_maximize(
                    c.server,
                    c.clients,
                    &mut c.wins[i],
                    c.bw,
                    c.bh,
                    c.ly,
                    &c.shell.insets,
                );
                c.effects.transition(&c.wins[i], Some(from), c.now, c.duration != 0);
            }
        }
        Action::Close | Action::Minimize => {
            if let Some(mut i) = focus {
                if action==Action::Close {i=crate::related_surface::close_target(c.wins,c.z,i);}
                let w = &mut c.wins[i];
                let (target, edge) = c.shell.dock_target(w.app as usize).unwrap_or(((
                    c.bw as i32 / 2,
                    c.bh as i32 - 1,
                    1,
                    1,
                ), animation::Edge::Bottom));
                let style = window_effects::PaintStyle {
                    visuals: &c.shell.visuals,
                    theme: c.theme,
                    layout: c.ly,
                    effects: c.fx,
                    font: c.font,
                    apps: c.apps,
                };
                if action == Action::Close {
                    if !window_is_multi(c.clients,w) {
                    c.effects.start(
                        w,
                        c.back,
                        c.bw,
                        c.bh,
                        w.outer(),
                        c.now,
                        c.duration,
                        animation::Effect::Fade,
                        animation::Easing::ease_out(),
                        true,
                        &style,
                    );
                    w.alive = false;
                    }
                    request_window_close(c.server, c.clients, w);
                } else {
                    c.effects
                        .minimize(w, c.back, c.bw, c.bh, target, edge, c.now, c.duration, &style);
                    if let Some(name) = c
                        .policy
                        .for_app(
                            c.apps
                                .apps
                                .get(w.app as usize)
                                .map(|a| a.id.as_str())
                                .unwrap_or(""),
                        )
                        .animation
                    {
                        let (effect, easing) = window_effects::preset(&name, w.outer(), target);
                        c.effects
                            .configure(w.shell_id(), effect, c.duration, easing, c.now);
                    }
                    w.minimized = true;
                    libdunit::println(&alloc::format!("gui_server: minimized pid={}", w.pid));
                }
            }
        }
    }
    if save {
        if let Some(i) = focus {
            session_remember(c.session, c.apps, &c.wins[i]);
            c.session.persist();
        }
    }
}


fn move_workspace(c:&mut Context,focus:Option<usize>,ws:usize){
    if ws>=c.apps.workspaces{return;}
    let Some(i)=focus else{return;};
    let w=&mut c.wins[i];
    if w.is_related(){return;}
    if w.ws==ws{return;}
    w.ws=ws;
    w.motion=None;
    c.lua_requests.reset();
    libdunit::println(&alloc::format!("gui_server: moved workspace pid={} workspace={}",w.pid,ws+1));
}

/// Front-to-back metadata only. The server alone retains identity and lifetime.
pub struct GeometryContext<'a> {
    pub bounds: lua_policy::windows::Geometry,
    pub minimum: &'a Minima,
    pub captured: Option<usize>,
}
impl GeometryContext<'_>{
    fn limits(&self,w:&Win,index:usize)->lua_policy::windows::Limits {
        let (mw,mh)=self.minimum.known.get(w.app as usize).copied().unwrap_or(self.minimum.other);
        lua_policy::windows::Limits{outer:w.outer(),workarea:self.bounds,
            minimum:(mw+2*w.border,mh+w.title_h+2*w.border),
            floating:w.lua_floating&&w.state==WinState::Floating,captured:self.captured==Some(index)}
    }
}
pub fn geometry_bounds(bw:usize,bh:usize,ins:&Insets)->lua_policy::windows::Geometry{
    (ins.left,ins.top,(bw as i32-ins.left-ins.right).max(1),(bh as i32-ins.top-ins.bottom).max(1))
}
pub fn lua_snapshot(next:&mut u32,event:lua_policy::Event,wins:&[Win],z:&[usize],ws:usize,apps:&Applications,geometry:&GeometryContext<'_>)
    ->Result<lua_policy::windows::Snapshot,&'static str>{
    use core::fmt::Write;use lua_policy::windows::{Grant,Snapshot};
    let mut view=Snapshot::default();let(bx,by,bw,bh)=geometry.bounds;
    writeln!(&mut view.input,"SNAP {} {bx} {by} {bw} {bh}",ws+1).map_err(|_|"snapshot encode")?;
    for &i in z.iter().rev(){
        let Some(w)=wins.get(i).filter(|w|w.alive&&!w.is_related()&&!w.minimized&&w.ws==ws) else{continue};
        if view.grants.len()==32{return Err("too many windows in snapshot");}
        let token=(*next).checked_add(1).filter(|v|*v<=i32::MAX as u32).ok_or("window token limit")?;*next=token;
        let id=apps.apps.get(w.app as usize).map(|a|a.id.as_str()).filter(|id|id.len()<=64).unwrap_or("@");
        let flags=u8::from(view.grants.is_empty())|(u8::from(w.lua_floating)<<1)|(u8::from(event.window_id==w.shell_id())<<2)|(u8::from(w.state==WinState::Maximized)<<3);
        let (x,y,width,height)=w.outer();
        let (mw,mh)=geometry.limits(w,i).minimum;
        writeln!(&mut view.input,"VIEW {token} {id} {flags} {x} {y} {width} {height} {mw} {mh}").map_err(|_|"snapshot encode")?;
        view.grants.push(Grant{token,window_id:w.shell_id(),born:w.born,workspace:ws,geometry:(x,y,width,height)});
    }Ok(view)
}
pub enum LuaAction {Desktop(settings::policy::Action),Window(lua_policy::windows::Grant,lua_policy::windows::Op)}
pub fn prepare_lua_actions(commands:&[String],grants:&[lua_policy::windows::Grant],wins:&[Win],ws:usize,apps:&Applications,geometry:&GeometryContext<'_>)
    ->Result<Vec<LuaAction>,&'static str>{
    if commands.iter().any(|s|s.starts_with("window:")){
        let live=|g:lua_policy::windows::Grant|wins.iter().any(|w|g.matches(w.shell_id(),w.born,w.ws,ws,w.alive&&!w.minimized));
        let plan=lua_policy::windows::authorize(commands,grants,apps.workspaces,live)?;
        lua_policy::windows::authorize_geometry(&plan,|g|wins.iter().enumerate().find(|(_,w)|g.matches(w.shell_id(),w.born,w.ws,ws,w.alive&&!w.minimized)).map(|(i,w)|geometry.limits(w,i)))?;
        return Ok(plan.into_iter().map(|(g,op)|LuaAction::Window(g,op)).collect());
    }commands.iter().map(|s|settings::policy::action(s,apps).map(LuaAction::Desktop)).collect()
}
pub fn geometry_animations_conflict(commands:&[LuaAction],animations:&[lua_policy::Animation])->bool{
    commands.iter().any(|cmd|match cmd{
        LuaAction::Window(grant,lua_policy::windows::Op::Geometry(_))=>lua_policy::geometry_animation_conflicts(grant.window_id,animations),
        _=>false,
    })
}
pub fn run_lua(action:LuaAction,c:&mut Context){
    use lua_policy::windows::Op;
    let (grant,op)=match action{LuaAction::Desktop(a)=>return run(a,c),LuaAction::Window(g,op)=>(g,op)};
    let Some(i)=c.wins.iter().position(|w|grant.matches(w.shell_id(),w.born,w.ws,*c.ws,w.alive&&!w.minimized))else{return;};
    match op{
        Op::Focus=>raise_window(c.z,i),
        Op::Move(ws)=>move_workspace(c,Some(i),ws),
        Op::Geometry((x,y,width,height))=>{
            // The entire command batch has already validated exact outer geometry,
            // live identity, active pointer ownership and current window minima.
            let w=&mut c.wins[i];w.motion=None;
            if c.effects.cancel_geometry(w.shell_id()){
                libdunit::println("gui_server: Lua geometry cancelled prior window animation");
            }
            let target=(x+w.border,y+w.title_h+w.border,width-2*w.border,height-w.title_h-2*w.border);
            request_window_geometry(c.server,c.clients,w,target);
            session_remember(c.session,c.apps,w);
            c.session.persist();
        },
        Op::Float|Op::Retile=>{
            let w=&mut c.wins[i];w.lua_floating=matches!(op,Op::Float);
            if w.state==WinState::Maximized||(w.lua_floating&&w.state!=WinState::Floating){
                set_window_state(c.server,c.clients,w,WinState::Floating,c.bw,c.bh,c.ly,&c.shell.insets);
            }c.lua_requests.reset();
        }
    }libdunit::println(&alloc::format!("gui_server: Lua window {:?} committed token={}",op,grant.token));
}
#[derive(Default,PartialEq,Eq)]
pub struct LayoutInputs {pub ids:Vec<u32>,pub minima:Vec<(u32,u32)>,pub width:u32,pub height:u32}
pub struct Minima {known:Vec<(i32,i32)>,other:(i32,i32)}
impl Minima{
    pub fn new(skin:&dunit_style::shell::Visuals,policy:&settings::policy::PolicyConfig,apps:&Applications)->Self{
        Self::candidate(skin,policy,apps,apps)
    }
    pub fn candidate(skin:&dunit_style::shell::Visuals,policy:&settings::policy::PolicyConfig,live:&Applications,next:&Applications)->Self{
        let minimum=|id:&str|policy.minimum_for_app(id,skin.window_min_width,skin.window_min_height);
        let other=minimum("");
        let known=live.apps.iter().map(|app|if next.apps.iter().any(|a|a.id==app.id){minimum(&app.id)}else{other}).collect();
        Self{known,other}
    }
}
impl LayoutInputs{
    pub fn read(&mut self,wins:&[Win],ws:usize,bw:usize,bh:usize,ins:&Insets,cache:&Minima,ly:&Layout){
        self.ids.clear();self.minima.clear();
        for w in wins.iter().filter(|w|w.alive&&!w.is_related()&&!w.minimized&&w.ws==ws&&!w.lua_floating&&w.state!=WinState::Maximized){
            self.ids.push(w.shell_id());let(mw,mh)=cache.known.get(w.app as usize).copied().unwrap_or(cache.other);
            self.minima.push(((mw+ly.border*2) as u32,(mh+ly.title_h+ly.border*2) as u32));
        }
        self.width=(bw as i32-ins.left-ins.right).max(1) as u32;self.height=(bh as i32-ins.top-ins.bottom).max(1) as u32;
    }
}
