//! One Live-only trusted SDK client and one private, bounded installer worker.
//! The existing compositor system-control authority stays in this process.
use alloc::{format,string::{String,ToString}};
use core::sync::atomic::{AtomicBool,Ordering};
use dunit_install_ui as wire;
use wire::{Kind,Request};
static LAUNCHED:AtomicBool=AtomicBool::new(false);
static WORKER:dunit::sync::Mutex<Option<dunit::thread::JoinHandle<()>>>=dunit::sync::Mutex::new(None);
pub(super) struct Peer(pub u32);
impl Drop for Peer{fn drop(&mut self){let _=libdunit::close(self.0 as usize);}}
fn diag(command:&str)->Result<String,()>{
 let mut out=[0u8;wire::MAX_BODY];
 let n=libdunit::terminal_diag(command,&mut out);
 if n<0||n as usize>=out.len(){return Err(());}
 core::str::from_utf8(&out[..n as usize]).map(|s|s.to_string()).map_err(|_|())
}
fn eligible()->bool{
 dunit::fs::read_bounded(wire::POLICY,256).is_ok_and(|bytes|bytes==wire::POLICY_BYTES)
 && diag("installer.status").is_ok_and(|s|s=="DUNIT-LIVE-INSTALLER-1 available\n")
}
pub(super) fn prepare()->Option<Peer>{
 if !eligible()||LAUNCHED.swap(true,Ordering::AcqRel){return None;}
 let mut fds=[0u32;2];let result=libdunit::syscall6(libdunit::SYSCALL_LOCAL_SOCKET_PAIR,64|128,
  fds.as_mut_ptr() as usize,0,0,0,0);
 if result!=0||fds[0]<3||fds[1]<3||fds[0]==fds[1]{return None;}
 let server=Peer(fds[0]);let peer=Peer(fds[1]);
 match dunit::thread::Builder::new().spawn(move||serve(server)){
  Ok(worker)=>{*WORKER.lock()=Some(worker);Some(peer)}
  Err(_)=>None,
 }
}
pub(super) fn reap(){
 let finished={let mut w=WORKER.lock();if w.as_ref().is_some_and(|h|h.is_finished()){w.take()}else{None}};
 if let Some(worker)=finished{let _=worker.join();}
}
struct Plan{device:String,whole:bool,token:u32}
struct Broker{pending:Option<Plan>,next:u32}
impl Broker{
 fn new()->Self{Self{pending:None,next:1}}
 fn cancel(&mut self){
  if let Some(plan)=self.pending.take(){let _=diag(&format!("install.dunit {} --cancel-plan",plan.device));}
 }
 fn run(&mut self,req:Request<'_>)->(Kind,u32,String){
  match req{
   Request::List=>match diag("lsblk"){Ok(s)=>(Kind::List,0,s),Err(_)=>(Kind::Error,0,"Could not read the disk list.".into())},
   Request::Cancel=>{self.cancel();(Kind::Cancelled,0,"Installation plan cancelled.".into())}
   Request::Apply(token)=>{
    if !self.pending.as_ref().is_some_and(|p|p.token==token){return(Kind::Error,0,"The installation plan is no longer current.".into());}
    let p=self.pending.take().unwrap();
    let command=format!("install.dunit {} {} --yes",p.device,if p.whole{"--apply-whole"}else{"--apply-plan"});
    match diag(&command){
     Ok(s) if s.lines().any(|l|l=="Dunit OS installed successfully (preserving mode, UEFI)"||l=="Dunit OS installed successfully (whole disk)")=>(Kind::Success,token,s),
     Ok(s) if s.contains("committed")||s.contains("could not be verified")=>(Kind::Unknown,token,s),
     Ok(s)=>(Kind::Error,token,s),
     Err(_)=>(Kind::Unknown,token,"The install response was lost. Inspect the disk before retrying.".into()),
    }
   }
   request=>{
    self.cancel();
    let (device,whole,command)=match request{
     Request::Whole(d)=>(d,true,format!("install.dunit {d} --plan-whole")),
     Request::Free(d,m)=>(d,false,format!("install.dunit {d} --plan-free {m}")),
     Request::Partition(d,i)=>(d,false,format!("install.dunit {d} --plan-partition {i}")),
     _=>return(Kind::Error,0,"Unsupported request.".into()),
    };
    match diag(&command){
     Ok(s) if s.contains("This preview made no writes.")&&!s.contains("install.dunit: ")=>{
      let token=self.next;self.next=self.next.wrapping_add(1).max(1);
      self.pending=Some(Plan{device:device.into(),whole,token});(Kind::Plan,token,s)
     },
     Ok(s)=>(Kind::Error,0,s),
     Err(_)=>{let _=diag(&format!("install.dunit {device} --cancel-plan"));(Kind::Error,0,"Could not produce a verified installation plan.".into())},
    }
   }
  }
 }
}
fn serve(fd:Peer){
 let mut broker=Broker::new();let mut input=[0u8;wire::MAX_PACKET];
 libdunit::println("[WELCOME-INSTALLER] private worker ready");
 loop{
  let n=libdunit::read(fd.0 as usize,&mut input);
  if n==libdunit::EAGAIN{libdunit::sleep_ms(20);continue;}
  if n<=0||n as usize>input.len(){break;}
  let (kind,token,body)=match wire::parse(&input[..n as usize]){
   Some(r)=>broker.run(r),None=>(Kind::Error,0,"Invalid installer request.".into())
  };
  let Some(reply)=wire::reply(kind,token,&body) else{break;};
  let mut sent=false;
  for _ in 0..250{
   let n=libdunit::write(fd.0 as usize,reply.as_bytes());
   if n==libdunit::EAGAIN{libdunit::sleep_ms(20);continue;}
   sent=n==reply.len() as isize;break;
  }
  if !sent{break;}
 }
 broker.cancel();libdunit::println("[WELCOME-INSTALLER] private worker closed");
}
