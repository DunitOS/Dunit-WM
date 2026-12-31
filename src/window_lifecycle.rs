//! Client reaping, surface reconciliation and window creation.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Environment<'a> {
    pub apps: &'a Applications,
    pub policy: &'a settings::policy::PolicyConfig,
    pub layout: &'a Layout,
    pub skin: &'a dunit_style::shell::Visuals,
    pub insets: &'a Insets,
    pub screen: (usize, usize),
    pub now: u64,
}

pub(super) fn reap(
    server: &mut Server,
    clients: &mut Vec<ClientState>,
    mut wins: &mut Vec<Win>,
    mut z: &mut Vec<usize>,
    mut drag: &mut Option<Capture>,
    mut pressed_win: &mut Option<usize>,
    mut input_focus: &mut Option<usize>,
    switcher: &mut Switcher,
    transfers: &mut transfer_runtime::Runtime,
    apps: &Applications,
    #[cfg(feature = "private-viewer-fixture")] mut lease: Option<&mut private_viewer::Lease>,
    #[cfg(feature = "private-wing-dwm-cohort-fixture")] mut wing_lease: Option<&mut private_wing_dwm::Lease>,
) {
    // Reap exited clients and release their protocol resources before creating more windows.
    {
        let mut ci = 0;
        while ci < clients.len() {
            let pid = clients[ci].pid;
            if !clients[ci].primary { ci += 1; continue; }
            if !clients[ci].ready {
                // A client may fail before its first surface. Observe exit
                // without consuming a merely prepared/not-yet-run child.
                use libdunit::wait_set::{self, Event, Interest, EXITED};
                let mut event = [Event::default()];
                if wait_set::wait(&[Interest::process(pid, 0)], &mut event, 0) != Ok(1)
                    || event[0].events & EXITED == 0
                {
                    ci += 1;
                    continue;
                }
            }
            let mut st = libdunit::WaitStatus::empty();
            if libdunit::wait(pid, &mut st) != pid as isize {
                ci += 1; // still running (or not reapable yet)
                continue;
            }
            server.disconnect_peer(clients[ci].conn);
            if let Some(app) = apps.apps.get(clients[ci].app as usize) {
                libdunit::println(&alloc::format!(
                    "[GUI-EXIT] app={} kind={} code={}",
                    app.id,
                    st.kind,
                    st.code
                ));
            }
            transfers.disconnected(clients[ci].pid);
            let conn=clients[ci].conn;
            clients.retain(|c| c.conn!=conn);
            reap_windows_of(
                pid,
                &mut wins,
                &mut z,
                &mut drag,
                &mut pressed_win,
                &mut input_focus,
            );
            // The switcher's MRU snapshot holds `wins` indices; a mid-flight
            // reap would leave them stale, so drop any active overlay.
            switcher.cancel();
            libdunit::println(&alloc::format!(
                "gui_server: reaped client pid={} clients={} (spawn slot freed)",
                pid,
                clients.len(),
            ));
            #[cfg(feature = "private-viewer-fixture")]
            if let Some(lease) = lease.as_deref_mut() {
                lease.reaped(pid, &st);
            }
            #[cfg(feature = "private-wing-dwm-cohort-fixture")]
            if let Some(lease)=wing_lease.as_deref_mut() {
                let closed=server.connection(conn).is_none() && !clients.iter().any(|c|c.pid==pid)
                    && !wins.iter().any(|w|w.pid==pid);
                lease.reaped(pid,&st,closed);
            }
        }
    }
}

/// Reconcile the native shell's live mapped windows after the IPC pump and
/// before reload, layout, focus, hit tests or painting. Park the Win itself so
/// SDK surface recreation retains its position, stacking and window policy;
/// never confuse a user-closed window with a temporarily suspended one.
pub(super) fn reconcile_surfaces(
    clients: &mut Vec<ClientState>,
    wins: &mut Vec<Win>,
    z: &mut Vec<usize>,
    drag: &mut Option<Capture>,
    pressed_win: &mut Option<usize>,
    input_focus: &mut Option<usize>,
    switcher: &mut Switcher,
    keyboard: &mut crate::input_lifecycle::Lifecycle<WindowTarget>,
    pointer_modes: &mut crate::pointer_runtime::Runtime,
    effects: &mut crate::window_effects::Effects,
    session: &mut Session,
    apps: &Applications,
    now: u64,
) -> bool {
    let mut reset_motion = false;
    for ci in 0..clients.len() {
        let pid = clients[ci].pid;
        let window = wins.iter().position(|w| Some(w.id) == clients[ci].window_id);
        if core::mem::take(&mut clients[ci].surface_lost) {
            if let Some(wi) = window {
                if wins[wi].alive {
                    clients[ci].surface_suspended = true;
                    wins[wi].alive = false;
                    wins[wi].surface = None;
                    wins[wi].buf_ptr = core::ptr::null();
                    wins[wi].buf_size = 0;
                    wins[wi].motion = None;
                    effects.surface_lost(wins[wi].shell_id());
                    switcher.cancel();
                }
            }
            // Cancel even an unmap+remap within one pump. A held press/key
            // cannot be inherited by a new surface merely because PID is same.
            let owned_mode = pointer_modes.surface_lost(clients, pid);
            if let Some(wi) = window {
                if let Some(capture) = Capture::cancel_for_surface(drag, wi) {
                    // A client may retire its surface while recovering from a
                    // WM-owned resize. The Win retains that chosen geometry,
                    // but the cancelled capture cannot later see button-up.
                    // Save the retained rect without inheriting any input
                    // ownership across the old/new surface boundary.
                    if matches!(capture, Capture::Resize { .. }) {
                        session_remember(session, apps, &wins[wi]);
                        session.persist();
                        libdunit::println("gui_server: WM resize capture retired with surface");
                    }
                    reset_motion = true;
                }
                let had_pointer = *pressed_win == Some(wi) || *input_focus == Some(wi);
                if had_pointer && !owned_mode {
                    send_retired_input(&clients[ci], IN_LEAVE, 0, 0, 0);
                }
                if *pressed_win == Some(wi) { *pressed_win = None; }
                if *input_focus == Some(wi) { *input_focus = None; }
                reset_motion |= had_pointer || owned_mode;
            }
            if keyboard.current().is_some_and(|target| Some(target.id) == clients[ci].window_id) {
                keyboard.focus(None);
                send_retired_input(&clients[ci], IN_FOCUS_OUT, 0, 0, 0);
            }
        }
        if clients[ci].surface_suspended && clients[ci].ready && !clients[ci].buf_ptr.is_null() {
            if let Some(wi) = window {
                wins[wi].surface = clients[ci].surface_key();
                wins[wi].alive = true;
                // Give a fresh native view its own Lua/animation generation.
                wins[wi].born = now.max(wins[wi].born.saturating_add(1));
                clients[ci].surface_suspended = false;
            }
        }
    }
    // A destroyed multi surface is not a parked legacy slot. Retire only
    // its window and references; the owning transport remains alive.
    for row in clients.iter_mut().filter(|row|row.destroyed) {
        if let Some(id)=row.window_id.take() {
            crate::desktop_navigation::reap_window_id(id,wins,z,drag,pressed_win,input_focus);
            effects.surface_lost(id.get());
            switcher.cancel();
        }
        row.win_created=false;
        row.surface_suspended=false;
        row.ready=false;
        row.presented=false;
        row.placement=None;
        if row.primary { row.destroyed=false; }
        reset_motion=true;
    }
    clients.retain(|row|!row.destroyed);
    reset_motion
}

impl Environment<'_> {
    pub(super) fn create_session(
        &self,
        server: &mut Server,
        clients: &mut Vec<ClientState>,
        wins: &mut Vec<Win>,
        z: &mut Vec<usize>,
        session: &Session,
        scripts_enabled: bool,
    ) {
        let Environment {
            apps,
            policy,
            layout: ly,
            skin,
            insets: ins,
            screen: (bw, bh),
            now,
        } = *self;
        let animation_epoch = now;
        let mut offset = 0i32;
        for i in 0..clients.len() {
            // Win indices/ownership are local to this display session. A
            // client can legally destroy/recreate its surface during resize
            // recovery; never carry its old window-created bit across modes.
            clients[i].win_created = false;
            clients[i].surface_lost = false;
            clients[i].surface_suspended = false;
            if !(clients[i].presented || clients[i].ready) || clients[i].buf_ptr.is_null() {
                clients[i].presented = false;
                continue;
            }
            if let Some(rel)=clients[i].relation.and_then(|r|crate::related_surface::Relation::new(clients[i].conn,r)) {
                if let Some(parent)=wins.iter().find(|w|w.alive && w.surface==Some(rel.parent)) {
                    let origin=(parent.cx.saturating_add(rel.x),parent.cy.saturating_add(rel.y));
                    let ws=parent.ws;
                    let Some(id)=clients[i].window_identity() else {continue;};
                    let wi=wins.len();
                    wins.push(Win::from_client(&clients[i],id,origin,ly,now,ws));
                    clients[i].win_created=true;
                    clients[i].placement=None;
                    // During session recreation it was already presented;
                    // otherwise complete_desktop_frames supplies acknowledgment.
                    z.push(wi);
                }
                continue;
            }
            let sw = clients[i].surf_w as i32;
            let sh = clients[i].surf_h as i32;
            let mut cx = clients[i].slot_x as i32 + offset;
            let mut cy = clients[i].slot_y as i32 + ly.title_h + ly.border + offset;
            // Keep decorations outside the reserved shell strips.
            if cy - ly.title_h < ins.top + ly.border {
                cy = ins.top + ly.title_h + ly.border;
            }
            if cx < ins.left + ly.border {
                cx = ins.left + ly.border;
            }
            if cx + sw + ins.right + ly.border > bw as i32 {
                cx = (bw as i32 - ins.right - sw - ly.border).max(ins.left + ly.border);
            }
            if cy + sh + ins.bottom + ly.border > bh as i32 {
                cy =
                    (bh as i32 - ins.bottom - sh - ly.border).max(ins.top + ly.title_h + ly.border);
            }
            // Restore position here; the full geometry request follows window creation.
            if let Some(g) = (clients[i].features&gui_protocol_v1::wire::FEATURE_MULTI_SURFACE_V1==0).then(||session_lookup(&session,&apps,clients[i].app)).flatten() {
                cx =
                    g.x.max(ins.left + ly.border)
                        .min((bw as i32 - ins.right - sw - ly.border).max(ins.left + ly.border));
                cy = g.y.max(ins.top + ly.title_h + ly.border).min(
                    (bh as i32 - ins.bottom - sh - ly.border).max(ins.top + ly.title_h + ly.border),
                );
            }
            let Some(id) = clients[i].window_identity() else { continue; };
            z.push(wins.len());
            wins.push(Win::from_client(
                &clients[i], id,
                (cx, cy),
                &ly,
                animation_epoch,
                0,
            ));
            if clients[i].placement.is_none() {
                if let Some(geometry) = (clients[i].features&gui_protocol_v1::wire::FEATURE_MULTI_SURFACE_V1==0).then(||session_lookup(&session,&apps,clients[i].app)).flatten() {
                    let win = wins.last_mut().unwrap();
                    let minimum = window_minimum(win, &skin, &policy, &apps);
                    restore_floating_geometry(
                        server,
                        clients,
                        win,
                        (geometry.x, geometry.y, geometry.w, geometry.h),
                        (bw, bh),
                        &ly,
                        &ins,
                        minimum,
                    );
                    if geometry.maximized {
                        set_window_state(
                            server,
                            clients,
                            win,
                            WinState::Maximized,
                            bw,
                            bh,
                            &ly,
                            &ins,
                        );
                    }
                }
            }
            if let Some(placement) = clients[i].placement.take() {
                self.restore_placement(server, clients, wins.last_mut().unwrap(),
                                       placement, scripts_enabled);
            }
            clients[i].ready = true;
            clients[i].win_created = true;
            if let Some(app) = apps.apps.get(clients[i].app as usize) {
                libdunit::println(&alloc::format!("[GUI-PRESENT] app={}", app.id));
            }
            offset += skin.placement_startup_step;
        }
    }

    /// Consume the same saved policy regardless of whether a client has a
    /// committed image at session creation or maps in a later frame.
    fn restore_placement(
        &self,
        server: &mut Server,
        clients: &mut [ClientState],
        win: &mut Win,
        p: Placement,
        scripts_enabled: bool,
    ) {
        let Environment { apps, policy, layout: ly, skin, insets: ins,
                          screen: (bw, bh), .. } = *self;
        let minimum = window_minimum(win, skin, policy, apps);
        restore_floating_geometry(server, clients, win,
            (p.cx, p.cy, p.size.0, p.size.1), (bw, bh), ly, ins, minimum);
        win.state = p.state;
        win.restore = p.restore;
        win.lua_floating = p.lua_floating;
        win.st_step = p.st_step;
        win.st_deadline = None;
        win.minimized = p.minimized;
        win.ws = p.ws.min(apps.workspaces.saturating_sub(1));
        if !scripts_enabled && win.state == WinState::Tiled {
            set_window_state(server, clients, win, WinState::Floating, bw, bh, ly, ins);
        } else if win.state == WinState::Maximized {
            // Refresh maximized geometry for the new display, retaining the
            // original floating restore snapshot.
            set_window_state(server, clients, win, WinState::Maximized, bw, bh, ly, ins);
        }
    }

    pub(super) fn update(
        &self,
        server: &mut Server,
        clients: &mut Vec<ClientState>,
        wins: &mut Vec<Win>,
        z: &mut Vec<usize>,
        mut session: &mut Session,
        scripts_enabled: bool,
    ) {
        let Environment {
            apps,
            policy,
            layout: ly,
            skin,
            insets: ins,
            screen: (bw, bh),
            now,
        } = *self;
        let animation_now = now;
        // Mirror client backing and acknowledged dimensions; retain outstanding resize intent.
        for c in clients.iter_mut() {
            refresh_client(server, c);
        }
        for w in wins.iter_mut() {
            if !w.alive {
                continue;
            }
            if let Some(c) = clients.iter().find(|c| c.owns_window(w)) {
                w.title = c.title.clone();
                w.buf_ptr = c.buf_ptr;
                w.buf_size = c.buf_size;
                w.surface_w = c.surf_w as i32;
                w.surface_h = c.surf_h as i32;
                if w.desired_size == Some((w.surface_w, w.surface_h)) {
                    w.desired_size = None;
                }
                if let Some((width, height)) = w.desired_size {
                    w.sw = width;
                    w.sh = height;
                } else {
                    w.sw = w.surface_w;
                    w.sh = w.surface_h;
                }
                w.format = c.format;
                w.buf_seq = c.buf_seq;
            } else {
                w.buf_ptr = core::ptr::null();
                w.buf_size = 0;
            }
        }

        for i in 0..clients.len() {
            if !clients[i].ready || clients[i].win_created || clients[i].buf_ptr.is_null() {
                continue;
            }
            if let Some(rel)=clients[i].relation.and_then(|r|crate::related_surface::Relation::new(clients[i].conn,r)) {
                if let Some(parent)=wins.iter().find(|w|w.alive && w.surface==Some(rel.parent)) {
                    let origin=(parent.cx.saturating_add(rel.x),parent.cy.saturating_add(rel.y));
                    let ws=parent.ws;
                    let Some(id)=clients[i].window_identity() else {continue;};
                    let wi=wins.len();
                    wins.push(Win::from_client(&clients[i],id,origin,ly,now,ws));
                    clients[i].win_created=true;
                    clients[i].placement=None;
                    // During session recreation it was already presented;
                    // otherwise complete_desktop_frames supplies acknowledgment.
                    z.push(wi);
                }
                continue;
            }
            let sw = clients[i].surf_w as i32;
            let sh = clients[i].surf_h as i32;
            let step = (wins.len() as i32 % skin.placement_columns) * skin.placement_step;
            let mut cx = skin.placement_origin_x + step + ly.border;
            let mut cy = ins.top + ly.title_h + ly.border + step;
            if cx < ins.left + ly.border {
                cx = ins.left + ly.border;
            }
            if cx + sw + ins.right + ly.border > bw as i32 {
                cx = (bw as i32 - ins.right - sw - ly.border).max(ins.left + ly.border);
            }
            if cy + sh + ins.bottom + ly.border > bh as i32 {
                cy =
                    (bh as i32 - ins.bottom - sh - ly.border).max(ins.top + ly.title_h + ly.border);
            }
            // Restore runtime windows through the same geometry path as startup windows.
            let placement = clients[i].placement.take();
            let remembered = if placement.is_some() || clients[i].features&gui_protocol_v1::wire::FEATURE_MULTI_SURFACE_V1!=0 {
                None
            } else {
                session_lookup(&session, &apps, clients[i].app)
            };
            if let Some(g) = remembered {
                cx =
                    g.x.max(ins.left + ly.border)
                        .min((bw as i32 - ins.right - sw - ly.border).max(ins.left + ly.border));
                cy = g.y.max(ins.top + ly.title_h + ly.border).min(
                    (bh as i32 - ins.bottom - sh - ly.border).max(ins.top + ly.title_h + ly.border),
                );
            }
            let Some(id) = clients[i].window_identity() else { continue; };
            let wi = wins.len();
            wins.push(Win::from_client(
                &clients[i], id,
                (cx, cy),
                &ly,
                animation_now,
                clients[i].ws,
            ));
            clients[i].win_created = true;
            if let Some(app) = apps.apps.get(clients[i].app as usize) {
                libdunit::println(&alloc::format!("[GUI-PRESENT] app={}", app.id));
            }
            z.push(wi);
            if let Some(placement) = placement {
                self.restore_placement(server, clients, &mut wins[wi], placement, scripts_enabled);
            } else if let Some(geometry) = remembered {
                let minimum = window_minimum(&wins[wi], &skin, &policy, &apps);
                restore_floating_geometry(
                    server,
                    clients,
                    &mut wins[wi],
                    (geometry.x, geometry.y, geometry.w, geometry.h),
                    (bw, bh),
                    &ly,
                    &ins,
                    minimum,
                );
            }
            // Persist the new window after applying its remembered state.
            if remembered.map_or(false, |g| g.maximized) {
                set_window_state(
                    server,
                    clients,
                    &mut wins[wi],
                    WinState::Maximized,
                    bw,
                    bh,
                    &ly,
                    &ins,
                );
            }
            session_remember(&mut session, &apps, &wins[wi]);
            session.persist();
        }
    }
}
