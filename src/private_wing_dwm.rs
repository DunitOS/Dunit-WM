//! Developer-only direct DWM child lease. No PID attachment API, generic FD
//! transfer, external launch request, or new public GUI protocol operation.
use alloc::{format, vec::Vec};
use libdunit::{self as sys, private_wing_dwm_fixture as wire, WaitStatus};
use libdunit::process::{self, WingCohortLaunch};
use super::{ClientState, Server, settings, transfer_runtime};
use gui_protocol_v1::server::ConnId;

pub(super) fn reserved_entry(entry: &settings::AppEntry) -> bool {
    #[cfg(feature = "private-wing-dwm-cohort-bootstrap-test")]
    if entry.exec=="/system/libexec/wing-bootstrap-wrong-sender"
        || process::resolve_program(entry.exec.as_str()).ok().as_deref()==Some("/system/libexec/wing-bootstrap-wrong-sender") {
        return true;
    }
    entry.id == wire::APP_ID || entry.exec == wire::UI
        || process::resolve_program(entry.exec.as_str()).ok().as_deref() == Some(wire::UI)
}

fn exact_entry(entry: &settings::AppEntry) -> bool {
    entry.id == wire::APP_ID && entry.exec == wire::UI
        && matches!(entry.kind, settings::AppKind::Gui) && entry.arguments.is_empty()
        && process::resolve_program(entry.exec.as_str()).ok().as_deref() == Some(wire::UI)
}

fn exact_catalog(text: &str) -> bool {
    if text.len() > 512 { return false; }
    let mut seen = 0u8;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') { continue; }
        let Some((key,value)) = line.split_once('=') else { return false; };
        let value = value.trim();
        let quoted = |exact| value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) == Some(exact);
        let bit = match key.trim() {
            "format" if value == "1" => 1,
            "dwm" if quoted(wire::DWM) => 2,
            "ui" if quoted(wire::UI) => 4,
            "web" if quoted(wire::WEB) => 8,
            "network" if quoted(wire::NETWORK) => 16,
            _ => return false,
        };
        if seen & bit != 0 { return false; }
        seen |= bit;
    }
    seen == 31
}

fn typed_open(fd: u32) -> bool {
    let mut b = [0u8;32];
    let rc = sys::syscall6(sys::SYSCALL_LOCAL_PACKET_OP, 0, fd as usize,
        b.as_mut_ptr() as usize, b.len(), 0, 0);
    if rc != 0 { return false; }
    let u32at = |i:usize| u32::from_le_bytes(b[i*4..i*4+4].try_into().unwrap());
    // Exact current connected typed packet pair, inline bound and CLOEXEC.
    u32at(0)==1 && u32at(1)==32 && u32at(2)==1 && u32at(3)==4096 && u32at(4)==8
        && u32at(5)&!31==0 && u32at(5)&25==25 && u32at(6)==0 && u32at(7)==0
}

fn errno(rc: isize) -> i32 {
    if (-4095..0).contains(&rc) { rc as i32 } else { sys::EIO as i32 }
}

fn close(fd: &mut Option<u32>) -> bool {
    // LocalPacket's native close drops the descriptor before its infallible
    // socket cleanup. EBADF establishes absence; a different unexpected
    // result prevents a verified report. Never retry a stale numeric FD.
    fd.take().is_none_or(|fd| matches!(sys::close(fd as usize),0|sys::EBADF))
}

fn exited(pid: u32) -> Option<WaitStatus> {
    use sys::wait_set::{self, Event, Interest, EXITED};
    let mut event = [Event::default()];
    if wait_set::wait(&[Interest::process(pid,0)], &mut event, 0) != Ok(1)
        || event[0].events & EXITED == 0 { return None; }
    let mut status = WaitStatus::empty();
    (sys::wait(pid,&mut status)==pid as isize).then_some(status)
}

// Dedicated developer-test build only. The real selected feature does not
// spawn an attacker or admit arbitrary child paths/requests. Wait for the
// *actual* ordinary test child exit before the genuine Bootstrap is sent.
#[cfg(feature = "private-wing-dwm-cohort-bootstrap-test")]
pub(super) fn wrong_sender_test(actual_ui:u32) -> Result<(),isize> {
    const TEST: &str="/system/libexec/wing-bootstrap-wrong-sender";
    let ui=format!("{actual_ui}");
    let dwm=format!("{}",sys::get_pid());
    let rc=process::spawn_args_env(TEST,&[TEST,&ui,&dwm],&[]);
    let pid=u32::try_from(rc).ok().filter(|&p|p>1 && p!=u32::MAX).ok_or(errno(rc) as isize)?;
    let start=super::frame_runtime::monotonic_ns().ok();
    let mut canceled=false;
    let mut first=true;
    loop {
        if let Some(status)=exited(pid) {
            if status.exited() && status.code==0 && !canceled {
                sys::println(&format!("[WING-DWM-LEASE-TEST] wrong Bootstrap sender reaped pid={pid} actual_ui={actual_ui}"));
                return Ok(());
            }
            return Err(sys::EIO);
        }
        let elapsed=start.zip(super::frame_runtime::monotonic_ns().ok())
            .map_or(u64::MAX,|(a,b)|b.saturating_sub(a));
        if canceled || elapsed>=2_000_000_000 {
            canceled=true;
            let _=sys::kill(pid);
            if first {
                sys::println("[WING-DWM-LEASE-TEST] wrong-sender deadline; retiring actual test child");
                first=false;
            }
        }
        sys::sleep_ms(5);
    }
}

struct Child {
    pid: u32,
    conn: ConnId,
    registered: bool,
    kill_sent: bool,
}

pub(super) struct Lease {
    ends: [Option<u32>;wire::UI_SOURCES.len()],
    report: Option<u32>,
    ready: bool,
    consumed: bool,
    canceled: bool,
    failure_reported: bool,
    child: Option<Child>,
}

impl Lease {
    pub fn from_launch(env: sys::RawEnvp) -> Result<Self,isize> {
        // Set CLOEXEC immediately, before reading files or starting any app.
        // On startup failure the entire process exits; no inherited role FD
        // is ever exposed through ordinary GUI child spawning.
        for fd in wire::UI_SOURCES.into_iter().chain([wire::REPORT_FD]) {
            if sys::syscall3(sys::SYSCALL_FCNTL,fd as usize,1,1)!=0 || !typed_open(fd) {
                return Err(sys::EACCES);
            }
        }
        if sys::argc()!=2 || sys::arg(0)!=Some(wire::DWM) || sys::arg(1)!=Some(wire::DWM_ARG)
            || sys::get_pid()<=1 || sys::process_launch_state_v1()!=sys::PROCESS_LAUNCH_ORDINARY as isize
            || (!env.is_null() && !unsafe { *env }.is_null()) {
            return Err(sys::EINVAL);
        }
        let catalog = sys::read_binary_checked(wire::CATALOG,512)?;
        if !core::str::from_utf8(&catalog).ok().is_some_and(exact_catalog) {
            return Err(sys::EACCES);
        }
        sys::println("[WING-DWM-LEASE] ordinary startup exact fixed typed endpoints CLOEXEC");
        Ok(Self {
            ends: wire::UI_SOURCES.map(Some), report: Some(wire::REPORT_FD),
            ready:false, consumed:false, canceled:false, failure_reported:false, child:None,
        })
    }

    fn send(&mut self, f: wire::Frame) -> bool {
        let Some(fd)=self.report else { return false; };
        if sys::write(fd as usize,&f.encode())==wire::FRAME_LEN as isize { return true; }
        let _=close(&mut self.report);
        sys::println("[WING-DWM-LEASE] status write failed; retiring");
        false
    }

    fn close_sources(&mut self) -> bool {
        let mut ok=true;
        for fd in &mut self.ends { ok &= close(fd); }
        ok
    }

    fn terminate(&mut self, server: &mut Server) {
        self.consumed=true;
        self.canceled=true;
        if !self.close_sources() {
            sys::println("[WING-DWM-LEASE] source close failed");
            let _=close(&mut self.report);
        }
        if let Some(child)=self.child.as_mut() {
            server.disconnect_peer(child.conn);
            if !child.kill_sent {
                let rc=sys::kill(child.pid);
                child.kill_sent=rc==0 || rc==sys::ESRCH;
                if !child.kill_sent {
                    sys::println(&format!("[WING-DWM-LEASE] child kill pending pid={} rc={rc}",child.pid));
                }
            }
        } else {
            let _=close(&mut self.report);
        }
    }

    pub fn fail(&mut self, server: &mut Server, rc: isize) {
        if !self.failure_reported {
            self.failure_reported=true;
            let pid=self.child.as_ref().map_or(0,|c|c.pid);
            let _=self.send(wire::Frame::new(wire::FAILURE,pid,0,errno(rc),0));
            sys::println(&format!("[WING-DWM-LEASE] failure pid={pid} rc={rc}"));
        }
        self.terminate(server);
    }

    /// The first readiness bit comes from the real desktop painter/liveness
    /// path. Only a genuine direct input launcher can consume this lease.
    pub fn poll(&mut self, server: &mut Server, desktop_ready: bool) {
        if let Some(fd)=self.report {
            let mut b=[0u8;wire::FRAME_LEN];
            // Only a single valid cancellation is accepted. Any malformed
            // packet/attachment, wrong PID, duplicate or EOF retires our
            // actual child, not a PID supplied by the packet. Authenticated
            // CANCEL0 retires the one-shot lease even if actual SPAWNED
            // and its receipt crossed; it can never select another PID.
            for _ in 0..2 {
                let rc=sys::read(fd as usize,&mut b);
                if rc==sys::EAGAIN { break; }
                if rc==0 {
                    let _=close(&mut self.report);
                    self.terminate(server);
                    break;
                }
                let cancel=rc==wire::FRAME_LEN as isize
                    && wire::Frame::decode(&b).is_some_and(|f| f.op==wire::CANCEL
                        && (f.pid==0 || self.child.as_ref().is_some_and(|c|c.pid==f.pid)));
                if !cancel || self.canceled {
                    self.fail(server,if rc<0 { rc } else { sys::EINVAL });
                    break;
                }
                if self.child.is_none() {
                    self.fail(server,sys::EPIPE); // explicit no-child report
                    break;
                }
                self.terminate(server);
            }
        }
        if self.canceled { self.terminate(server); }
        if desktop_ready && !self.ready && !self.consumed {
            if self.send(wire::Frame::new(wire::READY,sys::get_pid(),0,0,0)) {
                self.ready=true;
                sys::println("[WING-DWM-LEASE] ready actual desktop");
            } else {
                self.terminate(server);
            }
        }
        // A child whose bootstrap or SPAWNED send failed may never have
        // entered ClientState. It still has exactly one owner and reap path.
        if let Some(child)=self.child.as_ref().filter(|c|!c.registered) {
            let (pid,conn)=(child.pid,child.conn);
            if let Some(status)=exited(pid) {
                server.disconnect_peer(conn);
                self.reaped(pid,&status,server.connection(conn).is_none());
            }
        }
    }

    pub fn matches(&self, entry:&settings::AppEntry) -> bool {
        self.ready && !self.consumed && self.report.is_some() && exact_entry(entry)
    }

    /// Caller already reserved a real protocol connection. Store the real
    /// direct child before any report or Bootstrap can fail.
    pub fn spawn(&mut self, server:&mut Server, conn:ConnId) -> Option<u32> {
        self.poll(server,false); // cancellation may have arrived after click
        if !self.ready || self.consumed || self.report.is_none() {
            return None;
        }
        self.consumed=true;
        let rc=process::spawn_with_wing_role(wire::UI,WingCohortLaunch::DwmUi);
        let pid=u32::try_from(rc).ok().filter(|&p|p>1 && p!=u32::MAX);
        if let Some(pid)=pid {
            self.child=Some(Child { pid,conn,registered:false,kill_sent:false });
        }
        let closed=self.close_sources();
        let Some(pid)=pid else {
            self.fail(server,rc);
            return None;
        };
        if !self.send(wire::Frame::new(wire::SPAWNED,pid,0,0,0)) {
            self.terminate(server);
            return None;
        }
        if !closed {
            self.fail(server,sys::EIO);
            return None;
        }
        sys::println(&format!("[WING-DWM-LEASE] spawned pid={pid} conn={conn}"));
        Some(pid)
    }

    /// Consume any already-enqueued cancel/EOF, including during the separate
    /// developer wrong-sender test, before sending the genuine Bootstrap.
    pub fn may_bootstrap(&mut self,server:&mut Server,pid:u32,conn:ConnId)->bool {
        self.poll(server,false);
        !self.canceled && self.report.is_some()
            && self.child.as_ref().is_some_and(|c|c.pid==pid && c.conn==conn && !c.registered)
            && server.connection(conn).is_some()
    }

    /// ClientState has already been inserted into the real desktop collection
    /// and the original exact 8-byte GUI-v1 Bootstrap was successfully sent.
    pub fn registered(&mut self, server:&mut Server, pid:u32, conn:ConnId) -> bool {
        let Some(child)=self.child.as_mut().filter(|c| c.pid==pid && c.conn==conn) else {
            self.fail(server,sys::EIO);
            return false;
        };
        child.registered=true;
        if self.send(wire::Frame::new(wire::BOOTSTRAPPED,pid,0,0,wire::VERIFIED)) {
            sys::println(&format!("[WING-DWM-LEASE] bootstrap pid={pid} conn={conn} bytes=8"));
            true
        } else {
            self.terminate(server);
            false
        }
    }

    pub fn reaped(&mut self,pid:u32,status:&WaitStatus,resources_closed:bool) {
        if self.child.as_ref().is_none_or(|c| c.pid!=pid) { return; }
        // Already consumed by actual wait: forget the PID even if the
        // resource/report assertion fails. Never signal that stale number.
        self.child=None;
        self.canceled=true;
        if resources_closed {
            let sent=self.send(wire::Frame::new(wire::REAPED,pid,status.kind,status.code,wire::VERIFIED));
            sys::println(&format!("[WING-DWM-LEASE] reaped pid={pid} kind={} code={} report={}",status.kind,status.code,sent as u8));
        } else {
            sys::println("[WING-DWM-LEASE] actual child reaped but resources unconfirmed");
        }
        let _=close(&mut self.report);
    }

    /// Desktop final shutdown: do not let the stock raw wait loop consume
    /// this selected child's status. Retire only our real direct child and
    /// release its exact resources before acknowledging actual reap.
    pub fn shutdown(&mut self,server:&mut Server,clients:&mut Vec<ClientState>,transfers:&mut transfer_runtime::Runtime) {
        if self.child.is_none() && !self.consumed {
            self.fail(server,sys::EPIPE);
        }
        self.terminate(server);
        let mut waits=0usize;
        while let Some(child)=self.child.as_ref() {
            let (pid,conn)=(child.pid,child.conn);
            if let Some(status)=exited(pid) {
                server.disconnect_peer(conn);
                transfers.disconnected(pid);
                clients.retain(|c| c.conn!=conn);
                self.reaped(pid,&status,server.connection(conn).is_none()
                    && !clients.iter().any(|c|c.pid==pid));
                break;
            }
            self.terminate(server);
            waits+=1;
            if waits%1500==0 {
                // No fake cleanup or fallback to raw wait on expiry.
                self.fail(server,sys::EAGAIN);
                sys::println("[WING-DWM-LEASE] shutdown reap still unconfirmed; retaining owner");
            }
            sys::sleep_ms(10);
        }
    }
}
