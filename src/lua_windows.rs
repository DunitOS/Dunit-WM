//! Private Lua worker protocol. Tokens refer to one event's read-only view,
//! never a process capability, PID, or mutable index in the compositor.
extern crate alloc;
use alloc::{string::String, vec::Vec};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Grant { pub token:u32, pub window_id:u32, pub born:u64, pub workspace:usize, pub geometry:Geometry }
pub type Geometry = (i32,i32,i32,i32);
/// Live limits are derived from compositor-owned workarea, current decoration
/// metrics and app-specific minima. A script can never supply these limits.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Limits {
    pub outer: Geometry,
    pub workarea: Geometry,
    pub minimum: (i32,i32),
    pub floating: bool,
    pub captured: bool,
}
impl Limits {
    pub fn allows(&self,geometry:Geometry)->bool{
        let (x,y,w,h)=geometry;
        let (bx,by,bw,bh)=self.workarea;
        self.floating&&!self.captured&&self.minimum.0>0&&self.minimum.1>0&&
        bw>0&&bh>0&&w>=self.minimum.0&&h>=self.minimum.1&&x>=bx&&y>=by&&
        i64::from(x)+i64::from(w)<=i64::from(bx)+i64::from(bw)&&
        i64::from(y)+i64::from(h)<=i64::from(by)+i64::from(bh)
    }
}
#[derive(Default)]
pub struct Snapshot { pub input:String, pub grants:Vec<Grant> }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Op { Focus, Float, Retile, Move(usize), Geometry(Geometry) }
pub fn decode(command:&str)->Option<(u32,Op)>{
    let (token,op)=command.strip_prefix("window:")?.split_once(':')?;
    let token=decimal(token,i32::MAX as u32)?;
    let op=match op{"focus"=>Op::Focus,"float"=>Op::Float,"retile"=>Op::Retile,
        _=>{
            if let Some(fields)=op.strip_prefix("geometry:"){
                let mut fields=fields.split(':');
                let x=coordinate(fields.next()?)?;
                let y=coordinate(fields.next()?)?;
                let w=decimal(fields.next()?,16384)? as i32;
                let h=decimal(fields.next()?,16384)? as i32;
                if fields.next().is_some(){return None;}
                Op::Geometry((x,y,w,h))
            }else{Op::Move(decimal(op.strip_prefix("move:")?,9)? as usize-1)}
        }};

    Some((token,op))
}
fn coordinate(s:&str)->Option<i32>{
    if s=="0"{Some(0)}else{decimal(s,16384).map(|n|n as i32)}
}
fn decimal(s:&str,max:u32)->Option<u32>{
    if s.starts_with('0')||!s.bytes().all(|c|c.is_ascii_digit()){return None}
    s.parse::<u32>().ok().filter(|n|*n>0&&*n<=max)
}
impl Grant {
    pub fn matches(self,window_id:u32,born:u64,workspace:usize,active:usize,visible:bool)->bool{
        visible&&self.window_id==window_id&&self.born==born&&self.workspace==workspace&&workspace==active
    }
}
/// Validate the entire batch before exposing any mutation. An already moved
/// target cannot be used again unless it stays in the same workspace.
pub fn authorize(commands:&[String],grants:&[Grant],workspaces:usize,
    live:impl Fn(Grant)->bool)->Result<Vec<(Grant,Op)>,&'static str>{
    let mut plan=Vec::new();let mut moved=Vec::new();
    for command in commands{
        let (token,op)=decode(command).ok_or("mixed implicit and explicit targets")?;
        let grant=*grants.iter().find(|g|g.token==token).ok_or("unknown window token")?;
        if !live(grant)||moved.contains(&token){return Err("stale window token");}
        if let Op::Move(to)=op{
            if to>=workspaces{return Err("unknown workspace");}
            if to!=grant.workspace{moved.push(token);}
        }
        plan.push((grant,op));
    }
    Ok(plan)
}
/// Check geometry against the exact current snapshot and all earlier commands.
/// A batch cannot implicitly float, retile or reposition the same geometry
/// target to bypass its limits; one geometry edit per token keeps client
/// CONFIGURE requests deterministic. Focus and workspace moves remain composable.
pub fn authorize_geometry(plan:&[(Grant,Op)],live:impl Fn(Grant)->Option<Limits>)->Result<(),&'static str>{
    for (i,(grant,op)) in plan.iter().enumerate(){
        let Op::Geometry(rect)=op else{continue};
        let limits=live(*grant).ok_or("geometry target is no longer live")?;
        if limits.outer!=grant.geometry||!limits.allows(*rect){
            return Err("stale, nonfloating, captured or out-of-bounds geometry");
        }
        // Limit geometry to already floating windows. A same-batch state
        // change can otherwise enqueue two independent Configure requests.
        if plan[..i].iter().any(|(g,prior)|g.token==grant.token&&matches!(prior,Op::Float|Op::Retile|Op::Geometry(_)))
            ||plan[i+1..].iter().any(|(g,next)|g.token==grant.token&&matches!(next,Op::Float|Op::Retile|Op::Geometry(_))){
            return Err("conflicting window geometry operations");
        }
    }Ok(())
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn wire_is_canonical_bounded_and_not_a_shell(){
        assert_eq!(decode("window:12:move:2"),Some((12,Op::Move(1))));
        assert_eq!(decode("window:12:geometry:0:40:800:600"),Some((12,Op::Geometry((0,40,800,600)))));
        for x in ["0:0:1:0","-1:0:100:100","00:0:100:100","0:0:16385:100","0:0:100:100:1","0:+1:100:100"]{
            assert!(decode(&alloc::format!("window:12:geometry:{x}")).is_none(),"{x}");
        }
        for x in ["window:0:focus","window:+2:focus","window:1:move:10","window:1:move:0","window:1:close","window:01:float","window:2147483648:focus","window:1:focus:extra"]{assert!(decode(x).is_none(),"{x}");}
    }
    #[test] fn grant_does_not_follow_reused_pid_or_workspace(){
        let g=Grant{token:1,window_id:5,born:9,workspace:0,geometry:(30,40,315,225)};
        assert!(g.matches(5,9,0,0,true));
        assert!(!g.matches(5,10,0,0,true));assert!(!g.matches(5,9,1,1,true));
        assert!(!g.matches(5,9,0,1,true));assert!(!g.matches(5,9,0,0,false));
    }
    #[test] fn geometry_checks_bounds_minima_capture_and_snapshot_before_any_command(){
        let g=Grant{token:1,window_id:5,born:9,workspace:0,geometry:(30,40,315,225)};
        let other=Grant{token:2,..g};
        let limits=Limits{outer:g.geometry,workarea:(10,20,800,600),minimum:(250,180),floating:true,captured:false};
        let edit=Op::Geometry((100,100,300,200));
        assert!(authorize_geometry(&[(g,edit),(other,Op::Focus)],|_|Some(limits)).is_ok());
        assert!(authorize_geometry(&[(g,edit),(g,Op::Move(1))],|_|Some(limits)).is_ok());
        for rect in [(0,40,300,200),(30,40,249,200),(500,100,400,200),(50,500,300,200),(30,40,i32::MAX,200)]{
            assert!(authorize_geometry(&[(other,Op::Focus),(g,Op::Geometry(rect))],|_|Some(limits)).is_err());
        }
        for bad in [Limits{floating:false,..limits},Limits{captured:true,..limits},Limits{outer:(31,40,315,225),..limits}]{
            assert!(authorize_geometry(&[(g,edit)],|_|Some(bad)).is_err());
        }
        for conflicting in [Op::Retile,Op::Float,edit]{
            assert!(authorize_geometry(&[(g,edit),(g,conflicting)],|_|Some(limits)).is_err());
            assert!(authorize_geometry(&[(g,conflicting),(g,edit)],|_|Some(limits)).is_err());
        }
        assert!(authorize_geometry(&[(g,edit)],|_|None).is_err());
    }
    #[test] fn authorization_is_atomic_and_independent_of_focus_order(){
        let a=Grant{token:55,window_id:10,born:4,workspace:0,geometry:(30,40,315,225)};let b=Grant{token:56,window_id:22,born:12,workspace:0,geometry:(30,40,315,225)};
        let input=|items:&[&str]|items.iter().map(|s|String::from(*s)).collect::<Vec<_>>();
        let ok=input(&["window:56:focus","window:55:move:2"]);
        assert_eq!(authorize(&ok,&[a,b],2,|_|true).unwrap(),[(b,Op::Focus),(a,Op::Move(1))]);
        for bad in ["window:49:float","window:55:move:3","workspace:2"]{assert!(authorize(&input(&["window:56:focus",bad]),&[a,b],2,|_|true).is_err());}
        assert!(authorize(&ok,&[a,b],2,|g|g!=a).is_err());
        assert!(authorize(&input(&["window:55:move:2","window:55:focus"]),&[a,b],2,|_|true).is_err());
    }
}
