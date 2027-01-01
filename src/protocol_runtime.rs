//! Existing gui-v1 client transport, shared-buffer lifecycle and protocol checks.
use super::*;
pub(super) fn opcode_of(p: &[u8]) -> Option<Opcode> {
    Opcode::from_u16(u16::from_le_bytes([p[8], p[9]]))
}

/// Read a little-endian u32 at `off`.
pub(super) fn u32_at(p: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([p[off], p[off + 1], p[off + 2], p[off + 3]])
}

/// Read a little-endian u64 at `off`.
pub(super) fn u64_at(p: &[u8], off: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&p[off..off + 8]);
    u64::from_le_bytes(a)
}

/// Find the first packet with `op` in a batch of outbound packets.
pub(super) fn find<'a>(batch: &'a [Vec<u8>], op: Opcode) -> Option<&'a Vec<u8>> {
    batch.iter().find(|p| opcode_of(p) == Some(op))
}

/// Drive one client's full map-and-present lifecycle through the reference
/// server with real wire packets, backing the surface with a real kernel
/// shared buffer, then composite the committed pixels to the framebuffer.
pub(super) fn run_compositor_cycle(server: &mut Server, conn: gui_protocol_v1::server::ConnId) -> bool {
    const SURFACE: u64 = 1; // client-chosen surface object id
    const BUFFER: u64 = 2; // client-chosen buffer object id
    const W: u32 = 64;
    const H: u32 = 64;
    const FMT_XRGB8888: u32 = 1;
    let bytes = (W * H * 4) as usize;

    // Back the buffer with a real zero-copy kernel shared buffer and paint a
    // recognizable gradient into the mapped frames (XRGB8888, little-endian).
    let buf = libdunit::handle_create_shared(bytes);
    if buf <= 0 {
        return false;
    }
    let buf = buf as u32;
    let mapped = libdunit::handle_map(buf, 0, bytes);
    if mapped <= 0 {
        libdunit::handle_close(buf);
        return false;
    }
    let pixels = mapped as usize as *mut u8;
    unsafe {
        for y in 0..H as usize {
            for x in 0..W as usize {
                let off = (y * W as usize + x) * 4;
                core::ptr::write_volatile(pixels.add(off), (x * 4) as u8); // B
                core::ptr::write_volatile(pixels.add(off + 1), (y * 4) as u8); // G
                core::ptr::write_volatile(pixels.add(off + 2), 0x80); // R
                core::ptr::write_volatile(pixels.add(off + 3), 0xff); // X
            }
        }
    }

    let ok = drive_protocol(server, conn, bytes, W, H, FMT_XRGB8888, SURFACE, BUFFER, pixels);
    libdunit::shared_buffer::release(buf, mapped as usize, bytes);
    ok
}

/// Feed one client's request stream through the reference server as real wire
/// packets and, on the committed frame, blit the shared buffer to the display.
/// Returns true iff every stage produced the expected reply and the framebuffer
/// present succeeded.
#[allow(clippy::too_many_arguments)]
pub(super) fn drive_protocol(
    server: &mut Server,
    conn: gui_protocol_v1::server::ConnId,
    bytes: usize,
    w: u32,
    h: u32,
    fmt: u32,
    surface: u64,
    buffer: u64,
    pixels: *const u8,
) -> bool {
    use gui_protocol_v1::wire::FEATURE_ARGB8888;

    // 1) HELLO -> WELCOME (completes connection negotiation).
    let hello = Request::Hello {
        min_minor: 0,
        max_minor: 0,
        offered_features: FEATURE_ARGB8888,
        required_features: 0,
    }
    .encode(0, 1);
    if find(&server.deliver(conn, &hello, None), Opcode::Welcome).is_none() {
        return false;
    }

    // 2) CREATE_SURFACE -> RESULT + CONFIGURE; the configure token is the
    //    CONFIGURE packet's header serial (offset 24).
    let create =
        Request::CreateSurface { role: 1, width: w, height: h, format: fmt }.encode(surface, 2);
    let out = server.deliver(conn, &create, None);
    let token = match find(&out, Opcode::Configure) {
        Some(cfg) => u64_at(cfg, 24),
        None => return false,
    };

    // 3) ACK_CONFIGURE -> RESULT.
    let ack = Request::AckConfigure { configure: token }.encode(surface, 3);
    if find(&server.deliver(conn, &ack, None), Opcode::Result).is_none() {
        return false;
    }

    // 4) IMPORT_BUFFER — cap carries the backing size in bytes -> RESULT.
    let import = Request::ImportBuffer {
        width: w,
        height: h,
        stride: w * 4,
        format: fmt,
        offset: 0,
    }
    .encode(buffer, 4);
    if find(&server.deliver(conn, &import, Some(bytes as u64)), Opcode::Result).is_none() {
        return false;
    }

    // 5) ATTACH_BUFFER (no damage) -> RESULT.
    let attach = Request::AttachBuffer { buffer, damage: Vec::new() }.encode(surface, 5);
    if find(&server.deliver(conn, &attach, None), Opcode::Result).is_none() {
        return false;
    }

    // 6) COMMIT with a frame callback -> RESULT; the surface is now mapped.
    let commit = Request::Commit { configure: token, frame_callback: 1 }.encode(surface, 6);
    if find(&server.deliver(conn, &commit, None), Opcode::Result).is_none() {
        return false;
    }

    // 7) Composition tick fires the mapped surface's frame callback:
    //    FRAME_DONE with status 0 (PRESENTED, offset 48) addressed to conn.
    let presented = server.composite().iter().any(|(c, p)| {
        *c == conn && opcode_of(p) == Some(Opcode::FrameDone) && u32_at(p, 48) == 0
    });
    if !presented {
        return false;
    }

    // 8) Blit the committed surface's pixels to the framebuffer at the
    //    compositor's chosen placement. Gated by the kernel on display master.
    let data = unsafe { core::slice::from_raw_parts(pixels, bytes) };
    if libdunit::fb_present(data, w, h, 100, 100) != 0 {
        return false;
    }

    // 8.5) Damaged second frame: commit a new buffer that differs only in a
    //      small rectangle and re-present ONLY that damaged region. Proves the
    //      compositor honors client-declared damage instead of repainting the
    //      whole surface every frame.
    if !present_damaged_frame(server, conn, surface, token, w, h, fmt) {
        return false;
    }

    // 8.75) Server-initiated resize (spec §9 reconfigure): the compositor pushes
    //       a fresh CONFIGURE at new geometry; the client must ACK the new token,
    //       re-import a buffer of the new size with a FRESH object id, and commit.
    //       This is the exact mechanism interactive maximize/fullscreen drives —
    //       synthesized in-process so the whole round trip is serially verifiable.
    if !drive_reconfigure(server, conn, surface, fmt) {
        return false;
    }

    // 9) Focus/input routing: the compositor owns the input master and fans
    //    events out to clients through the protocol's single-seat router. Give
    //    the mapped surface pointer + keyboard focus, then inject a pointer
    //    motion/button and a key press; the router must emit the corresponding
    //    client-bound events (ENTER on focus change, then BUTTON/KEY). This is
    //    the path real keyboard/mouse input from the input master will drive.
    let target = Some((conn, surface));
    let entered_ptr = server
        .set_pointer_focus(target, 10, 10)
        .iter()
        .any(|(c, p)| *c == conn && opcode_of(p) == Some(Opcode::PointerEnter));
    let _ = server.pointer_motion(12, 14);
    let got_button = server
        .pointer_button(0, true)
        .iter()
        .any(|(c, p)| *c == conn && opcode_of(p) == Some(Opcode::PointerButton));
    let entered_kbd = server
        .set_keyboard_focus(target, 0)
        .iter()
        .any(|(c, p)| *c == conn && opcode_of(p) == Some(Opcode::KeyEnter));
    let got_key = server
        .key(0x04, true, 0, false)
        .iter()
        .any(|(c, p)| *c == conn && opcode_of(p) == Some(Opcode::Key));

    let routed = entered_ptr && got_button && entered_kbd && got_key;
    if routed {
        libdunit::println("gui_server: input routing OK");
    } else {
        libdunit::println("gui_server: FAIL input routing");
    }
    routed
}

/// Commit a second buffer to `surface` whose contents differ from the first
/// only inside a small rectangle, declaring that rectangle as damage, then
/// re-present ONLY the damaged sub-rect to the framebuffer. Returns true iff the
/// protocol lifecycle and the clipped present both succeed.
pub(super) fn present_damaged_frame(
    server: &mut Server,
    conn: gui_protocol_v1::server::ConnId,
    surface: u64,
    token: u64,
    w: u32,
    h: u32,
    fmt: u32,
) -> bool {

    const BUFFER2: u64 = 3;
    let bytes = (w * h * 4) as usize;
    // Damage rectangle within the surface (compositor-space offset added below).
    let (dx, dy, dw, dh) = (8u32, 8u32, 16u32, 16u32);

    let buf = libdunit::handle_create_shared(bytes);
    if buf <= 0 {
        return false;
    }
    let buf = buf as u32;
    let mapped = libdunit::handle_map(buf, 0, bytes);
    if mapped <= 0 {
        libdunit::handle_close(buf);
        return false;
    }
    let pixels = mapped as usize as *mut u8;
    // Fill: same gradient as frame 1 everywhere, except a solid-red damaged box.
    unsafe {
        for y in 0..h as usize {
            for x in 0..w as usize {
                let off = (y * w as usize + x) * 4;
                let in_damage = (x as u32) >= dx
                    && (x as u32) < dx + dw
                    && (y as u32) >= dy
                    && (y as u32) < dy + dh;
                if in_damage {
                    core::ptr::write_volatile(pixels.add(off), 0x00); // B
                    core::ptr::write_volatile(pixels.add(off + 1), 0x00); // G
                    core::ptr::write_volatile(pixels.add(off + 2), 0xff); // R
                    core::ptr::write_volatile(pixels.add(off + 3), 0xff); // X
                } else {
                    core::ptr::write_volatile(pixels.add(off), (x * 4) as u8);
                    core::ptr::write_volatile(pixels.add(off + 1), (y * 4) as u8);
                    core::ptr::write_volatile(pixels.add(off + 2), 0x80);
                    core::ptr::write_volatile(pixels.add(off + 3), 0xff);
                }
            }
        }
    }

    let ok = drive_damage(server, conn, surface, token, w, h, fmt, BUFFER2, dx, dy, dw, dh, pixels);
    libdunit::shared_buffer::release(buf, mapped as usize, bytes);
    ok
}

/// Protocol + present half of a damaged frame: import/attach(damage)/commit the
/// new buffer, complete the frame callback, then blit only the damaged rect.
#[allow(clippy::too_many_arguments)]
pub(super) fn drive_damage(
    server: &mut Server,
    conn: gui_protocol_v1::server::ConnId,
    surface: u64,
    token: u64,
    w: u32,
    h: u32,
    fmt: u32,
    buffer: u64,
    dx: u32,
    dy: u32,
    dw: u32,
    dh: u32,
    pixels: *const u8,
) -> bool {

    let bytes = (w * h * 4) as usize;

    // IMPORT_BUFFER (serial 7) -> RESULT.
    let import = Request::ImportBuffer { width: w, height: h, stride: w * 4, format: fmt, offset: 0 }
        .encode(buffer, 7);
    if find(&server.deliver(conn, &import, Some(bytes as u64)), Opcode::Result).is_none() {
        return false;
    }
    // ATTACH_BUFFER with a single damage rect (serial 8) -> RESULT.
    let damage = {
        let mut v = Vec::new();
        v.push(gui_protocol_v1::wire::Rect { x: dx as i32, y: dy as i32, w: dw, h: dh });
        v
    };
    let attach = Request::AttachBuffer { buffer, damage }.encode(surface, 8);
    if find(&server.deliver(conn, &attach, None), Opcode::Result).is_none() {
        return false;
    }
    // COMMIT (serial 9, reuse the still-valid configure token) -> RESULT (+ the
    // previous buffer's BUFFER_RELEASE, which we don't require here).
    let commit = Request::Commit { configure: token, frame_callback: 1 }.encode(surface, 9);
    if find(&server.deliver(conn, &commit, None), Opcode::Result).is_none() {
        return false;
    }
    // Frame callback fires for the still-mapped surface.
    let presented = server.composite().iter().any(|(c, p)| {
        *c == conn && opcode_of(p) == Some(Opcode::FrameDone) && u32_at(p, 48) == 0
    });
    if !presented {
        return false;
    }

    // Blit ONLY the damaged rect: pack its strided rows out of the surface
    // buffer, then present at the surface's screen origin (100,100) + rect.
    let mut region = Vec::with_capacity((dw * dh * 4) as usize);
    for row in 0..dh as usize {
        let src_y = dy as usize + row;
        let base = (src_y * w as usize + dx as usize) * 4;
        let len = dw as usize * 4;
        let src = unsafe { core::slice::from_raw_parts(pixels.add(base), len) };
        region.extend_from_slice(src);
    }
    let ok = libdunit::fb_present(&region, dw, dh, 100 + dx, 100 + dy) == 0;
    if ok {
        libdunit::println("gui_server: damage present OK");
    } else {
        libdunit::println("gui_server: FAIL damage present");
    }
    ok
}

/// Drive a server-initiated CONFIGURE (resize) round trip in-process: push a
/// fresh CONFIGURE at new geometry via `Server::reconfigure`, then play the
/// client half a resizing app must implement — ACK the new token, back a real
/// kernel buffer of the new size, IMPORT it with a FRESH object id, ATTACH,
/// COMMIT, and present. Proves the reconfigure mechanism end to end without a
/// second process. Returns true iff every stage produced the expected reply.
pub(super) fn drive_reconfigure(
    server: &mut Server,
    conn: gui_protocol_v1::server::ConnId,
    surface: u64,
    fmt: u32,
) -> bool {
    // Resize object id: strictly greater than every id seen so far (the damage
    // frame's BUFFER2 = 3 raised the watermark), so it passes the freshness gate.
    const RESIZE_BUFFER: u64 = 4;
    const W2: u32 = 96;
    const H2: u32 = 48;
    const STATE_ACTIVATED: u32 = 1;
    let bytes = (W2 * H2 * 4) as usize;

    // Push CONFIGURE(W2, H2); its header serial (offset 24) is the new token the
    // client must ACK before its next COMMIT is accepted. `reconfigure` returns
    // conn-tagged packets (like `composite`), so pick ours out of the batch.
    let out = server.reconfigure(conn, surface, W2, H2, 1, STATE_ACTIVATED);
    let token = match out
        .iter()
        .find(|(c, p)| *c == conn && opcode_of(p) == Some(Opcode::Configure))
    {
        Some((_, cfg)) => u64_at(cfg, 24),
        None => return false,
    };

    // ACK the new configure token -> RESULT.
    let ack = Request::AckConfigure { configure: token }.encode(surface, 10);
    if find(&server.deliver(conn, &ack, None), Opcode::Result).is_none() {
        return false;
    }
    libdunit::println("gui_server: reconfigure w=96 h=48 acked");

    // Back the resized surface with a real kernel shared buffer and paint it.
    let buf = libdunit::handle_create_shared(bytes);
    if buf <= 0 {
        return false;
    }
    let buf = buf as u32;
    let mapped = libdunit::handle_map(buf, 0, bytes);
    if mapped <= 0 {
        libdunit::handle_close(buf);
        return false;
    }
    let pixels = mapped as usize as *mut u8;
    unsafe {
        for y in 0..H2 as usize {
            for x in 0..W2 as usize {
                let off = (y * W2 as usize + x) * 4;
                core::ptr::write_volatile(pixels.add(off), (x * 2) as u8); // B
                core::ptr::write_volatile(pixels.add(off + 1), (y * 4) as u8); // G
                core::ptr::write_volatile(pixels.add(off + 2), 0x40); // R
                core::ptr::write_volatile(pixels.add(off + 3), 0xff); // X
            }
        }
    }

    // IMPORT (fresh id) / ATTACH / COMMIT (new token) -> RESULT each.
    let import = Request::ImportBuffer { width: W2, height: H2, stride: W2 * 4, format: fmt, offset: 0 }
        .encode(RESIZE_BUFFER, 11);
    let imported = find(&server.deliver(conn, &import, Some(bytes as u64)), Opcode::Result).is_some();
    let attach = Request::AttachBuffer { buffer: RESIZE_BUFFER, damage: Vec::new() }.encode(surface, 12);
    let attached = imported && find(&server.deliver(conn, &attach, None), Opcode::Result).is_some();
    let commit = Request::Commit { configure: token, frame_callback: 1 }.encode(surface, 13);
    let committed = attached && find(&server.deliver(conn, &commit, None), Opcode::Result).is_some();
    let presented = committed
        && server.composite().iter().any(|(c, p)| {
            *c == conn && opcode_of(p) == Some(Opcode::FrameDone) && u32_at(p, 48) == 0
        });

    let data = unsafe { core::slice::from_raw_parts(pixels, bytes) };
    let ok = presented && libdunit::fb_present(data, W2, H2, 100, 100) == 0;
    libdunit::shared_buffer::release(buf, mapped as usize, bytes);
    if ok {
        libdunit::println("gui_server: client resized to 96x48 OK");
    } else {
        libdunit::println("gui_server: FAIL client resize");
    }
    ok
}

pub(super) use gui_protocol_v1::control::{IN_MOVE, IN_DOWN, IN_UP, IN_LEAVE, IN_KEY, IN_KEY_UP, IN_FOCUS_IN, IN_FOCUS_OUT, IN_SCROLL, IN_QUIT};

/// Pack the immutable device snapshot; feature projection below strips modifiers
/// for legacy clients. Keyboard-drain order must never supply pointer modifiers.
pub(super) fn send_pointer(clients: &mut [ClientState], pid: u32, kind: u8,
    x: i32, y: i32, button: u8, modifiers: u8) {
    let value = gui_protocol_v1::control::pointer_value(button, modifiers)
        .expect("validated pointer modifier snapshot");
    send_input(clients, pid, kind, x, y, value);
}

/// Route only ordinary protocol events to their authenticated peer.
/// No silently dropped ordinary multi events: if the IPC queue cannot
/// accept an entire packet, retire the transport before advancing it further.
pub(super) fn transmit_packet(server:&mut Server,conn:gui_protocol_v1::server::ConnId,pid:u32,
    multi:bool,packet:&[u8])->bool {
    let ok=libdunit::ipc_send(pid,packet)==packet.len() as isize;
    if !ok && multi {server.disconnect_peer(conn);}
    ok
}
pub(super) fn route_events(server:&mut Server,clients: &[ClientState], packets: Vec<(gui_protocol_v1::server::ConnId,Vec<u8>)>) {
    for (conn,packet) in packets {
        if let Some(peer)=clients.iter().find(|c|c.conn==conn && c.primary) {
            if peer.multi() && server.negotiated_features(conn).is_none(){continue;}
            transmit_packet(server,conn,peer.pid,peer.multi(),&packet);
        }
    }
}
fn emit_events(server:&mut Server, clients:&[ClientState],
    make:impl FnOnce(&mut Server)->Vec<(gui_protocol_v1::server::ConnId,Vec<u8>)>) {
    let packets=make(server);
    route_events(server,clients,packets);
}

pub(super) fn send_window_pointer(server:&mut Server, clients:&mut [ClientState], win:&Win,
    kind:u8,x:i32,y:i32,button:u8,modifiers:u8) {
    let Some(c)=clients.iter().find(|c|c.window_id==Some(win.id) && c.surface_key()==win.surface) else {return;};
    if !c.multi() {send_pointer(clients,win.pid,kind,x,y,button,modifiers);return;}
    if !c.presented || !c.owns_window(win) {return;}
    let target=(c.conn,c.surface);
    let point=(x.saturating_mul(256),y.saturating_mul(256));
    if kind==IN_LEAVE {
        emit_events(server,clients,|s|s.set_pointer_focus(None,0,0));return;
    }
    emit_events(server,clients,|s|s.set_pointer_focus(Some(target),point.0,point.1));
    match kind {
        IN_MOVE=>emit_events(server,clients,|s|s.pointer_motion(point.0,point.1)),
        IN_DOWN|IN_UP=>{
            // The legacy button convention is 0=left and 1=right.
            emit_events(server,clients,|s|s.pointer_motion(point.0,point.1));
            emit_events(server,clients,|s|s.pointer_button(u32::from(button)+1,kind==IN_DOWN));
        },
        _=>{},
    }
}

/// Legacy scroll keeps its historical focused-window behavior. Multi-surface
/// scroll is delivered to the real pointer hit or the model's active grab.
pub(super) fn send_window_scroll(server:&mut Server,clients:&mut [ClientState],
    focused:Option<&Win>,hit:Option<(&Win,(i32,i32))>,delta:i32,modifiers:u8) {
    if let Some((win,(x,y)))=hit {
        if let Some(c)=clients.iter().find(|c|c.multi() && c.presented && c.owns_window(win)) {
            emit_events(server,clients,|s|s.set_pointer_focus(Some((c.conn,c.surface)),x.saturating_mul(256),y.saturating_mul(256)));
            emit_events(server,clients,|s|s.pointer_axis(0,delta.saturating_mul(256)));
            return;
        }
    }
    if let Some(win)=focused {
        if clients.iter().any(|c| !c.multi() && c.owns_window(win)) {
            send_pointer(clients,win.pid,IN_SCROLL,delta,0,0,modifiers);
        }
    }
}

/// PC set-1 physical keys converted to the protocol's USB HID usages.
/// The kernel's existing event lacks an independent extended-key identity;
/// ambiguous keypad/extended codes are projected to its navigation meanings.
fn usb_usage(sc:u8)->Option<u32> {
    let usage=match sc {
        0x01=>0x29, 0x02..=0x0a=>u32::from(sc)+0x1c, 0x0b=>0x27,
        0x0c=>0x2d,0x0d=>0x2e,0x0e=>0x2a,0x0f=>0x2b,
        0x10=>0x14,0x11=>0x1a,0x12=>0x08,0x13=>0x15,0x14=>0x17,0x15=>0x1c,
        0x16=>0x18,0x17=>0x0c,0x18=>0x12,0x19=>0x13,0x1a=>0x2f,0x1b=>0x30,
        0x1c=>0x28,0x1d=>0xe0,0x1e=>0x04,0x1f=>0x16,0x20=>0x07,0x21=>0x09,
        0x22=>0x0a,0x23=>0x0b,0x24=>0x0d,0x25=>0x0e,0x26=>0x0f,
        0x27=>0x33,0x28=>0x34,0x29=>0x35,0x2a=>0xe1,0x2b=>0x31,
        0x2c=>0x1d,0x2d=>0x1b,0x2e=>0x06,0x2f=>0x19,0x30=>0x05,0x31=>0x11,
        0x32=>0x10,0x33=>0x36,0x34=>0x37,0x35=>0x38,0x36=>0xe5,0x38=>0xe2,
        0x39=>0x2c,0x3a=>0x39,0x3b..=0x44=>u32::from(sc)-1,
        0x45=>0x53,0x46=>0x47,0x47=>0x4a,0x48=>0x52,0x49=>0x4b,
        0x4b=>0x50,0x4d=>0x4f,0x4f=>0x4d,0x50=>0x51,0x51=>0x4e,
        0x52=>0x49,0x53=>0x4c,0x57=>0x44,0x58=>0x45,0x5b=>0xe3,0x5c=>0xe7,
        _=>return None,
    };
    Some(usage)
}

/// Terminal input for an invalidated surface generation must not wait for
/// another presentation: the peer may never map again. Use the same feature
/// projection as normal native input and its existing wire representation.
pub(super) fn send_retired_input(client: &ClientState, kind: u8, x: i32, y: i32, value: u32) {
    if client.multi() {return;} // the protocol model emitted the scoped leave
    let input = gui_protocol_v1::control::Input { kind, x, y, value };
    if let Some(input) = input.for_features(client.features) {
        libdunit::ipc_send(client.pid, &input.encode());
    }
}

/// Resolve an alive shell window and the exact authenticated protocol object
/// before translating to the legacy single-surface PID sideband transport.
pub(super) fn legacy_target_pid(clients: &[ClientState], target: Option<WindowTarget>) -> Option<u32> {
    let target = target?;
    clients.iter().find(|c| c.window_id == Some(target.id)
        && c.surface_key() == Some(target.surface)
        && !c.multi() && !c.surface_lost && c.buffers.surface.frame.is_some()).map(|c| c.pid)
}
pub(super) fn send_target_input(server:&mut Server,clients: &mut [ClientState], target: WindowTarget,
                                kind: u8, x: i32, y: i32, value: u32, repeat:bool,
                                layout:Option<&settings::keyboard::KeyboardConfig>) {
    let Some(c)=clients.iter().find(|c|c.window_id==Some(target.id)
        && c.surface_key()==Some(target.surface) && !c.surface_lost) else {return;};
    if c.multi() {
        if !c.presented {return;}
        if matches!(kind,IN_KEY|IN_KEY_UP) {
            if let Some(usage)=u8::try_from(x).ok().and_then(usb_usage) {
                let pressed=kind==IN_KEY;
                let packets=server.key(usage,pressed,y as u32 &0x3f,pressed&&repeat);
                let delivered=packets.iter().any(|(conn,packet)| *conn==c.conn
                    && gui_protocol_v1::Header::decode(packet).is_ok_and(|h|h.object==c.surface));
                route_events(server,clients,packets);
                if delivered && pressed {
                    if let Some(ch)=layout.and_then(|l|l.committed(usage,y as u8,value)) {
                        let mut buf=[0u8;4];
                        emit_events(server,clients,|s|s.text_input(ch.encode_utf8(&mut buf)));
                    }
                }
            }
        }
        return;
    }
    if let Some(pid) = legacy_target_pid(clients, Some(target)) {
        send_input(clients, pid, kind, x, y, value);
    }
}

pub(super) fn window_is_multi(clients:&[ClientState],win:&Win)->bool {
    clients.iter().any(|c|c.multi() && c.owns_window(win))
}

/// Map the authoritative model grab to the exact live shell window.
pub(super) fn multi_grab_window(server:&Server,clients:&[ClientState],wins:&[Win])->Option<usize> {
    let (conn,surface)=server.pointer_grab()?;
    let c=clients.iter().find(|c|c.multi() && c.conn==conn && c.surface==surface && c.presented)?;
    wins.iter().enumerate().position(|(i,w)|c.owns_window(w)&&crate::related_surface::visible(wins,i,w.ws))
}
pub(super) fn cancel_multi_grab(server:&mut Server,clients:&[ClientState]) {
    emit_events(server,clients,|s|s.cancel_pointer_focus());
}

/// A surface-scoped close is distinct from exiting its owning process.
pub(super) fn request_window_close(server: &mut Server, clients: &mut [ClientState], win: &Win) {
    let Some(c) = clients.iter().find(|c| c.window_id == Some(win.id) && c.pid == win.pid) else { return; };
    if c.features & gui_protocol_v1::wire::FEATURE_MULTI_SURFACE_V1 != 0 {
        if c.owns_window(win) {
            if let Some(packet) = server.surface_close_packet(c.conn, c.surface) {
                transmit_packet(server,c.conn,c.pid,true,&packet);
            }
        }
        // Never translate a multi-surface close into a process-level quit.
        return;
    }
    send_input(clients, win.pid, IN_QUIT, 0, 0, 0);
}

/// Send one input control message to a client.
pub(super) fn send_input(clients: &mut [ClientState], pid: u32, kind: u8, lx: i32, ly: i32, button: u32) {
    let input = gui_protocol_v1::control::Input {
        kind,
        x: lx,
        y: ly,
        value: button,
    };
    let Some(client) = clients.iter_mut().find(|c| c.pid == pid) else { return; };
    let Some(input)=input.for_features(client.features) else {return;};
    if client.buffers.surface.frame.is_none() {
        // An unmapped surface has no pointer/key target, but close still needs
        // to terminate an idle client without waiting for a remap.
        if matches!(kind,IN_QUIT|IN_FOCUS_OUT|gui_protocol_v1::control::IN_POINTER_MODE) {
            libdunit::ipc_send(pid, &input.encode());
        }
        return;
    }
    if !client.presented {
        // A newly adopted window is painted later in this same tick. Preserve
        // input order, but let its initial FRAME_DONE reach the client first.
        client.pending_inputs.push(input);
    } else {
        libdunit::ipc_send(pid, &input.encode());
    }
}

/// True for the modifier keys themselves (Shift/Ctrl/Alt/Super/Caps), whose
/// make/break we never forward to clients — their state already rides in every
/// other event's `mods` field. Scancodes are the `sc & 0x7F` form the kernel
/// reports (no release bit).
pub(super) fn is_modifier_scancode(sc: u8) -> bool {
    matches!(sc, 0x1D | 0x2A | 0x36 | 0x38 | 0x3A | 0x5B | 0x5C)
}

/// Per-client compositing state held by the multi-client server loop.
pub(super) struct ClientState {
    pub(super) primary: bool,
    pub(super) destroyed: bool,
    pub(super) relation: Option<gui_protocol_v1::server::SurfaceRelation>,
    pub(super) title: crate::window_title::Title,
    geometry_seen: Option<gui_protocol_v1::wire::SurfaceGeometry>,
    pub(super) window_id: Option<crate::window_identity::WindowId>,
    pub(super) pid: u32,
    pub(super) conn: gui_protocol_v1::server::ConnId,
    pub(super) features: u64,
    screen_seen: Option<gui_protocol_v1::wire::ScreenInfo>,
    pub(super) pointer_effective: gui_protocol_v1::control::PointerMode,
    pub(super) pointer_request: Option<gui_protocol_v1::control::PointerRequest>,
    pub(super) slot_x: u32,
    pub(super) slot_y: u32,
    pub(super) buf_ptr: *const u8,
    pub(super) buf_size: usize,
    pub(super) buffers: crate::client_buffers::Buffers,
    pub(super) buf_seq: u64,
    pub(super) dirty: crate::damage_plan::DirtyRegions,
    pub(super) surf_w: u32,
    pub(super) surf_h: u32,
    pub(super) presented: bool,
    pub(super) reported_size:Option<(u32,u32)>,
    /// Policy resize waits until the first composed frame has been notified.
    configure_queue: crate::window_gesture::ConfigureQueue,
    pending_inputs: Vec<gui_protocol_v1::control::Input>,
    /// Surface object id the client chose in CreateSurface (needed to push a
    /// server-initiated CONFIGURE via `Server::reconfigure` for resize/maximize).
    pub(super) surface: u64,
    /// Pixel format the client imported its buffer with (FORMAT_XRGB8888 = 1 or
    /// FORMAT_ARGB8888 = 2). Drives per-pixel blend vs. opaque copy at composite.
    pub(super) format: u32,
    // Desktop bring-up state (used by run_desktop_session for runtime-spawned
    // clients): `ready` once the buffer is mapped and a frame has been committed
    // so it is safe to blit; `win_created` once it owns a Win in the model.
    pub(super) ready: bool,
    pub(super) win_created: bool,
    /// Latch map loss even if the client recreates within a single IPC batch.
    pub(super) surface_lost: bool,
    /// Existing shell model is parked, not closed or removed from its z-order.
    pub(super) surface_suspended: bool,
    pub(super) placement: Option<Placement>,
    /// Index into the live application registry (`settings::Applications.apps`)
    /// of the app this client runs (0xFF = unknown/not registered), used to draw
    /// a "running" indicator on the matching dock icon.
    pub(super) app: u8,
    /// Workspace (0-based) this client's window lives on, captured from the
    /// active workspace at spawn time. Startup clients default to workspace 0.
    pub(super) ws: usize,
}

impl ClientState {
    fn empty() -> ClientState {
        ClientState {
            primary: true,
            destroyed: false,
            relation: None,
            title: crate::window_title::Title::default(),
            geometry_seen: None,
            window_id: None,
            pid: 0,
            conn: 0,
            features: 0,
            screen_seen: None,
            pointer_request: None,
            pointer_effective: gui_protocol_v1::control::PointerMode::Normal,
            slot_x: 0,
            slot_y: 0,
            buf_ptr: core::ptr::null(),
            buf_size: 0,
            buffers: crate::client_buffers::Buffers::new(),
            buf_seq: 0,
            dirty: crate::damage_plan::DirtyRegions::new(),
            surf_w: 0,
            surf_h: 0,
            presented: false,
            reported_size:None,
            configure_queue: crate::window_gesture::ConfigureQueue::new(),
            pending_inputs: Vec::new(),
            surface: 0,
            format: FORMAT_XRGB8888,
            ready: false,
            win_created: false,
            surface_lost: false,
            surface_suspended: false,
            placement: None,
            app: 0xFF,
            ws: 0,
        }
    }

    /// A sibling surface is admitted only by the authenticated protocol connection.
    /// No process authority or retained image is created by copying peer metadata.
    fn sibling(&self, surface: u64) -> Self {
        let mut next = Self::empty();
        next.primary = false;
        next.pid = self.pid;
        next.conn = self.conn;
        next.features = self.features;
        next.app = self.app;
        next.ws = self.ws;
        next.surface = surface;
        next.buffers = self.buffers.sibling();
        next
    }

    fn multi(&self) -> bool {
        self.features & gui_protocol_v1::wire::FEATURE_MULTI_SURFACE_V1 != 0
    }

    /// Reuse the shell slot over a legacy surface recreation or display-mode change.
    /// No identity is allocated before the peer has a valid accepted image.
    pub(super) fn window_identity(&mut self) -> Option<crate::window_identity::WindowId> {
        if self.window_id.is_none() {
            self.window_id = crate::window_identity::WindowId::allocate();
        }
        self.window_id
    }

    pub(super) fn owns_window(&self, win: &Win) -> bool {
        self.window_id == Some(win.id) && win.surface.is_some()
            && self.surface_key() == win.surface && !self.surface_lost
    }

    pub(super) fn surface_key(&self) -> Option<crate::surface_image::SurfaceKey> {
        crate::surface_image::SurfaceKey::new(self.conn,self.surface)
    }

    fn lose_surface(&mut self) {
        self.surface_lost = true;
        self.ready = false;
        self.presented = false;
        self.dirty.clear();
        self.pending_inputs.clear();
        self.configure_queue.retire();
    }
}

/// Process one inbound (envelope-stripped) message for client `c`: either map
/// its announced buffer capability, or track geometry + feed the protocol
/// packet through the Server and relay the replies back to the client.
pub(super) fn dispatch_client_payload(
    server:&mut Server,clients:&mut Vec<ClientState>,primary:usize,payload:&[u8],attachment:Option<dunit_transfer::OwnedHandle>,
    reload:&mut bool,notify_out:&mut Vec<alloc::string::String>,transfers:&mut transfer_runtime::Runtime,
){
    let now=frame_runtime::monotonic_ns().unwrap_or(0)/1_000_000;
    let pid=clients[primary].pid;
    let conn=clients[primary].conn;
    if dunit_transfer::Message::is_message(payload){transfers.packet(pid,payload,attachment,now);return;}
    if attachment.is_some(){return;}
    handle_client_payload(server,clients,primary,payload,reload,notify_out);
    // The next packet in this same pump must not inherit transfer focus.
    if clients.iter().any(|c| c.conn==conn && c.surface_lost) { transfers.surface_lost(pid); }
    transfers.peer(pid,clients[primary].features&gui_protocol_v1::wire::FEATURE_DATA_TRANSFER!=0);
}

pub(super) fn handle_client_payload(
    server: &mut Server,
    clients: &mut Vec<ClientState>,
    primary: usize,
    payload: &[u8],
    reload: &mut bool,
    notify_out: &mut Vec<alloc::string::String>,
) {
    let c=&mut clients[primary];
    if pointer_runtime::receive(c,payload){return;}
    if let Some(announcement) = gui_protocol_v1::control::Capability::decode(payload) {
        c.buffers.announce(announcement.object as u64,announcement.handle);
        return;
    }
    // "Reload settings" signal from a trusted-enough client (gui_settings): the
    // config file was just rewritten, so raise a flag the desktop loop drains at
    // the top of the next frame (re-read + re-seed derived state). No payload
    // beyond the magic — the new values come from the config file, not the wire.
    if gui_protocol_v1::control::is_reload(payload) {
        *reload = true;
        return;
    }
    // "Post a notification" signal: the client names the toast text; the frame
    // loop turns it into a toast through the SAME `notify_post` path a launch
    // uses (so `[notifications]` policy still gates it). The text length is the
    // client's claim, so clamp it to the real remaining bytes AND a hard cap
    // before copying — an untrusted client must not drive an out-of-bounds read
    // or an unbounded allocation.
    if gui_protocol_v1::control::is_notification(payload) {
        if let Some(text) = gui_protocol_v1::control::notification_text(payload) {
            notify_out.push(text.into());
        }
        return;
    }
    let Ok(header)=gui_protocol_v1::Header::decode(payload) else { return; };
    let request=gui_protocol_v1::Opcode::from_u16(header.opcode_raw)
        .and_then(|op|Request::decode(op,&payload[gui_protocol_v1::wire::HEADER_LEN..]).ok());
    let importing=matches!(request,Some(Request::ImportBuffer{..}));
    let cap=if importing {c.buffers.capability(header.object)}else{None};
    let conn=c.conn;
    let pid=c.pid;
    let was_active=server.negotiated_features(conn).is_some();
    let was_multi=c.multi();
    let replies=server.deliver(conn,payload,cap);
    let features=server.negotiated_features(conn).unwrap_or(0);
    for row in clients.iter_mut().filter(|row| row.conn==conn) { row.features=features; }
    let multi=clients[primary].multi();
    let accepted=replies.iter().any(|reply| {
        let Ok(h)=gui_protocol_v1::Header::decode(reply) else{return false;};
        gui_protocol_v1::Opcode::from_u16(h.opcode_raw).and_then(|op|
            gui_protocol_v1::Event::decode(op,&reply[gui_protocol_v1::wire::HEADER_LEN..]).ok())
            ==Some(gui_protocol_v1::Event::Result{request:header.serial})
    });
    if importing { clients[primary].buffers.import(header.object,accepted); }
    if accepted {
        match request {
            Some(Request::CreateSurface{..})=>{
                if multi && (clients[primary].surface!=0 || clients[primary].destroyed) {
                    let sibling=clients[primary].sibling(header.object);
                    clients.push(sibling);
                } else {
                    let c=&mut clients[primary];
                    c.surface=header.object;
                    c.relation=None;
                    c.title=crate::window_title::Title::default();
                    c.geometry_seen=None;
                    c.presented=false;
                    c.configure_queue.retire();
                }
            },
            Some(Request::CreateRelatedSurface{..})=>{
                // Only the accepted model relation can create a related row.
                if let Some(relation)=server.surface_relation(conn,header.object) {
                    let mut sibling=clients[primary].sibling(header.object);
                    sibling.relation=Some(relation);
                    clients.push(sibling);
                }
            },
            Some(Request::SetTitle(text))=>{
                // Only an accepted result for this authenticated connection
                // and exact live surface changes its own visual metadata.
                if let Some(c)=clients.iter_mut().find(|c| c.conn==conn&&c.surface==header.object&&!c.destroyed){
                    c.title=crate::window_title::Title::from_accepted(&text);
                }
            },
            Some(Request::DestroyBuffer)=>clients[primary].buffers.destroy(header.object),
            Some(Request::DestroySurface)=> {
                if let Some(c)=clients.iter_mut().find(|c| c.conn==conn && c.surface==header.object) {
                    if multi || c.buffers.surface.frame.is_some() { c.lose_surface(); }
                    c.surface=0;
                    c.title=crate::window_title::Title::default();
                    c.configure_queue.retire();
                    c.destroyed=multi;
                }
            },
            Some(Request::Commit{configure,..}) => {
                if let Some(c)=clients.iter_mut().find(|c| c.conn==conn && c.surface==header.object) {
                    c.configure_queue.accepted(header.object,configure,header.serial);
                }
            },
            _=>{}
        }
    }
    // A disconnected or fatally closed active connection cannot recommit.
    // Retire one import owner and all views, not only the primary slot.
    if was_active && server.negotiated_features(conn).is_none() {
        for row in clients.iter_mut().filter(|row| row.conn==conn) {
            if was_multi || row.buffers.surface.frame.is_some() { row.lose_surface(); }
            row.surface=0;
            row.title=crate::window_title::Title::default();
            row.configure_queue.retire();
            row.destroyed=was_multi;
        }
        clients[primary].buffers.clear();
    }
    for row in clients.iter_mut().filter(|row| row.conn==conn) {
        refresh_client(server,row);
    }
    for reply in &replies {
        let sent=transmit_packet(server,conn,pid,was_multi||multi,reply);
        if sent && opcode_of(reply)==Some(Opcode::ScreenInfo) {
            clients[primary].screen_seen=server.screen_info();
        }
        if !sent && (was_multi||multi) {break;}
    }
}

/// Retry one latest committed snapshot per active client. Failed sends never
/// mark it delivered or replay an obsolete serial. No messages to old clients.
pub(super) fn send_screen_updates(server: &mut Server, clients: &mut [ClientState]) {
    let Some(info) = server.screen_info() else { return; };
    for client in clients {
        if !client.primary { continue; }
        if client.screen_seen == Some(info) { continue; }
        if let Some(packet) = server.screen_info_packet(client.conn) {
            if transmit_packet(server,client.conn,client.pid,client.multi(),&packet) {
                client.screen_seen = Some(info);
            }
        }
    }
}


/// Reconcile a fatal transport loss even when no further inbound packet
/// arrives. Disconnect is connection-wide; ordinary surface close is not.
pub(super) fn retire_disconnected_multi(server:&Server,clients:&mut [ClientState]) {
    for c in clients.iter_mut().filter(|c|c.multi() && server.negotiated_features(c.conn).is_none()) {
        if c.primary { c.buffers.clear(); }
        c.lose_surface();
        c.surface=0;
        c.destroyed=true;
        c.features=0;
        c.buffers.surface.trim_retained();
        c.buf_ptr=core::ptr::null();
        c.buf_size=0;
    }
}

pub(super) fn refresh_client(server:&Server,c:&mut ClientState) {
    let old=c.buffers.surface.frame.map(|f|f.commit);
    if let Err(reason) = c.buffers.sync(server, c.conn, c.surface) {
        libdunit::println(&alloc::format!("gui_server: FAIL committed image binding ({})", reason));
        if old.is_some() { c.lose_surface(); }
        if c.multi() || c.destroyed { c.buffers.surface.trim_retained(); }
        c.buf_ptr = core::ptr::null();
        c.buf_size = 0;
        return;
    }
    if c.multi() || c.destroyed { c.buffers.surface.trim_retained(); }
    (c.buf_ptr,c.buf_size)=c.buffers.image();
    if let Some(frame)=c.buffers.surface.frame {
        if old!=Some(frame.commit) || frame.damage.continuous {
            c.buf_seq = c.buf_seq.wrapping_add(1);
            c.dirty.record(frame.width, frame.height,
                frame.damage.rects().iter().map(|r| crate::damage_plan::Rect {
                    x: r.x, y: r.y, w: r.w, h: r.h,
                }));
        }
        c.surf_w=frame.width;c.surf_h=frame.height;c.format=frame.format;
        c.ready=true;
    } else if old.is_some() {
        c.lose_surface();
    }

}
/// Bring one client online: reserve a protocol connection, spawn the GUI ELF
/// (or configured terminal adapter for CLI/TUI),
/// and hand it the `[our_pid][client_id]` handshake it blocks on at startup. The
/// returned `ClientState` is *pending* — its buffer is mapped and it becomes
/// `ready` only once its protocol handshake is pumped (see `pump_clients`). The
/// `id` is a tint hint only; routing uses the kernel-authenticated sender pid.
/// `app_idx` is the caller-resolved registry index (0xFF = not in the registry),
/// stored so the dock can draw a "running" marker on the matching icon.
pub(super) fn spawn_client(
    server: &mut Server,
    id: u32,
    slot_x: u32,
    slot_y: u32,
    app_idx: u8,
    entry: &settings::AppEntry,
    terminal: Option<&str>,
) -> Option<ClientState> {
    spawn_client_args(server,id,slot_x,slot_y,app_idx,entry,terminal,&[])
}
pub(super) fn spawn_client_args(
    server:&mut Server,id:u32,slot_x:u32,slot_y:u32,app_idx:u8,
    entry:&settings::AppEntry,terminal:Option<&str>,arguments:&[&str],
)->Option<ClientState>{
    #[cfg(feature = "private-wing-dwm-cohort-fixture")]
    if private_wing_dwm::reserved_entry(entry) { return None; }
    let (exec, command) = match entry.kind {
        settings::AppKind::Gui => (entry.exec.as_str(), None),
        settings::AppKind::Cli | settings::AppKind::Tui => (terminal?, Some(entry.exec.as_str())),
    };
    #[cfg(feature="native-multi-surface")]
    server.tick(frame_runtime::monotonic_ns().unwrap_or(0));
    let conn = server.connect()?;
    let mut argv=alloc::vec![exec];
    if let Some(command)=command{argv.extend_from_slice(&["--execute",command]);}
    argv.extend(entry.arguments.iter().map(|argument|argument.as_str()));
    argv.extend_from_slice(arguments);
    // GUI applications use the same unprivileged argv path as CLI/TUI clients.
    // The launcher's administrative capability must not leak into a desktop app.
    let identity=alloc::format!("DUNIT_APP_ID={}",entry.id.as_str());
    let pid = if crate::compact_desktop::active() {
        libdunit::process::spawn_args_env(exec, &argv, &[
            &identity, settings::compact_desktop::CLIENT_ENV, settings::compact_desktop::CLIENT_PATH,
        ])
    } else {
        libdunit::process::spawn_args_env(exec,&argv,&[&identity])
    };
    finish_spawn(server, id, conn, pid, slot_x, slot_y, app_idx)
}

/// A separate launch path for the exact sealed Live client. The
/// ordinary app/terminal spawn path never receives an installer descriptor.
pub(super) fn spawn_live_welcome(
    server:&mut Server,id:u32,slot_x:u32,slot_y:u32,app_idx:u8,
)->Option<ClientState>{
    let peer=crate::live_welcome::prepare()?;
    let conn=server.connect()?;
    let exec=dunit_install_ui::APP;
    let arg=alloc::format!("--installer-fd={}",peer.0);
    use libdunit::process::SpawnAction;
    let pid=libdunit::process::spawn_args_env_actions(exec,&[exec,&arg],&["DUNIT_APP_ID=gui_welcome"],
        &[SpawnAction::Dup{src:peer.0,dst:peer.0}]);
    drop(peer);
    finish_spawn(server,id,conn,pid,slot_x,slot_y,app_idx)
}

fn finish_spawn(
    server: &mut Server, id: u32, conn: gui_protocol_v1::server::ConnId, pid: isize,
    slot_x: u32, slot_y: u32, app_idx: u8,
) -> Option<ClientState> {
    if pid <= 0 {
        server.disconnect_peer(conn);
        return None;
    }
    let mut c = ClientState::empty();
    c.pid = pid as u32;
    c.conn = conn;
    c.slot_x = slot_x;
    c.slot_y = slot_y;
    c.app = app_idx;
    let hs = gui_protocol_v1::control::Bootstrap {
        compositor: libdunit::get_pid(), client: id,
    }.encode();
    libdunit::ipc_send(c.pid, &hs);
    Some(c)
}

/// Open the app at registry index `ri` as a fresh client window on `current_ws`,
/// respecting the `max_windows` cap, and post the config-gated launch toast. This
/// is the SINGLE "launch an app" path shared by the launcher menu (mouse click +
/// keyboard Enter) and the dock — so program-launch policy lives in exactly one
/// place instead of being copied per trigger. Returns true iff a client spawned.
pub(super) fn try_launch(
    server: &mut Server,
    clients: &mut Vec<ClientState>,
    apps: &Applications,
    ri: usize,
    current_ws: usize,
    next_id: &mut u32,
    max_windows: usize,
    notifs: &mut Vec<Toast>,
    notifications: &settings::Notifications,
    now_ms: u64,
) -> bool {
    try_launch_with(server, clients, apps, ri, current_ws, next_id, max_windows,
                    notifs, notifications, now_ms, spawn_client)
}

#[cfg(feature = "private-viewer-fixture")]
pub(super) fn try_launch_private(
    server: &mut Server, clients: &mut Vec<ClientState>, apps: &Applications, ri: usize,
    current_ws: usize, next_id: &mut u32, max_windows: usize, notifs: &mut Vec<Toast>,
    notifications: &settings::Notifications, now_ms: u64,
    lease: Option<&mut private_viewer::Lease>,
) -> bool {
    try_launch_with(server, clients, apps, ri, current_ws, next_id, max_windows,
                    notifs, notifications, now_ms,
        |server, id, x, y, app_idx, entry, terminal| {
            if let Some(lease) = lease.filter(|lease| lease.matches(entry)) {
                let conn = server.connect()?;
                let pid = lease.spawn();
                finish_spawn(server, id, conn, pid, x, y, app_idx)
            } else {
                spawn_client(server, id, x, y, app_idx, entry, terminal)
            }
        })
}

#[cfg(feature = "private-wing-dwm-cohort-fixture")]
pub(super) fn try_launch_wing(
    server:&mut Server, clients:&mut Vec<ClientState>, apps:&Applications, ri:usize,
    current_ws:usize, next_id:&mut u32, max_windows:usize, notifs:&mut Vec<Toast>,
    notifications:&settings::Notifications, now_ms:u64,
    lease:Option<&mut private_wing_dwm::Lease>,
) -> bool {
    let Some(entry)=apps.apps.get(ri) else { return false; };
    if !private_wing_dwm::reserved_entry(entry) {
        return try_launch(server,clients,apps,ri,current_ws,next_id,max_windows,notifs,notifications,now_ms);
    }
    let Some(lease)=lease.filter(|l| l.matches(entry)) else { return false; };
    let launched=try_launch_with(server,clients,apps,ri,current_ws,next_id,max_windows,notifs,notifications,now_ms,
        |server,id,x,y,app_idx,_entry,_terminal| {
            #[cfg(feature="native-multi-surface")]
            server.tick(frame_runtime::monotonic_ns().unwrap_or(0));
            let conn=server.connect()?;
            let Some(pid)=lease.spawn(server,conn) else {
                server.disconnect_peer(conn);
                return None;
            };
            #[cfg(feature = "private-wing-dwm-cohort-bootstrap-test")]
            if let Err(rc)=private_wing_dwm::wrong_sender_test(pid) {
                server.disconnect_peer(conn);
                lease.fail(server,rc);
                return None;
            }
            if !lease.may_bootstrap(server,pid,conn) {
                server.disconnect_peer(conn);
                return None;
            }
            let hs=gui_protocol_v1::control::Bootstrap { compositor:libdunit::get_pid(),client:id }.encode();
            let rc=libdunit::ipc_send(pid,&hs);
            if rc!=hs.len() as isize {
                server.disconnect_peer(conn);
                lease.fail(server,rc);
                return None;
            }
            let mut c=ClientState::empty();
            c.pid=pid; c.conn=conn; c.slot_x=x; c.slot_y=y; c.app=app_idx;
            Some(c)
        });
    if !launched { return false; }
    let (pid,conn)={ let c=clients.last().expect("actual inserted selected child"); (c.pid,c.conn) };
    // Report only after actual ClientState insertion by the real launcher.
    // On report failure retain that state to let the real reap path remove
    // every associated surface/window, while the lease kills/disconnects.
    lease.registered(server,pid,conn)
}

fn try_launch_with(
    server: &mut Server, clients: &mut Vec<ClientState>, apps: &Applications, ri: usize,
    current_ws: usize, next_id: &mut u32, max_windows: usize, notifs: &mut Vec<Toast>,
    notifications: &settings::Notifications, now_ms: u64,
    spawn: impl FnOnce(&mut Server, u32, u32, u32, u8, &settings::AppEntry, Option<&str>) -> Option<ClientState>,
) -> bool {
    if clients.len() >= max_windows {
        return false;
    }
    let Some(entry) = apps.apps.get(ri) else {
        return false;
    };
    let name = entry.name.as_str();
    if let Some(mut c) = spawn(server, *next_id, 0, 0, ri as u8, entry, apps.terminal.as_deref()) {
        c.ws = current_ws;
        clients.push(c);
        *next_id += 1;
        notify_post(notifs, notifications, now_ms, name);
        true
    } else {
        false
    }
}

/// Bring up the desktop: autostart the configured `[startup]` apps, prove the
/// M3 cross-process isolation invariant (≥2 untrusted clients composited
/// concurrently, routed by KERNEL-AUTHENTICATED sender pid so one cannot inject
/// into another's connection), then hand off to the interactive session. What
/// launches at boot is data (`settings::Applications::startup`), so changing the
/// startup set needs no gui_server edit. Returns true iff the isolation smoke saw
/// two clients present at once (the baseline config autostarts three). The
/// desktop prepares its resources before spawning and presenting these clients.
pub(super) fn serve_two_clients(
    input: u32,
    #[cfg(feature = "private-viewer-fixture")] lease: private_viewer::Lease,
    #[cfg(feature = "private-wing-dwm-cohort-fixture")] lease: private_wing_dwm::Lease,
) -> bool {
    let cfg = if crate::compact_desktop::active() {
        crate::compact_desktop::config()
    } else { settings::load_config() };
    // The display mode as configured at boot, captured BEFORE any client is spawned
    // — so a settings client that rewrites `[display]` during bring-up cannot move
    // this baseline. Threaded into the first `run_desktop_session` so a bring-up
    // resolution edit is diffed against the true boot mode (see that fn's head).
    let boot_display = cfg.settings.display;
    let mut server = Server::new();
    #[cfg(feature="native-multi-surface")]
    {
        assert!(server.configure_surface_admission(1,4,32));
        server.enable_surface_extensions(true,cfg!(feature="native-related-surface"));
        let _=server.enable_modal_surface(cfg!(feature="native-modal-surface"));
        let _=server.enable_scoped_text_clipboard(cfg!(feature="native-scoped-text-clipboard"));
        server.tick(frame_runtime::monotonic_ns().unwrap_or(0));
    }
    let mut transfers=transfer_runtime::Runtime::new(cfg.settings.transfers.timeout_ms as u64);
    let mut clients: Vec<ClientState> = Vec::new();
    // Initial presentations run after desktop resource preparation. Their
    // notifications and settings reloads remain owned by the session queue.
    let pending_notifies: Vec<alloc::string::String> = Vec::new();
    let mut bringup_reload = false;

    // Resource preparation in the session precedes the first client callback.
    // Keep the isolation and ARGB composition proofs across display-mode re-entry.
    let mut both = false;
    let mut argb_blit_logged = false;
    // Loop so a live `[display]` change re-enters the session at the new
    // resolution (rebuilding all buffers); unprocessed notifications survive.
    let mut pn = pending_notifies;
    // The first session captures the boot display baseline before pumping
    // startup clients; re-entries read the current authoritative configuration.
    let mut baseline = Some(boot_display);
    let mut pointer = PointerSession {
        input,
        #[cfg(feature = "private-viewer-fixture")]
        viewer_lease: Some(lease),
        #[cfg(feature = "private-wing-dwm-cohort-fixture")]
        wing_lease: Some(lease),
        ..PointerSession::default()
    };
    while run_desktop_session(
        &mut server,
        &mut clients,
        &mut pn,
        baseline.take(),
        core::mem::take(&mut bringup_reload),
        &mut pointer,
        &mut transfers,
        &mut both,
        &mut argb_blit_logged,
    ) {}

    #[cfg(feature = "private-wing-dwm-cohort-fixture")]
    if let Some(lease)=pointer.wing_lease.as_mut() { lease.shutdown(&mut server,&mut clients,&mut transfers); }
    #[cfg(feature = "private-wing-dwm-cohort-fixture")]
    if pointer.wing_fatal { libdunit::exit(1); }
    for c in clients.iter().filter(|c| c.primary) {
        let mut status = libdunit::WaitStatus::empty();
        for _ in 0..50 {
            if libdunit::wait(c.pid, &mut status) == c.pid as isize {
                break;
            }
            libdunit::sleep_ms(10);
        }
    }
    both
}

/// Push a server-initiated CONFIGURE to the exact live window surface and forward it
/// to that client, so it re-imports a `w`x`h` buffer (Phase 3 maximize / restore /
/// fullscreen). The client's re-negotiation (IMPORT/ATTACH/COMMIT with a fresh
/// object id) is drained by the desktop loop's `pump_clients`, which updates the
/// client's `ClientState` geometry; the per-frame Win<->ClientState sync then
/// mirrors the fresh buffer + size into the owning `Win`. A no-op for an unknown
/// surface or a client that never announced a surface object (so a fixed-size client
/// that ignores CONFIGURE is simply never asked to resize).
pub(super) fn reconfigure_client(
    server: &mut Server,
    clients: &mut [ClientState],
    win: &Win,
    w: u32,
    h: u32,
    state: u32,
) {
    let Some(c) = clients.iter_mut().find(|c| c.owns_window(win) && c.surface != 0) else {
        return;
    };
    c.configure_queue.request((w,h,state));
    send_pending_config(server,c);
}

/// Publish the actual composed content geometry on each negotiated surface.
pub(super) fn publish_surface_geometry(server:&mut Server,clients:&mut [ClientState],
    wins:&[Win],effects:&crate::window_effects::Effects,now:u64) {
    for c in clients.iter_mut().filter(|c|c.multi() && c.surface!=0) {
        let info=if c.presented && c.ready {
            let Some(win)=wins.iter().find(|win|win.alive && c.owns_window(win)) else {continue;};
            let visual=effects.input_geometry(win,now);
            gui_protocol_v1::wire::SurfaceGeometry {
                content:gui_protocol_v1::Rect{x:visual.cx,y:visual.cy,w:visual.sw.max(1) as u32,h:visual.sh.max(1) as u32},
                scale_milli:1000, mapped:true,
            }
        } else if c.buffers.surface.frame.is_none() {
            // Unmap preserves the protocol surface identity. Report the last
            // measured real rectangle with mapped=false, never invent one.
            let Some(mut old)=c.geometry_seen else {continue;};
            old.mapped=false; old
        } else {continue;};
        if c.geometry_seen==Some(info) {continue;}
        if let Ok(Some(packet))=server.surface_geometry_packet(c.conn,c.surface,info) {
            if transmit_packet(server,c.conn,c.pid,true,&packet) {c.geometry_seen=Some(info);}
        }
    }
}

/// A multi-surface right press has a real release, unlike old context-menu-only
/// sideband delivery. The protocol seat retains the correct grab owner.
pub(super) fn release_window_right(server:&mut Server,clients:&[ClientState]) {
    emit_events(server,clients,|s|s.pointer_button(2,false));
}

/// Keep one server CONFIGURE outstanding until its exact commit is displayed.
fn send_pending_config(server: &mut Server, c: &mut ClientState) {
    let Some((w,h,state)) = c.configure_queue.next(c.presented,c.surface) else { return; };
    for (conn, packet) in server.reconfigure(c.conn,c.surface,w,h,1,state) {
        if conn == c.conn {
            if let Ok(header) = gui_protocol_v1::Header::decode(&packet) {
                if header.object == c.surface && gui_protocol_v1::Opcode::from_u16(header.opcode_raw) == Some(gui_protocol_v1::Opcode::Configure) {
                    c.configure_queue.sent(c.surface,header.serial);
                }
            }
            transmit_packet(server,c.conn,c.pid,c.multi(),&packet);
        }
    }
}

/// Complete actual desktop composition before allocating/sending any queued
/// policy CONFIGURE. This preserves server serial order and lets a new client
/// finish its first presentation before a restore/rule/self-test resizes it.
pub(super) fn complete_desktop_frames(server: &mut Server, clients: &mut [ClientState]) {
    let packets=server.composite();
    route_events(server,clients,packets);
    // Callback-free commits also finish composition; never make resizing
    // depend on the client having requested a FRAME_DONE notification.
    for c in clients.iter_mut().filter(|c| c.win_created && c.buffers.surface.frame.is_some()) {
        c.presented = true;
        for input in c.pending_inputs.drain(..) {
            libdunit::ipc_send(c.pid, &input.encode());
        }
        if let Some(frame)=c.buffers.surface.frame {
            c.configure_queue.presented(c.surface,frame.commit);
        }
        send_pending_config(server,c);
    }
}

/// Current topmost keyboard window, independent of pointer hover.
pub(super) fn keyboard_window(wins: &[Win], z: &[usize], workspace: usize) -> Option<usize> {
    let top=z.iter().rev().copied().find(|&i|crate::related_surface::visible(wins,i,workspace))?;
    crate::related_surface::keyboard_target(wins,z,top,workspace)
}
/// Keep OUT before IN and both before the next input to a newly focused client.
pub(super) fn sync_keyboard_focus(
    server:&mut Server,
    pointer_modes:&mut pointer_runtime::Runtime,
    lifecycle: &mut crate::input_lifecycle::Lifecycle<WindowTarget>,
    clients: &mut [ClientState],
    wins: &[Win],
    z: &[usize],
    workspace: usize,
    blocked: bool,
    modifiers:u8,
) {
    let next = if blocked {
        None
    } else {
        keyboard_window(wins, z, workspace).and_then(|i| wins[i].target())
    };
    let legacy_pid = legacy_target_pid(clients,next);
    pointer_modes.reconcile(clients,legacy_pid);
    let model_target=next.and_then(|target| clients.iter().find(|c| c.multi() && c.presented
        && c.window_id==Some(target.id) && c.surface_key()==Some(target.surface) && !c.surface_lost))
        .map(|c|(c.conn,c.surface));
    emit_events(server,clients,|s|s.set_keyboard_focus(model_target,u32::from(modifiers)&0x3f));
    if let Some(change) = lifecycle.focus(next) {
        if let Some(target) = change.previous {
            send_target_input(server,clients, target, IN_FOCUS_OUT, 0, 0, 0,false,None);
        }
        if let Some(target) = change.current {
            send_target_input(server,clients, target, IN_FOCUS_IN, 0, 0, 0,false,None);
        }
    }
}
