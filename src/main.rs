#![no_std]
#![no_main]

//! Userspace desktop compositor: gui-v1 transport, configured shell scenes,
//! isolated Lua policies and native animation over client shared buffers.

use core::panic::PanicInfo;

extern crate alloc;
use alloc::vec::Vec;

use gui_protocol_v1::server::Server;
use gui_protocol_v1::wire::Request;
use gui_protocol_v1::wire::{FORMAT_ARGB8888, FORMAT_XRGB8888};
use gui_protocol_v1::Opcode;

// The session frame, staged Lua reload and SVG rasterizer share one stack.
// DUNIT_REQUEST_MAIN_STACK_BYTES(128 KiB), per abi/include/dunit/main-stack.h.
// The kernel retains the lower guard page and non-executable stack.
#[cfg(all(target_os = "none", target_arch = "x86_64"))]
core::arch::global_asm!(r#"
    .pushsection .note.dunit.stack,"a",@note
    .balign 4
    .long 6, 16, 0x4453544b
    .asciz "DUNIT"
    .balign 4
    .long 1, 0
    .quad 131072
    .popsection
"#);

mod lua_policy;
mod animation;
mod protocol_runtime;
mod transfer_runtime;
mod input_lifecycle;
mod pointer_mode;
mod pointer_runtime;
mod frame_pacing;
mod frame_runtime;
mod performance;
mod scanout_diagnostics;
mod client_buffers;
mod surface_image;
use surface_image::WindowTarget;
mod window_identity;
mod damage_plan;
mod damage_runtime;
use protocol_runtime::*;
mod cursor;
impl From<window_gesture::ResizeDirection> for cursor::Shape {
    fn from(value:window_gesture::ResizeDirection)->Self {
        use window_gesture::ResizeDirection as D;
        match value{D::Arrow=>Self::Arrow,D::Horizontal=>Self::Horizontal,D::Vertical=>Self::Vertical,D::DownRight=>Self::DownRight,D::DownLeft=>Self::DownLeft}
    }
}

mod gpu_scanout;
mod gpu_scanout_damage;
mod drawing;
use drawing::*;
mod composite;
use composite::blend;
mod shell_runtime;
mod shell_motion;
mod desktop_motion;
mod window_effects;
fn report_genie(pid:u32,pixels:usize){libdunit::println(&alloc::format!("gui_server: genie rendered pid={} pixels={}",pid,pixels));}
mod window_painter;
mod corner_clip;
mod liquid_glass;
mod glass_cache;
mod desktop_painter;
mod desktop_widgets_v2;
mod desktop_actions;

use dwm_settings as settings;
use settings::{Applications, Edge, Effects, Layout, Theme};
mod shell_theme;
mod shell_metrics;

use dunit_text::Font;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    // No unwinding in userspace: report and exit non-zero.
    libdunit::println("gui_server: PANIC");
    libdunit::exit(101)
}

mod bringup;
mod compact_desktop;
#[cfg(feature = "private-viewer-fixture")]
mod private_viewer;
#[cfg(feature = "private-viewer-fixture")]
mod private_viewer_catalog;
mod live_welcome;
#[cfg(feature = "private-wing-dwm-cohort-fixture")]
mod private_wing_dwm;
#[cfg(all(feature = "private-viewer-fixture",feature = "private-wing-dwm-cohort-fixture"))]
compile_error!("private desktop leases are mutually exclusive");
#[cfg(not(any(feature = "private-viewer-fixture",feature = "private-wing-dwm-cohort-fixture")))]
#[no_mangle]
pub extern "C" fn _start(argc: usize, argv: libdunit::RawArgv, env: libdunit::RawEnvp) -> ! {
    // Only the compact branch initializes the runtime argv/env. Preserve the
    // normal Live compositor's empty inherited process environment.
    if argc == 2 && !argv.is_null() {
        let arg = unsafe { *argv.add(1) };
        if !arg.is_null() && unsafe { core::ffi::CStr::from_ptr(arg.cast()) }.to_bytes() == b"--installed-dwm-v1" {
            libdunit::init_runtime(argc, argv, env);
            compact_desktop::start();
        }
    }
    bringup::start()
}
#[cfg(feature = "private-viewer-fixture")]
#[no_mangle]
pub extern "C" fn _start(argc: usize, argv: libdunit::RawArgv, env: libdunit::RawEnvp) -> ! {
    libdunit::init_runtime(argc, argv, env);
    match private_viewer::Lease::from_launch() {
        Ok(lease) => bringup::start(lease),
        Err(_) => {
            libdunit::println("[PRIVATE-VIEWER] FAIL compositor has no private launch lease");
            libdunit::exit(1)
        }
    }
}

#[cfg(feature = "private-wing-dwm-cohort-fixture")]
#[no_mangle]
pub extern "C" fn _start(argc: usize, argv: libdunit::RawArgv, env: libdunit::RawEnvp) -> ! {
    libdunit::init_runtime(argc, argv, env);
    match private_wing_dwm::Lease::from_launch(env) {
        Ok(lease) => bringup::start(lease),
        Err(rc) => {
            libdunit::println(&alloc::format!("[WING-DWM-LEASE] invalid private startup rc={rc}"));
            libdunit::exit(1)
        }
    }
}

macro_rules! launch_from_direct_input {
    ($pointer:expr; $($arg:expr),+ $(,)?) => {{
        #[cfg(not(any(feature = "private-viewer-fixture",feature = "private-wing-dwm-cohort-fixture")))]
        { try_launch($($arg),+) }
        #[cfg(feature = "private-viewer-fixture")]
        { try_launch_private($($arg),+, $pointer.viewer_lease.as_mut()) }
        #[cfg(feature = "private-wing-dwm-cohort-fixture")]
        { try_launch_wing($($arg),+, $pointer.wing_lease.as_mut()) }
    }};
}

// Only the explicitly selected developer desktop changes fatal exits into
// an orderly return; its outer owner must reap the actual UI before exiting.
macro_rules! desktop_fatal {
    ($pointer:expr) => {{
        #[cfg(feature = "private-wing-dwm-cohort-fixture")]
        { $pointer.wing_fatal = true; return false; }
        #[cfg(not(feature = "private-wing-dwm-cohort-fixture"))]
        { libdunit::exit(1) }
    }};
}
macro_rules! desktop_result {
    ($pointer:expr, $value:expr, $label:literal) => {{
        match $value {
            Ok(value) => value,
            Err(error) => {
                libdunit::println(&alloc::format!(concat!("gui_server: FAIL ",$label," {}"),error));
                desktop_fatal!($pointer)
            }
        }
    }};
}

mod desktop_probes;
mod window_session;
use window_session::Session;
mod window_lifecycle;
mod related_surface;
mod window_model;
mod window_title;
use window_model::*;
mod window_gesture;
use window_gesture::Capture;

mod desktop_navigation;
use desktop_navigation::*;

/// A toast with monotonic creation and expiry times.
struct Toast {
    text: alloc::string::String,
    born: u64,
    expire: u64,
}

/// Keep the notification queue bounded; lifetime comes from configuration.
fn notify_post(q: &mut Vec<Toast>, cfg: &settings::Notifications, now: u64, text: &str) {
    if !cfg.enabled {
        return;
    }
    const MAX_TOASTS: usize = 4;
    q.push(Toast { text: text.into(), born: now,
        expire: now.saturating_add(cfg.timeout_ms as u64) });
    if q.len() > MAX_TOASTS {
        let drop = q.len() - MAX_TOASTS;
        q.drain(0..drop);
    }
}



mod protocol_pump;
use protocol_pump::pump_clients;

mod desktop_resources;
use desktop_resources::*;

/// Input ownership survives framebuffer/session recreation.
#[derive(Default)]
struct PointerSession {
    input: u32,
    #[cfg(feature = "private-viewer-fixture")]
    viewer_lease: Option<private_viewer::Lease>,
    #[cfg(feature = "private-wing-dwm-cohort-fixture")]
    wing_lease: Option<private_wing_dwm::Lease>,
    #[cfg(feature = "private-wing-dwm-cohort-fixture")]
    wing_fatal: bool,
    state: libdunit::MouseState,
    modifiers: u8,
    left: bool,
    right: bool,
    relative: bool,
    captured_target: Option<WindowTarget>,
    keyboard: input_lifecycle::Lifecycle<WindowTarget>,
    pending_key: Option<libdunit::KeyEvent>,
}

/// One display today, rendered directly in framebuffer pixels (1:1 logical
/// scale). Work area follows the actual reserved shell margins used for window
/// placement, not any client surface or hard-coded screen resolution.
fn publish_screen_info(server: &mut Server, clients: &mut [ClientState], bw: usize, bh: usize, ins: &Insets) {
    use gui_protocol_v1::wire::{Rect, ScreenInfo};
    let (Ok(w), Ok(h)) = (u32::try_from(bw), u32::try_from(bh)) else { return; };
    // These are the same outer placement bounds supplied to Lua/window policy.
    let (x, y, aw, ah) = desktop_actions::geometry_bounds(bw, bh, ins);
    let (Ok(aw), Ok(ah)) = (u32::try_from(aw), u32::try_from(ah)) else { return; };
    let info = ScreenInfo {
        screen: Rect { x: 0, y: 0, w, h },
        work_area: Rect { x, y, w: aw, h: ah },
        scale_milli: 1000, // actual v1 compositor logical/pixel ratio, CONFIGURE.scale=1
    };
    if server.set_screen_info(info).is_ok() { send_screen_updates(server, clients); }
}

/// Return true when a display reload requires fresh framebuffer resources.
fn run_desktop_session(
    server: &mut Server,
    clients: &mut Vec<ClientState>,
    pending_notifies: &mut Vec<alloc::string::String>,
    first_baseline: Option<settings::Display>,
    mut pending_reload: bool,
    pointer: &mut PointerSession,
    transfers: &mut transfer_runtime::Runtime,
    isolation_proven: &mut bool,
    argb_blit_logged: &mut bool,
) -> bool {
    // Apply the configured display mode before sizing framebuffer resources.
    let compact = compact_desktop::active();
    let cfg = if compact { compact_desktop::config() } else { settings::load_config() };
    transfers.configure(cfg.settings.transfers);
    // Invalid boot configuration falls back as a whole.
    let mut cfg = if cfg.valid {
        cfg
    } else {
        libdunit::println("gui_server: boot config invalid (schema/shape) — using baseline");
        settings::load_system_config()
    };

    // Compare pending bring-up reloads against the mode captured before clients ran.
    let applied_display = if compact { cfg.settings.display } else { match first_baseline {
        Some(boot) => {
            apply_display_mode(&boot);
            boot
        }
        None => {
            apply_display_mode(&cfg.settings.display);
            cfg.settings.display
        }
    } };

    let mut fb = libdunit::FbInfo {
        addr: 0,
        width: 0,
        height: 0,
        pitch: 0,
    };
    if !libdunit::get_framebuffer(&mut fb) || fb.width == 0 || fb.height == 0 {
        libdunit::println("gui_server: no framebuffer for desktop session");
        #[cfg(feature = "private-wing-dwm-cohort-fixture")] { pointer.wing_fatal=true; } return false;
    }
    let bw = fb.width as usize;
    let bh = fb.height as usize;
    // Keep one live application registry for all desktop consumers.
    let mut shell = match shell_runtime::Shell::prepare(&cfg, bw, bh) {
        Ok(shell) => shell,
        Err(error)=>{
            if compact {
                libdunit::println(&alloc::format!("[INSTALLED-DWM] packaged shell failed: {}", error));
                #[cfg(feature = "private-wing-dwm-cohort-fixture")] { pointer.wing_fatal=true; } return false;
            }
            libdunit::println(&alloc::format!("gui_server: boot shell rejected {}; recovering packaged desktop",error));
            cfg=settings::load_document_from("/assets/dwm/default.toml").and_then(|text|settings::validate_document(&text)).unwrap_or_else(|_|settings::Config::defaults());
            match shell_runtime::Shell::prepare(&cfg,bw,bh){Ok(shell)=>shell,Err(error)=>{libdunit::println(&alloc::format!("gui_server: packaged shell unavailable {}",error));#[cfg(feature = "private-wing-dwm-cohort-fixture")] { pointer.wing_fatal=true; } return false;}}
        }
    };
    let mut theme=shell.palette;let mut ly=shell.layout;let mut skin=shell.visuals;
    let mut desktop_widgets=if compact {desktop_widgets_v2::DesktopWidgets::default()}
        else {desktop_widgets_v2::DesktopWidgets::load(&cfg)};
    let mut widget_capture:Option<desktop_widgets_v2::Hit>=None;
    let mut policy = cfg.policy;
    let mut keyboard_layout = cfg.keyboard;
    libdunit::println(&alloc::format!("gui_server: keyboard text layout={}",keyboard_layout.layout()));
    let mut apps: Applications = cfg.apps;
    if cfg.settings.from_file {
        let path = if compact { settings::compact_desktop::DOCUMENT } else { settings::active_config_path() };
        libdunit::println(&alloc::format!("gui_server: settings loaded from {}",path));
    } else {
        libdunit::println("gui_server: settings default (no config file)");
    }
    libdunit::println(&alloc::format!(
        "gui_server: config apps={} dock={} launcher={} startup={} ws={}",
        apps.apps.len(),
        apps.dock.len(),
        apps.launcher.len(),
        apps.startup.len(),
        apps.workspaces
    ));

    // Report accepted schema versions and exercise their boundary.
    {
        let sv = cfg.settings.meta.schema_version;
        libdunit::println(&alloc::format!(
            "gui_server: config schema_version={} supported={}",
            sv,
            settings::version_supported(sv) as u32
        ));
        let guard_ok = settings::version_supported(settings::SCHEMA_VERSION)
            && !settings::version_supported(settings::SCHEMA_VERSION + 1)
            && !settings::version_supported(0);
        libdunit::println(&alloc::format!(
            "gui_server: schema guard {} (rejects future)",
            if guard_ok { "ok" } else { "FAIL" }
        ));
    }

    // Shell insets govern window placement and the maximize work area.
    let mut panel_edge: Edge = cfg.settings.panel.pos;
    let tray_edge: Edge = cfg.settings.tray.pos;
    let tray_size: i32 = cfg.settings.tray.size;
    libdunit::println(&alloc::format!(
        "gui_server: panel edge={} tray edge={} tray_size={}",
        panel_edge.as_str(),
        tray_edge.as_str(),
        tray_size
    ));
    let mut ins = shell.insets;
    // Before spawning or pumping real clients, so HELLO can carry the initial
    // authoritative snapshot. Re-entry after mode changes updates live peers.
    publish_screen_info(server, clients, bw, bh, &ins);

    // Load only enabled widget files; resolve the set again on reload.
    let mut desk_widgets = if compact { Vec::new() } else { resolve_desk_widgets(&cfg.settings.widgets) };
    {
        let has = |k: WidgetKind| desk_widgets.iter().any(|w| w.kind == k);
        libdunit::println(&alloc::format!(
            "gui_server: widgets enabled={} clock={} monitor={}",
            cfg.settings.widgets.enabled as u32,
            has(WidgetKind::Clock) as u32,
            has(WidgetKind::Monitor) as u32,
        ));
    }

    let mut scanout = gpu_scanout::Scanout::new(bw, bh, theme.desktop, compact);
    let mut back: Vec<u32> = Vec::new();
    if scanout.shared_back_handle().is_none() {
        back.resize(bw * bh, theme.desktop);
    }

    // Desktop wallpaper: loaded + pre-scaled once (XRGB8888, framebuffer-sized).
    // Path comes from `[desktop] wallpaper`; absent/invalid → gradient fallback.
    let mut wallpaper: Option<Vec<u32>> = load_wallpaper(cfg.settings.desktop.wallpaper.as_str(), bw, bh, theme.desktop);
    if wallpaper.is_some() {
        libdunit::println("gui_server: wallpaper loaded (config [desktop] wallpaper)");
    } else {
        libdunit::println("gui_server: wallpaper absent — gradient backdrop");
    }

    // Each registry entry owns one icon slot, shared by dock and launcher.
    let mut app_icons: Vec<Option<dunit_image::Image>> = Vec::with_capacity(apps.apps.len());
    let mut icon_count = 0usize;
    {
        let mut icon_theme = if compact { None } else { load_icon_theme(cfg.settings.desktop.icon_theme.as_str()) };
        for entry in apps.apps.iter() {
            let icon = resolve_app_icon(entry.icon.as_str(), &mut icon_theme, (ly.dock_w + skin.icon_raster_padding).max(skin.icon_raster_min) as u32);
            if icon.is_some() {
                icon_count += 1;
            }
            app_icons.push(icon);
        }
    }
    if icon_count > 0 {
        libdunit::println(&alloc::format!("gui_server: icon assets loaded theme={} count={} raster={}px",
            cfg.settings.desktop.icon_theme.as_str(), icon_count, (ly.dock_w + skin.icon_raster_padding).max(skin.icon_raster_min)));
    } else {
        libdunit::println("gui_server: launcher icons absent — initials fallback");
    }

    // Missing logo assets use the shell accent mark.
    let mut logo = image_result(cfg.settings.desktop.logo.as_str(),
        dunit_image::load(cfg.settings.desktop.logo.as_str(), skin.logo_raster_size as u32, skin.logo_raster_size as u32));
    if logo.is_some() {
        libdunit::println("gui_server: wordmark logo loaded (circular)");
    } else {
        libdunit::println("gui_server: wordmark logo absent — accent mark fallback");
    }

    // Cache TrueType shell glyphs before exposing the committed scene.
    // Configured and packaged fonts are loaded through the VFS.
    let mut font = if compact {
        libdunit::read_binary(cfg.settings.desktop.font.as_str(), 4 * 1024 * 1024)
            .and_then(|bytes| Font::parse(bytes).ok())
    } else {
        load_font_path(cfg.settings.desktop.font.as_str())
    };
    if compact && (font.is_none() || wallpaper.is_none() || logo.is_none() || icon_count != apps.apps.len()) {
        libdunit::println("[INSTALLED-DWM] incomplete packaged resources");
        #[cfg(feature = "private-wing-dwm-cohort-fixture")] { pointer.wing_fatal=true; } return false;
    }
    if let Err(error)=shell.prepare_text(font.as_ref(),&apps,&ly){libdunit::println(&alloc::format!("gui_server: shell font cache rejected {}",error));#[cfg(feature = "private-wing-dwm-cohort-fixture")] { pointer.wing_fatal=true; } return false;}
    if font.is_some() {
        libdunit::println("gui_server: shell font loaded (TTF)");
    } else {
        libdunit::println("gui_server: shell font unavailable — install a valid TrueType font");
    }

    shell.describe();

    // Session restore is gated by configuration and keyed by application ID.
    let mut session = Session::new(cfg.settings.session.restore);
    libdunit::println(&alloc::format!(
        "gui_server: session restore={} entries={}",
        cfg.settings.session.restore as u32,
        session.len()
    ));

    // Ping-pong scratch for the backdrop blur, sized for the largest blurred
    // region (panel / dock strip / menu) and allocated once.
    let panel_area = bw * ly.panel_h.max(0) as usize;
    let dock_area = ly.dock_w.max(0) as usize * bw.max(bh);
    let menu_area = ly.menu_w.max(0) as usize * (apps.launcher.len() * ly.menu_item_h.max(0) as usize);
    let scratch_len = panel_area.max(dock_area).max(menu_area).max(1);
    let mut blur_a: Vec<u32> = alloc::vec![0u32; scratch_len];
    let mut blur_b: Vec<u32> = alloc::vec![0u32; scratch_len];
    let mut blur_cache = window_painter::BlurCache::default();
    // Snapshot lower layers before painting an ARGB window frame.
    let mut win_backing: Vec<u32> = Vec::new();
    // Publish no client presentation until the desktop's persistent framebuffer,
    // wallpaper, assets, font cache and blur scratch are ready. A client may draw
    // again as soon as FRAME_DONE arrives; startup must not add these allocations
    // or their latency to that next frame. Mode changes prepare fresh resources
    // but never repeat the initial isolation/resize proof.
    if first_baseline.is_some() {
        *isolation_proven = crate::bringup::present_clients(
            server, clients, &apps, &skin, (bw,bh), pending_notifies, &mut pending_reload, transfers,
        );
    }

    // Build the window model from presented clients, tiling them if their slot
    // origins collide, and keeping the title bar on-screen.
    let animation_epoch = animation_time_ms().unwrap_or(0);
    let mut wins: Vec<Win> = Vec::new();
    let mut z: Vec<usize> = Vec::new();
    window_lifecycle::Environment {
        apps: &apps, policy: &policy, layout: &ly, skin: &skin, insets: &ins,
        screen: (bw, bh), now: animation_epoch,
    }.create_session(server, clients, &mut wins, &mut z, &session,
                     cfg.settings.scripts.enabled);

    if apps.self_test { desktop_probes::session(&mut session, &apps, &wins); }
    // Wait for a runtime window before announcing keyboard-input readiness.
    let initial_wins = wins.len();
    let mut prev_left = pointer.left;
    let mut prev_right = pointer.right;
    let mut drag: Option<Capture> = None;
    let resize_cursors = cursor::ResizeCursors::new();
    let mut pressed_win = pointer.captured_target.and_then(|target|
        wins.iter().position(|w| w.alive && w.target()==Some(target)));
    let mut input_focus: Option<usize> = None; // window under the pointer
    let mut pointer_modes=pointer_runtime::Runtime::default();
    pointer_modes.state.position=(pointer.state.x as i32,pointer.state.y as i32);
    let mut keyboard_lifecycle=core::mem::take(&mut pointer.keyboard);
    let mut last_lx = i32::MIN;
    let mut last_ly = i32::MIN;
    let mut ticks = 0u32;
    // Runtime app-launch: the launcher spawns fresh gui_client windows up to
    // `ly.max_windows`; `next_id` is the tint hint handed to each new client.
    let mut next_id = clients.len() as u32 + 1;
    // Launcher dropdown state. Toggled by the launcher glyph; any click either
    // selects a menu entry (spawn) or dismisses the menu.
    let mut menu_open = false;
    // Keyboard-highlighted launcher row (`cmd_mod`+Space opens the menu, then
    // Up/Down move this selection and Enter launches it). Reset to 0 on each open.
    let mut menu_sel: usize = 0;
    // Active workspace (0-based, concept §11). Only its windows composite and
    // take input; the panel switcher and newly-spawned windows follow it.
    let mut current_ws: usize = 0;
    // One-shot: announce on serial when a window first takes keyboard focus, so
    // headless tests know the compositor is ready to accept injected keystrokes.
    let mut input_ready_announced = false;
    // One-shot: emitted right after the FIRST composited frame is presented,
    // unconditionally (empty desktop or not). This is the clean-boot acceptance
    // marker — proof the desktop reached an interactive, presenting state.
    let mut desktop_ready_announced = false;
    let mut fx = shell.effects;
    // Shortcut policy is replaced on a valid reload.
    let mut shortcuts = cfg.settings.shortcuts;
    // Live window-switcher overlay state (armed by `switch_mod`+Tab, committed on
    // modifier release). Empty/inactive until the user (or the self-test) arms it.
    let mut switcher = Switcher::new();
    // One-shot latch so the config-gated switcher self-test drives exactly one
    // cycle (test.toml `[startup] self_test`), never on the real desktop.
    let mut switcher_st_done = false;
    let mut wg = cfg.settings.widgets;
    // Quick settings changes the live effect and widget flags.
    let mut quicksettings = cfg.settings.quicksettings;
    let mut qs_open = false;
    let mut active_qs_anchor=None;
    let mut qs_st_done = false;
    let mut notifications = cfg.settings.notifications;
    let mut notifs: Vec<Toast> = Vec::new();
    let mut notify_st_done = false;
    let mut notify_expired_logged = false;
    // Deliver notifications received before the session queue existed exactly once.
    for text in pending_notifies.drain(..) {
        notify_post(&mut notifs, &notifications, animation_epoch, &text);
        libdunit::println(&alloc::format!(
            "gui_server: client notify \"{}\" queued={} (enabled={})",
            text,
            notifs.len(),
            notifications.enabled as u32,
        ));
    }
    let mut shortcut_st_done = false;
    // Recycle waits for resize probes and then verifies that reaping frees spawn slots.
    let mut recycle_phase: u8 = 0; // 0=wait 1=draining 2=done
    let mut recycle_pre: usize = 0; // clients present when we closed them
    let mut recycle_deadline: u32 = 0; // tick budget for the drain to finish
    // Durations stay in milliseconds even when rendering misses a frame.
    let mut anim_duration_ms = if fx.anim { fx.anim_ms as u32 } else { 0 };
    let mut ws_switch_tick = animation_epoch;
    let mut menu_anim_tick = animation_epoch;
    let mut previous_animation_time = animation_epoch;
    let mut menu_was_open = false;

    // Report elapsed frame periods using the system uptime clock.
    let mut prev_uptime = 0u64;
    let mut prev_tick = 0u32;
    // Control messages can request reload while idle IPC service is running.
    let mut scene_epoch=0u64;
    let mut damage_cache=damage_runtime::Cache::new();
    let mut reload_requested = pending_reload;
    let mut reload_candidate:Option<(settings::Config,lua_policy::Preflight,alloc::boxed::Box<shell_runtime::Shell>,desktop_actions::LayoutInputs,usize,usize,usize)>=None;
    let mut menu_entries = apps.launcher.clone();
    let mut custom_menu_origin: Option<(i32,i32)> = None;
    let mut effects = window_effects::Effects::new();
    let mut boot_motion = lua_policy::MotionLoader::new(&cfg.settings.scripts);
    let mut motion_menu = false;
    let mut motion_ws = current_ws;
    let mut desktop_tracks=shell_motion::Tracks::default();
    let mut workspace_layer=desktop_motion::Layer::default();
    let mut menu_closed_at=0u64;
    let mut layout_inputs=desktop_actions::LayoutInputs::default();
    let mut min_cache=desktop_actions::Minima::new(&skin,&policy,&apps);
    let mut event_engine = lua_policy::EventEngine::new();
    event_engine.set_context(&shell.config,&apps,&policy);
    event_engine.set_desktop_widget_context(desktop_widgets.identities());
    let mut observed: Vec<(u32,bool,bool,WinState)> = Vec::new();
    let mut observed_ws = current_ws;
    let mut observed_focus = None;
    let mut observed_menu = false;
    let mut hovered_component=None;

    let mut scripts = cfg.settings.scripts;
    let mut lua_engine = lua_policy::Engine::new();
    let mut lua_requests = lua_policy::Requests::new();
    let mut lua_ease_out = false;
    let mut lua_expected: Vec<(u32, u32, u32)> = Vec::new();
    // Keep idle-service notifications until this frame applies the current policy.
    let mut notify_requests: Vec<alloc::string::String> = Vec::new();
    let mut shell_clicks: Vec<(u32,bool)> = Vec::new();
    let mut performance = performance::Profiler::new(
        cfg.diagnostics.performance || cfg.diagnostics.scanout_scene,
    );
    performance.configure_scanout(cfg.diagnostics.scanout_scene);
    let mut damage_trace = cfg.diagnostics.damage_trace;
    let mut presentation_pacing = frame_pacing::PresentationPacing::new();
    let mut pending_presentation = None;
    let mut render=cfg.render;
    loop {
        let frame_start=desktop_result!(pointer,frame_runtime::monotonic_ns(),"frame clock");
        #[cfg(feature="native-multi-surface")]
        server.tick(frame_start);
        performance.begin_work();
        performance.queues();
        let animation_clock = animation_time_ms();
        let animation_now = animation_clock.unwrap_or(previous_animation_time);
        // Finish client handshakes without blocking desktop rendering.
        let perf_pump = performance.stamp();
        // Idle pacing may already have drained an unmap. Do not revive its
        // old transfer focus/capture before this frame reconciles the Win.
        let mapped = |pid| clients.iter().any(|c| c.pid == pid && c.buffers.surface.frame.is_some() && !c.surface_lost);
        transfers.input(legacy_target_pid(clients,keyboard_lifecycle.current()).filter(|&pid| mapped(pid)),
            pressed_win.filter(|&wi| wins[wi].alive && pointer.state.left() && mapped(wins[wi].pid))
                .map(|wi| wins[wi].pid));
        for client in clients.iter(){transfers.peer(client.pid,client.features&gui_protocol_v1::wire::FEATURE_DATA_TRANSFER!=0);}
        transfers.tick(animation_now);
        if let Err(error)=pump_clients(server, clients, &mut reload_requested, &mut notify_requests, &mut performance,transfers,None){
            libdunit::println(&alloc::format!("gui_server: FAIL protocol pump {}",error));desktop_fatal!(pointer);
        }
        performance.finish(performance::Stage::Pump, perf_pump);
        retire_disconnected_multi(server,clients);
        if window_lifecycle::reconcile_surfaces(clients, &mut wins, &mut z, &mut drag,
            &mut pressed_win, &mut input_focus, &mut switcher, &mut keyboard_lifecycle,
            &mut pointer_modes, &mut effects, &mut session, &apps, animation_now) {
            last_lx = i32::MIN;
        }
        transfers.input(legacy_target_pid(clients,keyboard_lifecycle.current()), pressed_win
            .filter(|&wi| wins[wi].alive && pointer.state.left()).map(|wi| wins[wi].pid));

        // Validate the entire reload candidate before replacing live state.
        if let Some(result) = boot_motion.as_mut().and_then(lua_policy::MotionLoader::poll) {
            boot_motion = None;
            match result {
                Ok(profile) => {
                    libdunit::println(&alloc::format!("gui_server: Lua motion ready tracks={}", profile.len()));
                    effects.profile = profile;
                }
                Err(reason) => libdunit::println(&alloc::format!(
                    "gui_server: Lua motion rejected {reason}; native animation retained")),
            }
        }
        let mut ready_reload=None;
        if compact {
            // Editable Data profiles and reload requests do not alter this
            // deliberately closed installed proof.
            reload_requested = false;
        } else if reload_requested {
            reload_requested=false;
            let candidate=settings::load_config();
            reload_candidate=None;
            if !candidate.valid {ready_reload=Some((candidate,None,lua_policy::motion::Profile::default()));}
            else if wins.iter().any(|w|w.alive&&w.ws>=candidate.apps.workspaces){
                libdunit::println("gui_server: settings reload rejected (a removed workspace still contains windows)");
            }else{
                let mode=candidate.settings.display;
                let (cw,ch)=if mode!=applied_display&&mode.width!=0&&mode.height!=0{(mode.width as usize,mode.height as usize)}else{(bw,bh)};
                match shell_runtime::Shell::prepare(&candidate,cw,ch){
                    Err(e)=>libdunit::println(&alloc::format!("gui_server: shell reload rejected {e}")),
                    Ok(staged)=>{
                        let ws=current_ws.min(candidate.apps.workspaces.saturating_sub(1));
                        let cache=desktop_actions::Minima::candidate(&staged.visuals,&candidate.policy,&apps,&candidate.apps);
                        let mut inputs=desktop_actions::LayoutInputs::default();
                        inputs.read(&wins,ws,cw,ch,&staged.insets,&cache,&staged.layout);
                        match lua_policy::Preflight::new(&candidate.settings.scripts,inputs.width,inputs.height,ws,&inputs.minima){
                            Ok(probe)=>reload_candidate=Some((candidate,probe,alloc::boxed::Box::new(staged),inputs,ws,cw,ch)),
                            Err(reason)=>libdunit::println(&alloc::format!("gui_server: settings reload rejected (Lua preflight {}) — keeping last good",reason)),
                        }
                    }
                }
            }
        }
        if let Some((candidate,probe,staged,inputs,ws,cw,ch))=&mut reload_candidate {
            match probe.poll(|next,event|desktop_actions::lua_snapshot(next,event,&wins,&z,current_ws,&apps,&desktop_actions::GeometryContext{bounds:desktop_actions::geometry_bounds(bw,bh,&ins),minimum:&min_cache,captured:drag.map(Capture::window)})){
                lua_policy::PreflightPoll::Pending=>{},
                lua_policy::PreflightPoll::Ready=>{
                    let active=current_ws.min(candidate.apps.workspaces.saturating_sub(1));
                    let cache=desktop_actions::Minima::candidate(&staged.visuals,&candidate.policy,&apps,&candidate.apps);
                    let mut current=desktop_actions::LayoutInputs::default();
                    current.read(&wins,active,*cw,*ch,&staged.insets,&cache,&staged.layout);
                    if wins.iter().any(|w|w.alive&&w.ws>=candidate.apps.workspaces){
                        libdunit::println("gui_server: settings reload rejected (a removed workspace still contains windows)");reload_candidate=None;
                    }else if candidate.settings.scripts.enabled && (active!=*ws||current!=*inputs) {
                        reload_candidate=None;reload_requested=true;
                    }else{
                        ready_reload=reload_candidate.take().map(|(cfg,probe,s,_,_,_,_)|(cfg,Some(s),probe.motion));
                    }
                },
                lua_policy::PreflightPoll::Failed(reason)=>{libdunit::println(&alloc::format!("gui_server: settings reload rejected (Lua preflight {}) — keeping last good",reason));notify_post(&mut notifs,&notifications,animation_now,"Configuration reload rejected: Lua script failed. Previous desktop retained.");reload_candidate=None;}
            }
        }
        if let Some((ncfg,staged,profile))=ready_reload {
            let next_font=load_font_path(ncfg.settings.desktop.font.as_str());
            let next_shell=if let Some(staged)=staged {
                let mut shell=*staged;let layout=shell.layout;
                shell.prepare_text(next_font.as_ref(),&ncfg.apps,&layout).map(|_|shell)
            }else{Err(alloc::string::String::from("invalid config"))};
            if let Err(error) = &next_shell { libdunit::println(&alloc::format!("gui_server: shell reload rejected {}",error)); }
            let mut next_icon_theme = if ncfg.valid {
                load_icon_theme(ncfg.settings.desktop.icon_theme.as_str())
            } else { None };
            if !ncfg.valid || next_icon_theme.is_none() || next_shell.is_err() {
                // Retain the previous desktop when any resource fails validation.
                libdunit::println("gui_server: settings reload rejected (invalid config) — keeping last good");
            } else {
                // Re-enter with fresh display resources; clients retain placement below.
                let mut next_widgets=desktop_widgets_v2::DesktopWidgets::load(&ncfg);
                next_widgets.adopt_states(&desktop_widgets);
                desktop_widgets=next_widgets;
                widget_capture=None;
                if ncfg.settings.display != applied_display
                    && ncfg.settings.display.width != 0
                    && ncfg.settings.display.height != 0
                {
                    libdunit::println(
                        "gui_server: [display] changed on reload — re-entering session",
                    );
                    for win in &wins {
                        if let Some(client) = clients.iter_mut().find(|c| c.window_id == Some(win.id) && c.pid == win.pid) {
                            if !win.alive && !client.surface_suspended { continue; }
                            client.placement = Some(Placement { cx: win.cx, cy: win.cy, size: (win.sw, win.sh),
                                state: win.state, restore: win.restore, lua_floating: win.lua_floating, st_step: win.st_step,
                                minimized: win.minimized, ws: win.ws });
                        }
                    }
                    // These requests were received in the same IPC batch as the
                    // mode change. Keep them in the caller-owned queue until the
                    // next session can apply its notification policy.
                    pending_notifies.append(&mut notify_requests);
                    pointer.left = prev_left;
                    pointer.right = prev_right;
                    pointer.captured_target = pressed_win.filter(|&wi| !window_is_multi(clients,&wins[wi])).and_then(|wi| wins[wi].target());
                    cancel_multi_grab(server,clients);
                    pointer_modes.revoke(clients);
                    pointer.keyboard = keyboard_lifecycle;
                    performance.flush();
                    return true;
                }
                performance.configure(ncfg.diagnostics.performance || ncfg.diagnostics.scanout_scene);
                performance.configure_scanout(ncfg.diagnostics.scanout_scene);
                damage_trace = ncfg.diagnostics.damage_trace;
                render=ncfg.render;
                lua_engine.cancel();
                event_engine.cancel();
                let _=event_engine.submit(lua_policy::Event{name:"reload",window_id:0,target:0});
                let _=event_engine.submit(lua_policy::Event{name:"theme_change",window_id:0,target:0});
                lua_requests.reset();
                lua_expected.clear();
                scripts = ncfg.settings.scripts;
                lua_ease_out = false;
                for win in wins.iter_mut() {
                    if !scripts.enabled && win.state == WinState::Tiled {
                        set_window_state(
                            server,
                            clients,
                            win,
                            WinState::Floating,
                            bw,
                            bh,
                            &ly,
                            &ins,
                        );
                    }
                }
                theme = next_shell.as_ref().unwrap().palette;
                ly = next_shell.as_ref().unwrap().layout;
                fx = next_shell.as_ref().unwrap().effects;
                shortcuts = ncfg.settings.shortcuts;
                wg = ncfg.settings.widgets;
                // Close flyouts when replacing their policy.
                transfers.configure(ncfg.settings.transfers);
                quicksettings = ncfg.settings.quicksettings;
                qs_open = false;
                active_qs_anchor=None;
                notifications = ncfg.settings.notifications;
                session.set_restore(ncfg.settings.session.restore);
                // Re-resolve the config-driven widget set so a live edit that adds/
                // removes a widgets/<name>.toml (or flips its `enabled`) takes effect.
                desk_widgets = resolve_desk_widgets(&ncfg.settings.widgets);
                shell = next_shell.unwrap();
                skin=shell.visuals;
                scene_epoch=scene_epoch.wrapping_add(1);
                shell.describe();
                effects.clear();
                boot_motion = None;
                effects.profile = profile;
                motion_menu = menu_open;
                motion_ws = current_ws;
                desktop_tracks=shell_motion::Tracks::default();

                hovered_component=None;
                font = next_font;
                policy = ncfg.policy;
                keyboard_layout = ncfg.keyboard;
                libdunit::println(&alloc::format!("gui_server: keyboard text layout={}",keyboard_layout.layout()));
                for win in &mut wins {win.app=apps.apps.get(win.app as usize).and_then(|old|ncfg.apps.apps.iter().position(|new|new.id==old.id)).map(|index|index as u8).unwrap_or(u8::MAX);}
                for client in clients.iter_mut(){client.app=apps.apps.get(client.app as usize).and_then(|old|ncfg.apps.apps.iter().position(|new|new.id==old.id)).map(|index|index as u8).unwrap_or(u8::MAX);}
                apps = ncfg.apps;
                min_cache=desktop_actions::Minima::new(&skin,&policy,&apps);
                event_engine.set_context(&shell.config,&apps,&policy);
    event_engine.set_desktop_widget_context(desktop_widgets.identities());
                menu_entries = apps.launcher.clone();
                custom_menu_origin = None;
                // Refresh work-area insets with the shell configuration.
                panel_edge = ncfg.settings.panel.pos;
                ins = shell.insets;
                publish_screen_info(server, clients, bw, bh, &ins);
                anim_duration_ms = if fx.anim { fx.anim_ms as u32 } else { 0 };
                // Every Win caches its own title_h/border (used by outer/contains):
                // re-seed them so existing windows adopt the new geometry.
                for w in wins.iter_mut() {
                    if !w.is_popup() {
                        w.traffic_lights = ly.traffic_lights;
                        w.title_h = ly.title_h;
                        w.border = ly.border;
                    }
                }
                // Grow scratch space when the new layout needs it.
                let panel_area = bw * ly.panel_h.max(0) as usize;
                let dock_area = ly.dock_w.max(0) as usize * bw.max(bh);
                let menu_area =
                    ly.menu_w.max(0) as usize * (menu_entries.len() * ly.menu_item_h.max(0) as usize);
                let need = panel_area.max(dock_area).max(menu_area).max(1);
                if blur_a.len() < need {
                    blur_a.resize(need, 0);
                    blur_b.resize(need, 0);
                }
                wallpaper = load_wallpaper(ncfg.settings.desktop.wallpaper.as_str(), bw, bh, theme.desktop);

                logo=image_result(ncfg.settings.desktop.logo.as_str(),dunit_image::load(ncfg.settings.desktop.logo.as_str(),skin.logo_raster_size as u32,skin.logo_raster_size as u32));
                app_icons.clear();
                for entry in apps.apps.iter() {
                    app_icons.push(resolve_app_icon(entry.icon.as_str(), &mut next_icon_theme, (ly.dock_w + skin.icon_raster_padding).max(skin.icon_raster_min) as u32));
                }

                if current_ws >= apps.workspaces {
                    current_ws = apps.workspaces.saturating_sub(1);
                }
                // A live shortcut-policy change (switcher toggled off, or the
                // arming modifier swapped) must not leave a stale overlay armed.
                switcher.cancel();
                libdunit::println("gui_server: settings reloaded (config changed)");
            }
        }


        // Apply notification requests after reload so they use the new policy.
        for text in notify_requests.drain(..) {
            notify_post(&mut notifs, &notifications, animation_now, &text);
            libdunit::println(&alloc::format!(
                "gui_server: client notify \"{}\" queued={} (enabled={})",
                text,
                notifs.len(),
                notifications.enabled as u32,
            ));
        }

        #[cfg(feature = "private-wing-dwm-cohort-fixture")]
        if let Some(lease)=pointer.wing_lease.as_mut() { lease.poll(server,desktop_ready_announced); }
        window_lifecycle::reap(server, clients, &mut wins, &mut z, &mut drag,
            &mut pressed_win, &mut input_focus, &mut switcher, transfers, &apps,
            #[cfg(feature = "private-viewer-fixture")]
            pointer.viewer_lease.as_mut(),
            #[cfg(feature = "private-wing-dwm-cohort-fixture")]
            pointer.wing_lease.as_mut(),
        );

        window_lifecycle::Environment {
            apps: &apps, policy: &policy, layout: &ly, skin: &skin, insets: &ins,
            screen: (bw, bh), now: animation_now,
        }.update(server, clients, &mut wins, &mut z, &mut session, scripts.enabled);
        related_surface::sync(&mut wins,&mut z,&effects,animation_now,bw,bh,&ins);

        if apps.self_test {
            desktop_probes::resize(server, clients, &mut wins, bw, bh, &ly, &ins, frame_start);
        }

        if apps.self_test && !switcher_st_done && shortcuts.switcher {
            switcher_st_done = desktop_probes::switcher(&mut switcher, &mut wins, &mut z, current_ws);
        }

        if apps.self_test && !notify_st_done && notifications.enabled {
            desktop_probes::notification(&mut notifs, &notifications, animation_now);
            notify_st_done = true;
        }

        if apps.self_test && !qs_st_done && quicksettings.enabled {
            desktop_probes::quicksettings(&mut fx, &mut wg);
            qs_st_done = true;
        }

        if apps.self_test && !shortcut_st_done {
            desktop_probes::shortcuts(&shortcuts, &apps, &mut current_ws);
            shortcut_st_done = true;
        }

        // Recycle only after every startup window has completed its resize probe.
        if apps.self_test {
            match recycle_phase {
                0 => {
                    let live: Vec<usize> =
                        (0..wins.len()).filter(|&i| wins[i].alive).collect();
                    let all_settled =
                        !live.is_empty() && live.iter().all(|&i| wins[i].st_step == 3);
                    // Let the ARGB composition proof finish before closing all windows.
                    if all_settled && *argb_blit_logged && !clients.is_empty() {
                        recycle_pre = clients.len();
                        for &wi in &live {
                            if !window_is_multi(clients,&wins[wi]) {
                                effects.start(&wins[wi],&back,bw,bh,wins[wi].outer(),animation_now,anim_duration_ms,
                                    animation::Effect::Fade,animation::Easing::ease_out(),true,
                                    &window_effects::PaintStyle{visuals:&skin,theme:&theme,layout:&ly,effects:&fx,font:font.as_ref(),apps:&apps});
                                wins[wi].alive = false;
                            }
                            request_window_close(server, clients, &wins[wi]);
                        }
                        recycle_deadline = ticks.saturating_add(600); // ~10s budget
                        recycle_phase = 1;
                        libdunit::println(&alloc::format!(
                            "gui_server: recycle self-test closing {} windows (clients={})",
                            live.len(),
                            recycle_pre,
                        ));
                    }
                }
                1 => {
                    // A freed client slot must allow another launch.
                    if clients.len() < recycle_pre {
                        let free_before = clients.len();
                        let mut reopened = 0usize;
                        while try_launch(
                            server,
                            clients,
                            &apps,
                            0, // first registered app (config order, not a hardcoded id)
                            current_ws,
                            &mut next_id,
                            ly.max_windows,
                            &mut notifs,
                            &notifications,
                            animation_now,
                        ) {
                            reopened += 1;
                            if reopened >= ly.max_windows {
                                break; // safety: never loop past the cap
                            }
                        }
                        libdunit::println(&alloc::format!(
                            "gui_server: recycle self-test reaped_to={} reopened={} {} (ceiling lifted)",
                            free_before,
                            reopened,
                            if reopened > 0 { "ok" } else { "FAIL" },
                        ));
                        recycle_phase = 2;
                    } else if ticks >= recycle_deadline {
                        libdunit::println(&alloc::format!(
                            "gui_server: FAIL recycle self-test drain stalled clients={} pre={}",
                            clients.len(),
                            recycle_pre,
                        ));
                        recycle_phase = 2;
                    }
                }
                _ => {}
            }
        }

        for commit in effects.take_geometry_commits(&wins,animation_now) {
            if let Some(w)=wins.iter_mut().find(|w|w.shell_id()==commit.window_id) {
                w.cx=commit.cx;w.cy=commit.cy;
                if w.sw!=commit.width||w.sh!=commit.height {
                    w.sw=commit.width;w.sh=commit.height;w.desired_size=Some((commit.width,commit.height));
                    reconfigure_client(server,clients,w,commit.width as u32,commit.height as u32,1);}
            }
        }
        shell.advance(animation_now);
        ins=shell.insets;
        send_screen_updates(server, clients);
        let perf_input = performance.stamp();
        // Route every queued transition in order, bounded independently of
        // queue refill. A stationary pass still reconciles moved window geometry.
        shell_clicks.clear();
        sync_keyboard_focus(server,&mut pointer_modes,&mut keyboard_lifecycle,clients,&wins,&z,current_ws,menu_open||qs_open||switcher.active||shell.commands_open(),pointer.modifiers);
        if pointer_modes.take_cancelled(){drag=None;pressed_win=None;input_focus=None;last_lx=i32::MIN;}
        let pointer_focus = if transfers.active().is_some()||drag.is_some(){None}else{legacy_target_pid(clients,keyboard_lifecycle.current())};
        pointer_modes.service(clients,pointer_focus);
        if pointer_modes.take_cancelled(){drag=None;pressed_win=None;input_focus=None;last_lx=i32::MIN;}
        pointer_modes.state.bound(pointer_modes.bounds(&wins,(bw,bh)));
        let mut batch=frame_pacing::InputBatch::new();
        let mut pointer_sample=desktop_result!(pointer,batch.next(||libdunit::pointer::read_with_motion(pointer.input)),"pointer queue read");
        let (mx,my,wx,wy,qs_applet,qs_edge)=loop {
        let mut m = pointer.state;
        m.wheel = 0;
        let sample = pointer_sample.take().expect("input batch always starts with a record or stationary pass");
        let stationary = matches!(&sample, frame_pacing::PointerSample::Stationary);
        match sample {
            frame_pacing::PointerSample::Queued(sample) => {
                pointer.modifiers = sample.modifiers as u8;
                pointer.relative = sample.relative;
                let event = sample.event;
                performance.pointer(event.wheel, event.flags & libdunit::pointer::LOST_BEFORE != 0);
                m = libdunit::MouseState { x: event.x, y: event.y,
                    buttons: event.buttons, wheel: event.wheel };
                if event.flags & libdunit::pointer::LOST_BEFORE != 0 {
                    pointer_modes.revoke(clients);
                    cancel_multi_grab(server,clients);
                    // A new owner or an overrun has no trustworthy press history.
                    // Leave cancels client presses/selection without activation.
                    for wi in [pressed_win, input_focus.filter(|wi| Some(*wi) != pressed_win)].into_iter().flatten() {
                        if wins[wi].alive { send_window_pointer(server,clients,&wins[wi],IN_LEAVE,0,0, 0, pointer.modifiers); }
                    }
                    transfers.cancel();
                    drag = None;
                    pressed_win = None;
                    input_focus = None;
                    last_lx = i32::MIN;
                    prev_left = m.left();
                    prev_right = m.right();
                }
                if pointer_modes.hidden() && !sample.relative { pointer_modes.revoke(clients); }
                let bounds=pointer_modes.bounds(&wins,(bw,bh));
                let (x,y)=pointer_modes.state.sample((event.x as i32,event.y as i32),(sample.dx,sample.dy),sample.relative,bounds);
                m.x=x.max(0) as u32;m.y=y.max(0) as u32;
                if pointer_modes.hidden() && (sample.dx!=0||sample.dy!=0) {
                    if let Some(pid)=pointer_modes.owner(){send_pointer(clients,pid,gui_protocol_v1::control::IN_RELATIVE,sample.dx,sample.dy,m.buttons as u8,pointer.modifiers);}
                }
            }
            frame_pacing::PointerSample::Stationary => {
                if pointer_modes.owner().is_some(){m.x=pointer_modes.state.position.0.max(0) as u32;m.y=pointer_modes.state.position.1.max(0) as u32;}
            },
        }
        // A live modeset can shrink bounds while old events remain queued.
        m.x = m.x.min(bw.saturating_sub(1) as u32);
        m.y = m.y.min(bh.saturating_sub(1) as u32);
        pointer.state = m;
        let mx = m.x as i32;
        let my = m.y as i32;
        transfers.position(mx,my);
        let workspace_input=desktop_tracks.sample(desktop_motion::WORKSPACE,(0,0,bw as i32,bh as i32),animation_now);
        let (wx,wy)=desktop_motion::logical_point(workspace_input.rect,mx,my,bw,bh);
        let left = m.left();
        let mut press = left && !prev_left;
        let release = !left && prev_left;
        let right = m.right();
        let mut rpress = right && !prev_right;
        // A modal can map while its owner held a pointer/WM capture.
        // Revoke only a now-blocked capture before routing any new edges.
        if drag.is_some_and(|d|related_surface::modal_blocker(&wins,&z,d.window()).is_some()){drag=None;}
        if pressed_win.is_some_and(|i|related_surface::modal_blocker(&wins,&z,i).is_some()){
            pressed_win=None;cancel_multi_grab(server,clients);transfers.end_press();
        }
        // A held native surface grab owns subsequent button edges even when
        // the cursor has crossed into a sibling or onto compositor controls.
        if let Some(wi)=multi_grab_window(server,clients,&wins) {
            if wins[wi].ws!=current_ws || related_surface::modal_blocker(&wins,&z,wi).is_some() { cancel_multi_grab(server,clients); }
            else {
                let (x,y)=effects.input_geometry(&wins[wi],animation_now).content_position(wx,wy);
                if press {send_window_pointer(server,clients,&wins[wi],IN_DOWN,x,y,0,pointer.modifiers);pressed_win=Some(wi);press=false;}
                if rpress {send_window_pointer(server,clients,&wins[wi],IN_DOWN,x,y,1,pointer.modifiers);rpress=false;}
            }
        } else if server.pointer_grab().is_some() {cancel_multi_grab(server,clients);}
        if (press||rpress) && related_surface::dismiss_outside(server,clients,&wins,&z,&effects,animation_now,current_ws,wx,wy,press,&skin,&theme,&fx) {
            press=false;rpress=false;
        }
        if (press||rpress) && !menu_open&&!qs_open&&!switcher.active&&!shell.commands_open()&&!shell.contains(mx,my)
            && related_surface::block_press(server,clients,&wins,&mut z,&effects,animation_now,current_ws,wx,wy,press,&skin,&theme,&fx) {
            press=false;rpress=false;
        }
        if press {if let Some(target)=shell.event_target(mx,my){shell_clicks.push(target);}}
        desktop_widgets.reflow(bw,bh,&ins);
        if wg.enabled && !desktop_widgets.empty() {desktop_widgets.refresh(animation_now,animation_clock.is_some());}
        // Widgets are below clients and shell overlays. Exact window mask and
        // live workspace geometry decide whether this input can reach them.
        let widget_input=wg.enabled && !pointer_modes.hidden() && !menu_open && !qs_open
            && !switcher.active && !shell.commands_open() && !shell.contains(mx,my)
            && notifs.is_empty() && drag.is_none() && transfers.active().is_none()
            && !desktop_motion::changed(&workspace_input,bw,bh);
        let unobscured=widget_input && !z.iter().rev().any(|&wi|{
            let w=&wins[wi];w.alive && !w.minimized && w.ws==current_ws &&
                !effects.covers(w.shell_id(),animation_now) &&
                window_painter::accepts_point(&effects,w,animation_now,&theme,&fx,wx,wy,false)
        });
        let widget_hit=if unobscured {desktop_widgets.hit(wx,wy,&fx,skin.glass_material())}else{None};
        desktop_widgets.set_hover(widget_hit);
        desktop_widgets.set_pointer(unobscured.then_some((wx,wy)),&fx,skin.glass_material());
        if !left || !wg.enabled || menu_open || qs_open || switcher.active || shell.commands_open()
            || drag.is_some() || transfers.active().is_some() || pointer_modes.hidden() {
            widget_capture=None;
        }else if let Some(hit)=widget_capture{
            if hit.slider{let _=desktop_widgets.activate(hit,wx);}
        }


        // Recompute shell anchors after a live layout change.
        let panel_rect = panel_strip(&ly, &ins, panel_edge, bw, bh);

        let raw_menu_org=custom_menu_origin.unwrap_or_else(||menu_origin(&ly,panel_edge,panel_rect,menu_entries.len()as i32));
        let menu_view=desktop_tracks.sample(desktop_motion::LAUNCHER,(raw_menu_org.0,raw_menu_org.1,ly.menu_w,(menu_entries.len().max(1)as i32)*ly.menu_item_h),animation_now);
        let menu_org=(menu_view.rect.0,menu_view.rect.1);
        let mut menu_ly=ly;menu_ly.menu_w=menu_view.rect.2;menu_ly.menu_item_h=(menu_view.rect.3/menu_entries.len().max(1)as i32).max(1);
        // Anchor the quick-settings flyout to its configured panel cell.
        let (qs_applet,qs_edge)=active_qs_anchor.or_else(||shell.first_quicksettings_anchor()).unwrap_or(((0,0,0,0),panel_edge));
        let in_shell = |x: i32, y: i32| shell.contains(x,y);

        sync_keyboard_focus(server,&mut pointer_modes,&mut keyboard_lifecycle,clients,&wins,&z,current_ws,menu_open||qs_open||switcher.active||shell.commands_open(),pointer.modifiers);
        if pointer_modes.take_cancelled(){drag=None;pressed_win=None;input_focus=None;last_lx=i32::MIN;}

        // --- Right-button press: forward to the content window under the cursor
        // as IN_DOWN with button=1 (context-menu trigger). Panel/dock/title are
        // shell-owned and ignore the right button; a right-click there is a no-op.
        if rpress && drag.is_none() && !menu_open && !qs_open && !in_shell(mx, my) {
            let mut zi = z.len();
            while zi > 0 {
                zi -= 1;
                let wi = z[zi];
                if wins[wi].alive && wins[wi].ws == current_ws && !wins[wi].minimized && !effects.covers(wins[wi].shell_id(),animation_now) && window_painter::accepts_point(&effects, &wins[wi], animation_now, &theme, &fx, wx, wy, true) {
                    if related_surface::modal_blocker(&wins,&z,wi).is_some(){break;}
                    z.retain(|&i| i != wi);
                    z.push(wi);
                    sync_keyboard_focus(server,&mut pointer_modes,&mut keyboard_lifecycle,clients,&wins,&z,current_ws,false,pointer.modifiers);
                    if pointer_modes.take_cancelled(){drag=None;pressed_win=None;input_focus=None;last_lx=i32::MIN;}
                    let (x,y)=effects.input_geometry(&wins[wi],animation_now).content_position(wx,wy);send_window_pointer(server,clients,&wins[wi],IN_DOWN,x,y, 1, pointer.modifiers);
                    break;
                }
            }
        }

        // --- Button press edge: menu first, then panel, then windows ---
        if press && menu_open {
            // The dropdown is open: a click on an entry spawns that app; any
            // other click just dismisses the menu. Either way the menu closes
            // and the click is consumed (never reaches a window).
            let mut chosen: Option<usize> = None;
            let mask = corner_clip::Shape::new(menu_view.rect,menu_view.radius.unwrap_or(fx.menu_radius()));
            for i in 0..menu_entries.len() {
                let r = menu_item_rect(&menu_ly, menu_org, i as i32);
                if mask.contains(mx,my) && in_rect(r, mx, my) {
                    chosen = Some(i);
                    break;
                }
            }
            menu_open = false;
            if let Some(i) = chosen {
                if let Some(ri) = menu_entries.get(i).copied() {
                    #[cfg(feature = "private-wing-dwm-cohort-fixture")]
                    try_launch_wing(server,clients,&apps,ri,current_ws,&mut next_id,
                        ly.max_windows,&mut notifs,&notifications,animation_now,pointer.wing_lease.as_mut());
                    #[cfg(not(feature = "private-wing-dwm-cohort-fixture"))]
                    try_launch(
                        server, clients, &apps, ri, current_ws, &mut next_id,
                        ly.max_windows, &mut notifs, &notifications, animation_now,
                    );
                }
            }
        } else if press && qs_open {
            // Toggle the same effect and widget flags used by painting.
            let flyout = qs_flyout_rect(&ly, &skin, qs_edge, qs_applet, quicksettings.tiles, bw, bh);
            if in_rect(qs_row_rect(&ly, &skin, flyout, 0, quicksettings.tiles), mx, my) {
                fx.blur = !fx.blur;
                libdunit::println(&alloc::format!("gui_server: quicksettings blur={}", fx.blur as u32));
            } else if in_rect(qs_row_rect(&ly, &skin, flyout, 1, quicksettings.tiles), mx, my) {
                wg.enabled = !wg.enabled;
                libdunit::println(&alloc::format!("gui_server: quicksettings widgets={}", wg.enabled as u32));
            } else if quicksettings.tiles {
                let app = if in_rect(qs_row_rect(&ly,&skin,flyout,2,true),mx,my) { Some("gui_stat") }
                    else if in_rect(qs_row_rect(&ly,&skin,flyout,3,true),mx,my) { Some("gui_settings") }
                    else { None };
                if let Some(id)=app.and_then(|id|apps.apps.iter().position(|a|a.id==id)) {
                    try_launch(server,clients,&apps,id,current_ws,&mut next_id,ly.max_windows,
                        &mut notifs,&notifications,animation_now);
                }
            }
            qs_open = false;
        } else if press && shell.contains(mx,my) {
            if let Some(action) = shell.click(mx,my,&apps) {
                match action {
                    shell_runtime::Action::Launcher(ids,anchor,edge) => {
                        menu_entries = ids;
                        custom_menu_origin = Some(menu_origin(&ly,edge,anchor,menu_entries.len() as i32));
                        menu_open = true; menu_sel = 0; qs_open = false;
                    }
                    shell_runtime::Action::Workspace(ws) => {
                        if current_ws != ws { ws_switch_tick = animation_now; } current_ws = ws;
                    }
                    shell_runtime::Action::QuickSettings(anchor,edge)=>{active_qs_anchor=Some((anchor,edge));qs_open=!qs_open;menu_open=false;},
                    shell_runtime::Action::Group(index,anchor) => shell.open_group(index,anchor,bw,bh),
                    shell_runtime::Action::Command(command) => {
                        if let Ok(action)=settings::policy::action(&command,&apps){desktop_actions::run(action,&mut desktop_actions::Context{session:&mut session,policy:&policy,server,clients,wins:&mut wins,z:&mut z,apps:&apps,shell:&shell,effects:&mut effects,back:&back,bw,bh,now:animation_now,duration:if animation_clock.is_some(){anim_duration_ms}else{0},theme:&theme,ly:&ly,fx:&fx,font:font.as_ref(),ws:&mut current_ws,ws_tick:&mut ws_switch_tick,menu:&mut menu_open,menu_sel:&mut menu_sel,entries:&mut menu_entries,next_id:&mut next_id,notifs:&mut notifs,notifications:&notifications,lua_requests:&mut lua_requests});}
                    }
                    shell_runtime::Action::App(ri) => {
                        let running=(0..wins.len()).rev().find(|&wi|wins[wi].alive&&!wins[wi].is_related()&&wins[wi].app as usize==ri);
                        if let Some(wi)=running {
                            if current_ws!=wins[wi].ws {ws_switch_tick=animation_now;current_ws=wins[wi].ws;}
                            if wins[wi].minimized {
                                effects.restore(&wins[wi],animation_now,anim_duration_ms);
                                wins[wi].minimized=false;
                                libdunit::println(&alloc::format!("gui_server: restored pid={}",wins[wi].pid));
                            }
                            raise_window(&mut z,wi);
                        } else {launch_from_direct_input!(pointer;
                            server,clients,&apps,ri,current_ws,&mut next_id,ly.max_windows,&mut notifs,&notifications,animation_now);}

                    }
                }
            }
        } else if press && widget_hit.is_some() {
            if let Some(hit)=widget_hit {
                if hit.slider {widget_capture=Some(hit);}
                if scripts.enabled {shell_clicks.push((hit.target,true));}
                if let Some(command)=desktop_widgets.activate(hit,wx) {
                    desktop_actions::run(command,&mut desktop_actions::Context{
                        session:&mut session,policy:&policy,server,clients,wins:&mut wins,z:&mut z,
                        apps:&apps,shell:&shell,effects:&mut effects,back:&back,bw,bh,now:animation_now,
                        duration:if animation_clock.is_some(){anim_duration_ms}else{0},theme:&theme,
                        ly:&ly,fx:&fx,font:font.as_ref(),ws:&mut current_ws,ws_tick:&mut ws_switch_tick,
                        menu:&mut menu_open,menu_sel:&mut menu_sel,entries:&mut menu_entries,
                        next_id:&mut next_id,notifs:&mut notifs,notifications:&notifications,lua_requests:&mut lua_requests});
                }
                libdunit::println(&alloc::format!("gui_server: desktop widget clicked target={} revision={}",hit.target,desktop_widgets.revision()));
            }
        } else if press {
            let mut hit: Option<usize> = None;
            let mut zi = z.len();
            while zi > 0 {
                zi -= 1;
                let wi = z[zi];
                if wins[wi].alive && wins[wi].ws == current_ws && !wins[wi].minimized && !effects.covers(wins[wi].shell_id(),animation_now) && window_painter::accepts_point(&effects, &wins[wi], animation_now, &theme, &fx, wx, wy, false) {
                    hit = Some(wi);
                    break;
                }
            }
            if let Some(wi)=hit.filter(|&i|related_surface::modal_blocker(&wins,&z,i).is_none()) {
                let visible=effects.input_geometry(&wins[wi],animation_now);
                let visual=effects.logical_geometry(&wins[wi],animation_now);
                effects.cancel_geometry(wins[wi].shell_id());
                if !wins[wi].is_related()&&(visual.sw,visual.sh)!=(wins[wi].sw,wins[wi].sh){wins[wi].desired_size=Some((visual.sw,visual.sh));reconfigure_client(server,clients,&wins[wi],visual.sw as u32,visual.sh as u32,1);}
                wins[wi].cx=visual.cx;wins[wi].cy=visual.cy;wins[wi].sw=visual.sw;wins[wi].sh=visual.sh;
                // Raise: move wi to the top of the z-order.
                z.retain(|&i| i != wi);
                z.push(wi);
                related_surface::sync(&mut wins,&mut z,&effects,animation_now,bw,bh,&ins);
                if visible.in_close(wx, wy, &skin) {
                    if !window_is_multi(clients,&wins[wi]) {
                        effects.start(&wins[wi],&back,bw,bh,wins[wi].outer(),animation_now,anim_duration_ms,
                            animation::Effect::Fade,animation::Easing::ease_out(),true,
                            &window_effects::PaintStyle{visuals:&skin,theme:&theme,layout:&ly,effects:&fx,font:font.as_ref(),apps:&apps});
                        wins[wi].alive = false;
                    }
                    let target=related_surface::close_target(&wins,&z,wi);
                    request_window_close(server, clients, &wins[target]);
                    drag = None;
                    // Remember where it was before it goes away, so reopening the
                    // app restores its last geometry.
                    session_remember(&mut session, &apps, &wins[wi]);
                    session.persist();
                } else if visible.in_min(wx, wy, &skin) {
                    // Minimize: drop it from compositing/input; the dock task
                    // switcher restores it on click.
                    let (target,edge)=shell.dock_target(wins[wi].app as usize).unwrap_or(((bw as i32/2,bh as i32-1,1,1),animation::Edge::Bottom));
                    effects.minimize(&wins[wi],&back,bw,bh,target,edge,animation_now,anim_duration_ms,
                        &window_effects::PaintStyle{visuals:&skin,theme:&theme,layout:&ly,effects:&fx,font:font.as_ref(),apps:&apps});
                    if let Some(name)=policy.for_app(apps.apps.get(wins[wi].app as usize).map(|a|a.id.as_str()).unwrap_or("")).animation {
                        let (effect,easing)=window_effects::preset(&name,wins[wi].outer(),target);effects.configure(wins[wi].shell_id(),effect,anim_duration_ms,easing,animation_now);
                    }
                    wins[wi].minimized = true;
                    drag = None;
                } else if visible.in_max(wx, wy, &skin) {
                    // Maximize and restore share the client reconfiguration path.
                    toggle_maximize(server, clients, &mut wins[wi], bw, bh, &ly, &ins);
                    effects.transition(&wins[wi], Some(visible.outer()), animation_now,
                        animation_clock.is_some() && anim_duration_ms != 0);
                    drag = None;
                    // Persist the new maximize state (with the preserved floating
                    // rect) so a reopen restores it in the same state.
                    session_remember(&mut session, &apps, &wins[wi]);
                    session.persist();
                } else if let Some(edges) = wins[wi].resize_edges(wx, wy, &skin) {
                    wins[wi].lua_floating = true;
                    wins[wi].motion = None;
                    drag = Some(Capture::Resize {
                        window: wi, origin: wins[wi].outer(), pointer: (wx, wy), edges,
                    });
                } else if !wins[wi].is_related() && wins[wi].in_title(wx, wy) {
                    if scripts.enabled { wins[wi].lua_floating = true; }
                    drag = Some(begin_window_move(server, clients, &mut wins[wi], wi,
                                                  (wx, wy), (bw, bh), &ly, &ins));
                } else if wins[wi].in_content(wx, wy) {
                    // Click landed on client content: forward it to the client.
                    sync_keyboard_focus(server,&mut pointer_modes,&mut keyboard_lifecycle,clients,&wins,&z,current_ws,false,pointer.modifiers);
                    if pointer_modes.take_cancelled(){drag=None;input_focus=None;last_lx=i32::MIN;}
                    let (x,y)=effects.input_geometry(&wins[wi],animation_now).content_position(wx,wy);send_window_pointer(server,clients,&wins[wi],IN_DOWN,x,y, 0, pointer.modifiers);
                    transfers.begin_press(wins[wi].pid,mx,my);
                    pressed_win = Some(wi);
                }
            }
        }
        if let Some(capture) = drag {
            let wi = capture.window();
            if !wins[wi].alive || wins[wi].minimized || wins[wi].ws != current_ws {
                drag = None;
            } else {
                // Apply the release packet's position before persisting the result.
                let minimum = window_minimum(&wins[wi], &skin, &policy, &apps);
                advance_window_capture(server, clients, &mut wins[wi], capture,
                                       (wx, wy), (bw, bh), &ins, minimum);
                if !left {
                    // Report only a completed WM-owned titlebar drag. Client
                    // pointer input, application grabs and edges are untouched.
                    if scripts.enabled&&!scripts.events.as_str().is_empty(){
                        if let Some(direction)=capture.gesture((wx,wy)){
                            let event=lua_policy::Event{name:"gesture",window_id:wins[wi].shell_id(),target:direction};
                            if let Err(e)=event_engine.submit(event){libdunit::println(&alloc::format!("gui_server: Lua gesture rejected {e}"));}
                        }
                    }
                    session_remember(&mut session, &apps, &wins[wi]);
                    session.persist();
                    drag = None;
                }
            }
        }

        sync_keyboard_focus(server,&mut pointer_modes,&mut keyboard_lifecycle,clients,&wins,&z,current_ws,menu_open||qs_open||switcher.active||shell.commands_open(),pointer.modifiers);
        if pointer_modes.take_cancelled(){drag=None;pressed_win=None;input_focus=None;last_lx=i32::MIN;}

        // A parent moved or hidden by a shell action is reflected before the
        // next hit-test, not merely when painting the eventual frame.
        related_surface::sync(&mut wins,&mut z,&effects,animation_now,bw,bh,&ins);
        // --- Pointer focus + motion routed to the topmost content window ---
        let cur = if drag.is_some() || shell.contains(mx,my) || menu_open || qs_open {
            None
        } else {
            let mut c = None;
            let mut zi = z.len();
            while zi > 0 {
                zi -= 1;
                let wi = z[zi];
                if wins[wi].alive && wins[wi].ws == current_ws && !wins[wi].minimized && !effects.covers(wins[wi].shell_id(),animation_now) && window_painter::accepts_point(&effects, &wins[wi], animation_now, &theme, &fx, wx, wy, true) {
                    c = Some(wi);
                    break;
                }
            }
            c
        };
        // Preserve the existing client's implicit button grab until a real
        // transfer takes it over, including a first movement outside its window.
        let cur=multi_grab_window(server,clients,&wins).or(if left&&!transfers.dragging(){pressed_win.filter(|wi|wins[*wi].alive).or(cur)}else{cur});
        let cur=pointer_modes.owner().and_then(|pid|wins.iter().position(|w|w.pid==pid&&w.alive)).or(cur);
        let cur=cur.filter(|&wi|related_surface::modal_blocker(&wins,&z,wi).is_none());
        let same_target = cur == input_focus;
        if !same_target {
            if let Some(old) = input_focus {
                if wins[old].alive {
                    send_window_pointer(server,clients,&wins[old], IN_LEAVE, 0, 0, 0, pointer.modifiers);
                }
            }
            input_focus = cur;
            last_lx = i32::MIN; // force the next motion to be delivered
        }
        if transfers.dragging() {
            let hit=cur.map(|wi|{let (x,y)=effects.input_geometry(&wins[wi],animation_now).content_position(wx,wy);(wins[wi].pid,x,y)});
            let opener=shell.app_at(mx,my).filter(|index|apps.apps.get(*index).is_some_and(|entry|!entry.open_formats.is_empty()));
            if let Some(index)=opener{transfers.pointer_opener(index,&apps.apps[index].open_formats,transfers.action(pointer.modifiers),animation_now);}
            else{transfers.pointer(hit,transfers.action(pointer.modifiers),animation_now);}
        }
        if let Some(wi) = cur.filter(|_| !transfers.dragging()) {
            let win = &wins[wi];
            let point = effects.input_geometry(win, animation_now).content_position(wx, wy);
            if !pointer_modes.hidden() && frame_pacing::forward_pointer_move(
                (last_lx, last_ly), point, stationary && same_target,
                win.desired_size, (win.surface_w, win.surface_h),
                || clients.iter().find(|c| c.pid == win.pid).is_some_and(|c| {
                    c.features & gui_protocol_v1::wire::FEATURE_INPUT_LIFECYCLE != 0
                }),
            ) {
                send_window_pointer(server,clients,win, IN_MOVE, point.0, point.1, 0, pointer.modifiers);
                (last_lx, last_ly) = point;
            }
        }

        // --- Button release: deliver UP to the window that captured the press ---
        if release {
            if transfers.dragging(){
                if let Some(wi)=transfers.active().and_then(|(_,_,target,_)|target).and_then(|pid|wins.iter().position(|w|w.pid==pid&&w.alive)){
                    raise_window(&mut z,wi);
                    sync_keyboard_focus(server,&mut pointer_modes,&mut keyboard_lifecycle,clients,&wins,&z,current_ws,false,pointer.modifiers);
                    if pointer_modes.take_cancelled(){drag=None;input_focus=None;last_lx=i32::MIN;}
                }
                transfers.drop_pointer(animation_now);
                while let Some((index,id))=transfers.take_launch(){
                    let launched=try_launch(server,clients,&apps,index,current_ws,&mut next_id,ly.max_windows,&mut notifs,&notifications,animation_now);
                    let pid=if launched{clients.last().map(|client|client.pid)}else{None};
                    transfers.launch_result(id,pid,animation_now);
                }
            }
            else if let Some(wi) = pressed_win {
                if wins[wi].alive && related_surface::modal_blocker(&wins,&z,wi).is_none() {
                    let (x,y)=effects.input_geometry(&wins[wi],animation_now).content_position(wx,wy);send_window_pointer(server,clients,&wins[wi],IN_UP,x,y, 0, pointer.modifiers);
                }
            }
            pressed_win = None;
            transfers.end_press();
        }
        if prev_right && !right {release_window_right(server,clients);}
        prev_left = left;
        prev_right = right;


        related_surface::sync(&mut wins,&mut z,&effects,animation_now,bw,bh,&ins);
        let focused = keyboard_window(&wins,&z,current_ws);

        // --- Mouse wheel: forward the tick's scroll delta to the focused window
        // as IN_SCROLL (delta in `lx`). Clients that don't scroll ignore it; the
        // terminal uses it to move through its scrollback history.
        if m.wheel != 0 {
            let hit=cur.map(|wi|(&wins[wi],effects.input_geometry(&wins[wi],animation_now).content_position(wx,wy)));
            send_window_scroll(server,clients,focused.map(|wi|&wins[wi]),hit,m.wheel,pointer.modifiers);
        }

        pointer_sample=desktop_result!(pointer,batch.next(||libdunit::pointer::read_with_motion(pointer.input)),"pointer queue read");
        if pointer_sample.is_none(){break (mx,my,wx,wy,qs_applet,qs_edge);}
        };
        let focused=keyboard_window(&wins,&z,current_ws);

        // Old clients receive cooked makes; negotiated clients also receive paired releases.
        if focused.is_some() && wins.len() > initial_wins && !input_ready_announced {
            libdunit::println("gui_server: desktop input ready");
            input_ready_announced = true;
        }
        while let Some(ev) = pointer.pending_key.take().or_else(libdunit::get_key_event) {
            performance.key();
            // cmd_mod is configured desktop policy, Escape is its release action.
            if ev.pressed && ev.scancode==SC_ESC && ev.mods&shortcuts.cmd_mod.mask()!=0 && pointer_modes.owner().is_some(){
                pointer_modes.revoke(clients);continue;
            }
            if ev.pressed&&ev.scancode==SC_ESC&&transfers.active().is_some(){transfers.cancel();continue;}
            // Synchronize before every key, not once per frame: a preceding
            // shortcut or switcher commit may already have raised another window.
            related_surface::sync(&mut wins,&mut z,&effects,animation_now,bw,bh,&ins);
            sync_keyboard_focus(server,&mut pointer_modes,&mut keyboard_lifecycle,clients,&wins,&z,current_ws,menu_open||qs_open||switcher.active||shell.commands_open(),ev.mods);
            if pointer_modes.take_cancelled(){drag=None;pressed_win=None;input_focus=None;last_lx=i32::MIN;}
            let key_observation=keyboard_lifecycle.observe(ev.scancode,ev.pressed);
            if let Some(target)=key_observation.released_to {
                send_target_input(server,clients,target,IN_KEY_UP,ev.scancode as i32,ev.mods as i32,0,false,None);
            }
            if qs_open && ev.pressed && ev.scancode == SC_ESC {
                qs_open = false;
                active_qs_anchor = None;
                continue;
            }
            if shell.commands_open() {
                if ev.pressed {
                    if let Some(command)=shell.commands_key(ev.scancode) {
                        if let Ok(action)=settings::policy::action(&command,&apps){
                            desktop_actions::run(action,&mut desktop_actions::Context{session:&mut session,policy:&policy,server,clients,wins:&mut wins,z:&mut z,apps:&apps,shell:&shell,effects:&mut effects,back:&back,bw,bh,now:animation_now,duration:if animation_clock.is_some(){anim_duration_ms}else{0},theme:&theme,ly:&ly,fx:&fx,font:font.as_ref(),ws:&mut current_ws,ws_tick:&mut ws_switch_tick,menu:&mut menu_open,menu_sel:&mut menu_sel,entries:&mut menu_entries,next_id:&mut next_id,notifs:&mut notifs,notifications:&notifications,lua_requests:&mut lua_requests});
                        }
                    }
                }
                continue;
            }
            // The switcher consumes its chord so it cannot leak into the client key stream.
            if shortcuts.switcher {
                let mask = shortcuts.switch_mod.mask();
                let mod_held = (ev.mods & mask) != 0;
                if ev.pressed && ev.scancode == SC_TAB && mod_held {
                    if switcher.active {
                        switcher.advance(ev.shift());
                    } else {
                        let mru = switcher_mru(&z, &wins, current_ws);
                        switcher.begin(&mru, ev.shift());
                    }
                    continue; // swallow Tab — it never reaches a client
                }
                if switcher.active {
                    if ev.pressed && ev.scancode == SC_ESC {
                        switcher.cancel();
                        continue;
                    }
                    if !mod_held {
                        // Arming modifier released → commit the highlighted window.
                        if let Some(sel) = switcher.commit() {
                            if wins.get(sel).map_or(false, |w| w.alive) {
                                if wins[sel].minimized{effects.restore(&wins[sel],animation_now,anim_duration_ms);}
                                wins[sel].minimized = false;
                                raise_window(&mut z, sel);
                                libdunit::println(&alloc::format!(
                                    "gui_server: switcher raised pid={}",
                                    wins[sel].pid
                                ));
                            }
                        }
                        // Fall through: this event is the modifier release itself,
                        // dropped by the release/modifier filter just below.
                    }
                }
            }

            // Modal launcher navigation consumes keys until dismissal or launch.
            if menu_open {
                if ev.pressed {
                    match ev.scancode {
                        SC_ESC => menu_open = false,
                        SC_UP => {
                            if menu_sel > 0 {
                                menu_sel -= 1;
                            }
                        }
                        SC_DOWN => {
                            if menu_sel + 1 < menu_entries.len() {
                                menu_sel += 1;
                            }
                        }
                        SC_ENTER => {
                            menu_open = false;
                            if let Some(ri) = menu_entries.get(menu_sel).copied() {
                                launch_from_direct_input!(pointer;
                                    server, clients, &apps, ri, current_ws, &mut next_id,
                                    ly.max_windows, &mut notifs, &notifications, animation_now,
                                );
                            }
                        }
                        _ => {}
                    }
                }
                continue; // menu is modal — no key reaches a client while it is open
            }

            // Apply configured global shortcuts before resolving client keyboard focus.
            let custom=if ev.pressed {policy.bindings.iter().enumerate().find(|(_,b)|b.scancode==ev.scancode&&b.modifiers==ev.mods).map(|(i,b)|(i,b.action.clone()))}else{None};
            if let Some((index,settings::policy::Action::LuaKey))=&custom {
                if key_observation.fresh && scripts.enabled && !scripts.events.as_str().is_empty(){
                    let event=lua_policy::Event{name:"keybind",window_id:0,target:*index as u32+1};
                    if let Err(e)=event_engine.submit(event){libdunit::println(&alloc::format!("gui_server: Lua keybind rejected {e}"));}
                    else{libdunit::println(&alloc::format!("gui_server: Lua keybind pressed {}",policy.bindings[*index].id));}
                }
                continue;
            }
            if let Some((_,action))=custom {desktop_actions::run(action,&mut desktop_actions::Context{session:&mut session,policy:&policy,server,clients,wins:&mut wins,z:&mut z,apps:&apps,shell:&shell,effects:&mut effects,back:&back,bw,bh,now:animation_now,duration:if animation_clock.is_some(){anim_duration_ms}else{0},theme:&theme,ly:&ly,fx:&fx,font:font.as_ref(),ws:&mut current_ws,ws_tick:&mut ws_switch_tick,menu:&mut menu_open,menu_sel:&mut menu_sel,entries:&mut menu_entries,next_id:&mut next_id,notifs:&mut notifs,notifications:&notifications,lua_requests:&mut lua_requests});continue;}
            let action=match match_shortcut(ev.scancode,ev.mods,ev.pressed,&shortcuts,apps.workspaces){
                ShortcutAction::Workspace(ws)=>Some(settings::policy::Action::Workspace(ws)),ShortcutAction::Launcher=>Some(settings::policy::Action::Launcher),
                ShortcutAction::CloseWindow=>Some(settings::policy::Action::Close),ShortcutAction::MaximizeWindow=>Some(settings::policy::Action::Maximize),ShortcutAction::None=>None};
            if let Some(action)=action {desktop_actions::run(action,&mut desktop_actions::Context{session:&mut session,policy:&policy,server,clients,wins:&mut wins,z:&mut z,apps:&apps,shell:&shell,effects:&mut effects,back:&back,bw,bh,now:animation_now,duration:if animation_clock.is_some(){anim_duration_ms}else{0},theme:&theme,ly:&ly,fx:&fx,font:font.as_ref(),ws:&mut current_ws,ws_tick:&mut ws_switch_tick,menu:&mut menu_open,menu_sel:&mut menu_sel,entries:&mut menu_entries,next_id:&mut next_id,notifs:&mut notifs,notifications:&notifications,lua_requests:&mut lua_requests});continue;}

            related_surface::sync(&mut wins,&mut z,&effects,animation_now,bw,bh,&ins);
            let modifier_target_is_multi=keyboard_window(&wins,&z,current_ws)
                .is_some_and(|wi|clients.iter().any(|c|c.owns_window(&wins[wi])
                    && c.features&gui_protocol_v1::wire::FEATURE_MULTI_SURFACE_V1!=0));
            if !ev.pressed || (is_modifier_scancode(ev.scancode) && !modifier_target_is_multi) {
                continue;
            }
            // Re-resolve after shortcuts have changed z/workspace. Negotiated
            // clients suppress held repeats that began in an earlier focus
            // scope; the legacy make-only stream remains unchanged.
            related_surface::sync(&mut wins,&mut z,&effects,animation_now,bw,bh,&ins);
            sync_keyboard_focus(server,&mut pointer_modes,&mut keyboard_lifecycle,clients,&wins,&z,current_ws,menu_open||qs_open||switcher.active||shell.commands_open(),ev.mods);
            if pointer_modes.take_cancelled(){drag=None;pressed_win=None;input_focus=None;last_lx=i32::MIN;}
            if let Some(wi) = keyboard_window(&wins,&z,current_ws) {
                if let Some(target) = wins[wi].target() {
                    let lifecycle=clients.iter().find(|c|c.window_id==Some(target.id) && c.surface_key()==Some(target.surface)).is_some_and(|c|c.features&(gui_protocol_v1::wire::FEATURE_INPUT_LIFECYCLE|gui_protocol_v1::wire::FEATURE_MULTI_SURFACE_V1)!=0);
                    if !lifecycle || keyboard_lifecycle.deliver_make(ev.scancode,target,key_observation.fresh) {
                        send_target_input(server,clients,target,IN_KEY,ev.scancode as i32,ev.mods as i32,ev.ascii as u32,!key_observation.fresh,Some(&keyboard_layout));
                    }
                }
            }
        }
        related_surface::sync(&mut wins,&mut z,&effects,animation_now,bw,bh,&ins);
        sync_keyboard_focus(server,&mut pointer_modes,&mut keyboard_lifecycle,clients,&wins,&z,current_ws,menu_open||qs_open||switcher.active||shell.commands_open(),pointer.modifiers);
        if pointer_modes.take_cancelled(){drag=None;pressed_win=None;input_focus=None;last_lx=i32::MIN;}

        performance.finish(performance::Stage::Input, perf_input);
        for win in wins.iter_mut().filter(|w|w.alive&&!w.rule_applied&&!w.is_related()) {
            let app=apps.apps.get(win.app as usize).map(|a|a.id.as_str()).unwrap_or("");
            let rule=policy.for_app(app);
            if let Some(ws)=rule.workspace {win.ws=ws;}
            if let Some(x)=rule.x {win.cx=x.clamp(ins.left,(bw as i32-ins.right-win.sw).max(ins.left));}
            if let Some(y)=rule.y {win.cy=y.clamp(ins.top+ly.title_h,(bh as i32-ins.bottom-win.sh).max(ins.top+ly.title_h));}
            if rule.width.is_some()||rule.height.is_some() {reconfigure_client(server,clients,win,
                rule.width.unwrap_or(win.sw).min(bw as i32)as u32,rule.height.unwrap_or(win.sh).min(bh as i32)as u32,1);}
            if let Some(floating)=rule.floating {win.lua_floating=floating;}
            if let Some(opacity)=rule.opacity {win.opacity=opacity;}
            if let Some(name)=rule.animation.as_deref().filter(|_|animation_clock.is_some()){let target=shell.app_target(win.app as usize,&apps).unwrap_or((bw as i32/2,bh as i32-1,1,1));
                let (effect,easing)=window_effects::preset(name,win.outer(),target);
                effects.start(win,&back,bw,bh,target,animation_now,anim_duration_ms,effect,easing,false,
                    &window_effects::PaintStyle{visuals:&skin,theme:&theme,layout:&ly,effects:&fx,font:font.as_ref(),apps:&apps});}
            if rule.animation.is_none() {
                effects.transition(win, None, animation_now, animation_clock.is_some() && anim_duration_ms != 0);
            }
            win.rule_applied=true;
        }
        if scripts.enabled && !scripts.events.as_str().is_empty() {
            for win in wins.iter().filter(|w|!w.is_related()) {
                let old=observed.iter().find(|old|old.0==win.shell_id());
                let name=match old {
                    None if win.alive=>Some("window_open"),
                    Some(old) if !old.1&&win.alive=>Some("window_open"),
                    Some(old) if old.1&&!win.alive=>Some("window_close"),
                    Some(old) if old.2!=win.minimized=>Some(if win.minimized{"window_minimize"}else{"window_restore"}),
                    Some(old) if old.3!=WinState::Maximized&&win.state==WinState::Maximized=>Some("window_maximize"),
                    Some(old) if old.3==WinState::Maximized&&win.state!=WinState::Maximized=>Some("window_restore"),_=>None,
                };
                if let Some(name)=name {let _=event_engine.submit(lua_policy::Event{name,window_id:win.shell_id(),target:win.app as u32+1});}
            }
            for old in &observed {if old.1&&!wins.iter().any(|w|w.shell_id()==old.0){let _=event_engine.submit(lua_policy::Event{name:"window_close",window_id:old.0,target:0});}}
            let focus=focused.filter(|&i|!wins[i].is_related()).map(|i|wins[i].shell_id());
            if focus!=observed_focus {if let Some(window_id)=focus {let _=event_engine.submit(lua_policy::Event{name:"window_focus",window_id,target:wins.iter().find(|w|w.shell_id()==window_id).map_or(0,|w|w.app as u32+1)});}}
            if current_ws!=observed_ws {let _=event_engine.submit(lua_policy::Event{name:"workspace_change",window_id:0,target:current_ws as u32});}
            if menu_open!=observed_menu {let _=event_engine.submit(lua_policy::Event{name:if menu_open{"launcher_open"}else{"launcher_close"},window_id:0,target:0});}
            let hover=shell.event_target(mx,my);
            if hover!=hovered_component {if let Some((target,_))=hover {let _=event_engine.submit(lua_policy::Event{name:"panel_hover",window_id:0,target});}hovered_component=hover;}
            for (target,widget) in shell_clicks.drain(..) {let _=event_engine.submit(lua_policy::Event{name:if widget{"widget_click"}else{"panel_click"},window_id:0,target});}
            for target in shell.due_widget_updates(animation_now){let _=event_engine.submit(lua_policy::Event{name:"widget_update",window_id:0,target});}
            if wg.enabled {
                for target in desktop_widgets.due_lua(animation_now,animation_clock.is_some()){
                    let _=event_engine.submit(lua_policy::Event{name:"widget_update",window_id:0,target});
                }
            }
            observed.clear();observed.extend(wins.iter().filter(|w|!w.is_related()).map(|w|(w.shell_id(),w.alive,w.minimized,w.state)));
            observed_ws=current_ws;observed_focus=focus;observed_menu=menu_open;
        }
        match event_engine.poll(&scripts,scripts.events.as_str(),|next,event|desktop_actions::lua_snapshot(next,event,&wins,&z,current_ws,&apps,&desktop_actions::GeometryContext{bounds:desktop_actions::geometry_bounds(bw,bh,&ins),minimum:&min_cache,captured:drag.map(Capture::window)})) {
            lua_policy::EventPoll::Pending=>{},
            lua_policy::EventPoll::Failed(reason)=>libdunit::println(&alloc::format!("gui_server: Lua event rejected {}; native animation retained",reason)),
            lua_policy::EventPoll::Ready(actions,commands,widgets,grants)=>'batch:{
                let commands=desktop_actions::prepare_lua_actions(&commands,&grants,&wins,current_ws,&apps,&desktop_actions::GeometryContext{bounds:desktop_actions::geometry_bounds(bw,bh,&ins),minimum:&min_cache,captured:drag.map(Capture::window)});
                let Ok(commands)=commands else {libdunit::println("gui_server: Lua command rejected; native state retained");break 'batch;};
                if desktop_actions::geometry_animations_conflict(&commands,&actions){
                    libdunit::println("gui_server: Lua geometry animation conflict; native state retained");break 'batch;
                }
                let mut actions=actions;
                if !fx.anim||animation_clock.is_none(){for action in &mut actions{action.duration_ms=0;}}
                let mut next_desktop_tracks=desktop_tracks.clone();
                for action in actions.iter().filter(|a|a.window_id==0&&(513..=515).contains(&a.target)){if next_desktop_tracks.submit(action,animation_now).is_err(){libdunit::println("gui_server: desktop animation budget rejected");break 'batch;}}
                let (desktop_updates,panel_updates):(Vec<_>,Vec<_>)=widgets.into_iter()
                    .partition(|u|desktop_widgets_v2::is_desktop_target(u.target));
                if let Err(error)=desktop_widgets.validate_updates(&desktop_updates){libdunit::println(&alloc::format!("gui_server: Lua desktop widget batch rejected {}",error));break 'batch;}
                if let Err(error)=shell.apply_response(&actions,&panel_updates,animation_now,font.as_ref(),&apps,&ly){libdunit::println(&alloc::format!("gui_server: Lua scene batch rejected {}",error));break 'batch;}
                // Validated all targets before applying either side.
                let _=desktop_widgets.apply_updates(&desktop_updates);
                desktop_tracks=next_desktop_tracks;
                for update in &panel_updates{if let Some(component)=shell.config.components.get(update.target as usize-1){libdunit::println(&alloc::format!("gui_server: widget updated component={} text={}",component.id,component.label));}}
                for action in actions.iter().filter(|a|a.window_id==0){libdunit::println(&alloc::format!("gui_server: component animation committed target={}",action.target));}
                for command in commands {desktop_actions::run_lua(command,&mut desktop_actions::Context{session:&mut session,policy:&policy,server,clients,wins:&mut wins,z:&mut z,apps:&apps,shell:&shell,effects:&mut effects,back:&back,bw,bh,now:animation_now,duration:if animation_clock.is_some(){anim_duration_ms}else{0},theme:&theme,ly:&ly,fx:&fx,font:font.as_ref(),ws:&mut current_ws,ws_tick:&mut ws_switch_tick,menu:&mut menu_open,menu_sel:&mut menu_sel,entries:&mut menu_entries,next_id:&mut next_id,notifs:&mut notifs,notifications:&notifications,lua_requests:&mut lua_requests});}
                for mut action in actions {
                if !fx.anim||animation_clock.is_none(){action.duration_ms=0;}
                if action.window_id==0 || clients.iter().any(|c| c.window_id.is_some_and(|id| id.get()==action.window_id) && c.surface_suspended) {
                    continue;
                }

                let easing=animation::Easing::new(action.curve).unwrap_or_else(|_|animation::Easing::ease_out());
                if action.property.is_none(){if let Some((source,target))=effects.snapshot_geometry(action.window_id){
                    let effect=match action.effect {lua_policy::Effect::Fade=>animation::Effect::Fade,lua_policy::Effect::Slide=>animation::Effect::Slide,
                        lua_policy::Effect::Scale=>animation::Effect::Scale,lua_policy::Effect::Spring=>animation::Effect::Spring,
                        lua_policy::Effect::Genie=>animation::Effect::Genie(window_effects::target_edge(source,target))};
                    effects.configure(action.window_id,effect,action.duration_ms,easing,animation_now);
                }}
                if let Some(win)=wins.iter_mut().find(|w|w.shell_id()==action.window_id&&!w.is_related()) {
                    if let Some(property)=action.property{if property==lua_policy::Property::Opacity{win.born=animation_now.saturating_sub(anim_duration_ms as u64);}effects.scalar(win.shell_id(),property,animation_now,action.duration_ms,action.from,action.to,easing);}
                    else {
                        let target=shell.app_target(win.app as usize,&apps).unwrap_or((bw as i32/2,bh as i32-1,1,1));
                        let effect=match action.effect {lua_policy::Effect::Fade=>animation::Effect::Fade,lua_policy::Effect::Slide=>animation::Effect::Slide,
                            lua_policy::Effect::Scale=>animation::Effect::Scale,lua_policy::Effect::Spring=>animation::Effect::Spring,
                            lua_policy::Effect::Genie=>animation::Effect::Genie(window_effects::target_edge(win.outer(),target))};
                        if !effects.configure(win.shell_id(),effect,action.duration_ms,easing,animation_now) {
                            effects.start(win,&back,bw,bh,target,animation_now,action.duration_ms,effect,easing,false,
                                &window_effects::PaintStyle{visuals:&skin,theme:&theme,layout:&ly,effects:&fx,font:font.as_ref(),apps:&apps});
                        }
                    }
                    libdunit::println(&alloc::format!("gui_server: Lua animation committed pid={} duration={}",win.pid,action.duration_ms));
                }
            }
            }
        }

        // Lua policy is evaluated outside the compositor process. Only topology,
        // workspace or configuration changes start a new request; frame rendering
        // never waits for the VM. Dragging releases a window from Lua tiling
        // until an explicit retile action, so policy cannot fight the pointer.
        let mut lua_failure = None;
        if scripts.enabled {
            layout_inputs.read(&wins,current_ws,bw,bh,&ins,&min_cache,&ly);
            let(ids,width,height,minima)=(&layout_inputs.ids,layout_inputs.width,layout_inputs.height,&layout_inputs.minima);
            let changed = lua_requests.begin_context(&ids, width, height, current_ws,&minima);
            if changed {
                lua_expected.clear();
                lua_engine.cancel();
                if !ids.is_empty() {
                    if let Err(reason) = lua_engine.start_context(&scripts, width, height, current_ws,&minima) {
                        lua_failure = Some(reason);
                    }
                }
            }
            match lua_engine.poll() {
                lua_policy::Poll::Ready(layout_policy) => {
                    let ids = lua_requests.ids();
                    // Reject the whole layout if an app cannot fit its minimum size.
                    let fits = layout_policy
                        .rects
                        .iter()
                        .zip(ids)
                        .all(|(r, window_id)| wins.iter().find(|w| w.shell_id() == *window_id && w.alive)
                            .is_some_and(|w| {
                                let minimum = window_minimum(w, &skin, &policy, &apps);
                                r.w >= minimum.0 + ly.border * 2
                                    && r.h >= minimum.1 + ly.title_h + ly.border * 2
                            }));
                    if fits {
                        lua_expected.clear();
                        for (window_id, rect) in ids.iter().zip(&layout_policy.rects) {
                            if let Some(win) = wins.iter_mut().find(|w| w.shell_id() == *window_id && w.alive) {
                                if win.state == WinState::Floating {
                                    win.restore = Some((win.cx, win.cy, win.sw, win.sh));
                                }
                                lua_expected.push((win.shell_id(), (rect.w - ly.border * 2) as u32,
                                    (rect.h - ly.title_h - ly.border * 2) as u32));
                                win.state = WinState::Tiled;
                                let target = (ins.left + rect.x + ly.border,
                                    ins.top + rect.y + ly.title_h + ly.border);
                                let duration_ms = if fx.anim { layout_policy.duration_ms } else { 0 };
                                if duration_ms > 0 && target != (win.cx, win.cy) {
                                    win.motion = Some(Motion { from: (win.cx, win.cy), to: target,
                                        start: animation_now, duration_ms, ease_out: layout_policy.ease_out });
                                } else {
                                    win.motion = None;
                                    (win.cx, win.cy) = target;
                                }
                                reconfigure_client(
                                    server,
                                    clients,
                                    win,
                                    (rect.w - ly.border * 2) as u32,
                                    (rect.h - ly.title_h - ly.border * 2) as u32,
                                    1,
                                );
                            }
                        }
                        anim_duration_ms = if fx.anim { layout_policy.duration_ms } else { 0 };
                        lua_ease_out = layout_policy.ease_out;
                        libdunit::println(&alloc::format!(
                            "gui_server: Lua policy applied windows={} duration_ms={} easing={}",
                            ids.len(),
                            layout_policy.duration_ms,
                            if lua_ease_out { "ease_out" } else { "linear" }
                        ));
                    } else {
                        lua_failure = Some("cell smaller than window minimum");
                    }
                }
                lua_policy::Poll::Failed(reason) => {
                    lua_failure = Some(reason);
                }
                lua_policy::Poll::Pending => {}
            }
        }

        if let Some(reason) = lua_failure {
            lua_engine.cancel();
            lua_expected.clear();
            lua_ease_out = false;
            let mut restored = 0usize;
            for win in wins.iter_mut().filter(|w|w.alive&&!w.minimized&&w.ws==current_ws&&lua_requests.owns_failure(w.shell_id(),w.ws)){
                if win.state == WinState::Tiled {
                    win.motion = None;
                    set_window_state(server, clients, win, WinState::Floating,
                        bw, bh, &ly, &ins);
                    restored += 1;
                }
            }
            // Keep lua_requests: this topology has already failed. Re-attempt
            // only on topology/workspace/geometry change or explicit reload,
            // so a persistent syntax/quota error cannot create a toast storm.
            libdunit::println(&alloc::format!(
                "gui_server: Lua policy rejected: {}; floating fallback restored={}", reason, restored));
            let message = alloc::format!("Lua layout failed: {}. Floating layout restored.", reason);
            notify_post(&mut notifs, &notifications, animation_now, &message);
            libdunit::println(&alloc::format!("gui_server: Lua fallback notification queued={}",
                u8::from(notifs.iter().any(|toast| toast.text == message))));
        }

        for win in wins.iter_mut() {
            if let Some(motion) = win.motion {
                let progress = animation::progress(animation_now, motion.start, if animation_clock.is_some() { motion.duration_ms } else { 0 }, motion.ease_out) as i64;
                win.cx = (motion.from.0 as i64 + (motion.to.0 - motion.from.0) as i64 * progress / 255) as i32;
                win.cy = (motion.from.1 as i64 + (motion.to.1 - motion.from.1) as i64 * progress / 255) as i32;
                if progress == 255 { win.motion = None; }
            }
        }

        if !lua_expected.is_empty() && lua_expected.iter().all(|(window_id, width, height)|
            clients.iter().any(|c| c.window_id.is_some_and(|id| id.get()==*window_id) && c.surf_w == *width && c.surf_h == *height)) {
            libdunit::println(&alloc::format!("gui_server: Lua geometry committed windows={}", lua_expected.len()));
            lua_expected.clear();
        }

        // Policy/Lua commands may have changed focus after keyboard dispatch.
        sync_keyboard_focus(server,&mut pointer_modes,&mut keyboard_lifecycle,clients,&wins,&z,current_ws,menu_open||qs_open||switcher.active||shell.commands_open(),pointer.modifiers);
        if pointer_modes.take_cancelled(){drag=None;pressed_win=None;input_focus=None;last_lx=i32::MIN;}

        if let Some(deadline) = pending_presentation.take() {
            // Input ran through the usual pointer, focus and shortcut stages.
            // The next pass reconciles fresh client buffers at the existing deadline.
            previous_animation_time = animation_now;
            performance.finish_input_work(frame_start);
            transfers.input(legacy_target_pid(clients,keyboard_lifecycle.current()), pressed_win.filter(|i| wins[*i].alive && pointer.state.left()).map(|i| wins[i].pid));
            transfers.flush();
            let wait = frame_runtime::FrameWait { deadline, commit_wake_after: None, keyboard_check: None };
            let _ = desktop_result!(pointer,frame_runtime::wait_for_frame(wait, |_| false, server, clients, &mut reload_requested, &mut notify_requests, &mut performance, transfers),"frame wait");
            continue;
        }

        let damage_duration=if animation_clock.is_some(){anim_duration_ms}else{0};
        let animate = damage_duration != 0;
        let hover = (!pointer_modes.hidden() && !menu_open && !qs_open && !switcher.active
            && !shell.commands_open() && drag.is_none()).then_some((mx,my));
        shell.hover_dock(&effects.profile, hover, animation_now, animate);
        if menu_open != motion_menu {
            let slot = if menu_open { lua_policy::motion::LAUNCHER_OPEN }
                       else { lua_policy::motion::LAUNCHER_CLOSE };
            desktop_tracks.play(&effects.profile, slot, desktop_motion::LAUNCHER,
                animation_now, animate, false);
            motion_menu = menu_open;
        }
        if current_ws != motion_ws {
            desktop_tracks.play(&effects.profile, lua_policy::motion::WORKSPACE,
                desktop_motion::WORKSPACE, animation_now, animate, current_ws < motion_ws);
            motion_ws = current_ws;
        }
        // Input can change both menu ownership and tracks. Sample again for
        // this presentation so the first frame never flashes at full opacity.
        let panel_rect = panel_strip(&ly, &ins, panel_edge, bw, bh);
        let raw_menu_org = custom_menu_origin.unwrap_or_else(||
            menu_origin(&ly, panel_edge, panel_rect, menu_entries.len() as i32));
        let rows = menu_entries.len().max(1) as i32;
        let menu_view = desktop_tracks.sample(desktop_motion::LAUNCHER,
            (raw_menu_org.0,raw_menu_org.1,ly.menu_w,rows*ly.menu_item_h),animation_now);
        let menu_org = (menu_view.rect.0,menu_view.rect.1);
        let mut menu_ly = ly;
        menu_ly.menu_w = menu_view.rect.2;
        menu_ly.menu_item_h = (menu_view.rect.3 / rows).max(1);
        desktop_painter::prune_notifs(
            &mut notifs,
            animation_now,
            animation_clock.is_some(),
            notify_st_done,
            &mut notify_expired_logged,
        );
        let (notif_blockers, notif_sig, notifs_animating) = desktop_painter::notif_blockers_and_sig(
            &notifs,
            bw,
            bh,
            &notifications,
            &ly,
            &skin,
            font.as_ref(),
            &desktop_tracks,
            animation_now,
            damage_duration,
            lua_ease_out,
        );
        let mut desktop_widget_stats=libdunit::SystemStats::default();
        let desktop_widget_stats_valid=((wg.enabled&&!desk_widgets.is_empty()) || (qs_open&&quicksettings.tiles))
            &&libdunit::get_system_stats(&mut desktop_widget_stats)>=0;
        let widget_seconds=if desktop_widget_stats_valid&&desktop_widget_stats.uptime_hz>0 {
            desktop_widget_stats.uptime_ticks/desktop_widget_stats.uptime_hz
        }else{0};
        let workspace_damage_view=desktop_tracks.sample(desktop_motion::WORKSPACE,(0,0,bw as i32,bh as i32),animation_now);
        related_surface::sync(&mut wins,&mut z,&effects,animation_now,bw,bh,&ins);
        let damage_blocked=transfers.active().is_some()||shell.commands_open()||menu_open||menu_was_open||qs_open||switcher.active||notifs_animating
            ||(menu_closed_at!=0&&animation_now.saturating_sub(menu_closed_at)<damage_duration as u64)
            ||animation::progress(animation_now,ws_switch_tick,damage_duration,lua_ease_out)<255
            ||desktop_tracks.animating(animation_now)||desktop_motion::changed(&workspace_damage_view,bw,bh);
        let cursor_shape = if pointer_modes.hidden() {cursor::Shape::Arrow}
            else if let Some(Capture::Resize{edges,..})=drag {cursor::Shape::from(edges.cursor())}
            else if drag.is_none() && !menu_open && !menu_was_open && !qs_open && !switcher.active
                && !shell.commands_open() && !shell.contains(mx,my) && transfers.active().is_none() {
                z.iter().rev().copied().find(|&wi| {
                    wins[wi].alive && wins[wi].ws == current_ws && !wins[wi].minimized
                    && !effects.covers(wins[wi].shell_id(),animation_now)
                    && window_painter::accepts_point(&effects,&wins[wi],animation_now,&theme,&fx,wx,wy,false)
                }).and_then(|wi| {
                    if related_surface::modal_blocker(&wins,&z,wi).is_some(){return None;}
                    let win=&wins[wi];
                    let visual=effects.input_geometry(win,animation_now);
                    if visual.in_close(wx,wy,&skin) || visual.in_min(wx,wy,&skin) || visual.in_max(wx,wy,&skin) {None}
                    else {visual.resize_edges(wx,wy,&skin)}
                }).map(|edges|cursor::Shape::from(edges.cursor())).unwrap_or_default()
            } else {cursor::Shape::Arrow};
        let selected_cursor=resize_cursors.get(cursor_shape,&shell.cursor);
        scanout.sync_cursor(selected_cursor,cursor_shape,skin.cursor_colors());
        let cursor_wanted = !pointer_modes.hidden();
        // Relative devices capture the host pointer on click in QEMU GTK/SDL,
        // hiding the host cursor without compositing cursorq onto the scanout.
        let sw_cursor = cursor_wanted && (!scanout.hw_cursor_active() || pointer.relative);
        let cursor_updated = scanout.move_cursor(mx, my, cursor_wanted && !sw_cursor);
        let overlay_open = shell.commands_open() || menu_open || menu_was_open || qs_open || switcher.active || !notifs.is_empty() || transfers.active().is_some();
        let widget_refraction=wg.enabled&&desktop_widgets.refractive(&skin);
        let perf_compose = performance.begin_compose();
        let direct = scanout.try_direct_scanout(
            bw, bh, damage_blocked || sw_cursor || shell.refractive() || widget_refraction, overlay_open,
            &wins, &z, current_ws, clients, &effects,
            animation_now, &theme, &fx, damage_duration,
            &mut damage_cache, &mut performance,
        );
        let shared_back_handle = scanout.shared_back_handle();
        let composition = if direct {
            if !desktop_ready_announced {
                libdunit::println("gui_server: desktop ready");
                desktop_ready_announced = true;
            }
            damage_runtime::Composition::Idle
        } else {
            let back_slice = scanout.back_mut(&mut back);
            let comp = damage_cache.compose(damage_runtime::Context{
                wins:&wins,z:&z,focused,workspace:current_ws,mouse:(mx,my),logical_mouse:(wx,wy),cursor_visible:sw_cursor,cursor:selected_cursor,cursor_shape,now:animation_now,
                duration:damage_duration,epoch:scene_epoch,theme:&theme,layout:&ly,skin:&skin,effects:&fx,
                shell:&shell,window_effects:&effects,blocked:damage_blocked,
                trace: damage_trace,
                widgets:(wg.enabled,widget_seconds,desktop_widget_stats.memory_used_percent(),desktop_widget_stats.live_processes()),
                widget_revision:if wg.enabled{desktop_widgets.revision()}else{0},
                widget_refraction,
                notif_sig,
                notif_blockers:&notif_blockers,
                shared_back_handle,
            },clients,back_slice,bw,bh,&mut performance);
            let full = matches!(comp, damage_runtime::Composition::Full);
            performance.composition(!full,damage_blocked);
            if full {
                let retired_shared = desktop_painter::paint(desktop_painter::Context {
                    back: back_slice,
                    shared_back_handle,
                    bw,
                    bh,
                    fb: &fb,
                    wallpaper: wallpaper.as_deref(),
                    theme: &theme,
                    ly: &ly,
                    skin: &skin,
                    fx: &fx,
                    font: font.as_ref(),
                    apps: &apps,
                    app_icons: &app_icons,
                    logo: logo.as_ref(),
                    wins: &wins,
                    z: &z,
                    focused,
                    current_ws,
                    ins: &ins,
                    effects: &mut effects,
                    shell: &mut shell,
                    blur_a: &mut blur_a,
                    blur_b: &mut blur_b,
                    blur_cache: &mut blur_cache,
                    scene_epoch,
                    win_backing: &mut win_backing,
                    argb_blit_logged,
                    animation_now,
                    clock_valid: animation_clock.is_some(),
                    anim_duration_ms,
                    lua_ease_out,
                    ws_switch_tick,
                    desktop_tracks: &desktop_tracks,
                    workspace_layer: &mut workspace_layer,
                    widgets_enabled: wg.enabled,
                    desk_widgets: &desk_widgets,
                    desktop_widgets: &mut desktop_widgets,
                    desktop_widget_stats,
                    desktop_widget_stats_valid,
                    mx,
                    my,
                    wx,
                    wy,
                    cursor_visible: sw_cursor,
                    resize_cursors: &resize_cursors,
                    cursor_shape,
                    menu_open,
                    menu_was_open: &mut menu_was_open,
                    menu_anim_tick: &mut menu_anim_tick,
                    menu_closed_at: &mut menu_closed_at,
                    menu_sel,
                    menu_entries: &menu_entries,
                    menu_ly,
                    menu_org,
                    menu_view,
                    switcher: &switcher,
                    quicksettings_enabled: quicksettings.enabled,
                    quicksettings_tiles: quicksettings.tiles,
                    qs_open,
                    qs_edge,
                    qs_applet,
                    notifs: &mut notifs,
                    notifications: &notifications,
                    notify_st_done,
                    notify_expired_logged: &mut notify_expired_logged,
                    transfers,
                    performance: &mut performance,
                    desktop_ready_announced: &mut desktop_ready_announced,
                    #[cfg(feature = "private-wing-dwm-cohort-fixture")]
                    fatal_present: &mut pointer.wing_fatal,
                    cursor_rect: &mut damage_cache.cursor_rect,
                    cursor_under: &mut damage_cache.cursor_under,
                    optical: &mut damage_cache.optical,
                    present_scratch: &mut damage_cache.present,
                    damage_trace,
                });
                #[cfg(feature = "private-wing-dwm-cohort-fixture")]
                if pointer.wing_fatal { return false; }
                if retired_shared {
                    if !scanout.retire_hardware_path(&mut damage_cache) {
                        libdunit::println("gui_server: FAIL retire hardware cursor");
                        desktop_fatal!(pointer);
                    }
                    #[cfg(feature="private-g3-glass")]
                    libdunit::println("[G3-RECOVERY] compositor full legacy present; software cursor next frame");
                } else {
                    damage_cache.mark_cursor(mx, my, sw_cursor,cursor_shape);
                }
            }
            comp
        };
        performance.finish_compose(perf_compose);
        performance.scanout_frame(overlay_open, cursor_updated, direct,
            !matches!(composition, damage_runtime::Composition::Idle));
        for c in clients.iter_mut(){c.dirty.clear();c.buffers.surface.copied=0;}
        let perf_done = performance.stamp();
        complete_desktop_frames(server,clients);
        publish_surface_geometry(server,clients,&wins,&effects,animation_now);
        if transfers.tracing(){for client in clients.iter_mut().filter(|client|client.ready&&client.presented){
            let size=(client.surf_w,client.surf_h);
            if client.reported_size!=Some(size){
                client.reported_size=Some(size);
                if let Some(app)=apps.apps.get(client.app as usize){libdunit::println(&alloc::format!("[GUI-SIZE] app={} width={} height={}",app.id,size.0,size.1));}
            }
        }}
        performance.finish(performance::Stage::FrameDone,perf_done);
        previous_animation_time = animation_now;
        performance.finish_work(frame_start, render.frame_interval_ms);
        transfers.input(legacy_target_pid(clients,keyboard_lifecycle.current()),pressed_win.filter(|i|wins[*i].alive&&pointer.state.left()).map(|i|wins[i].pid));
        transfers.flush();
        let deadline=frame_pacing::FrameDeadline::new(frame_start,render.frame_interval_ms);
        let presented = !matches!(composition, damage_runtime::Composition::Idle);
        let commit_wake_after = presentation_pacing.commit_wake_after(
            frame_start, render.frame_interval_ms, presented,
        );
        let keyboard_check = presented.then(|| frame_pacing::FrameDeadline::new(
            frame_start, render.frame_interval_ms / 2,
        ));
        let wait = frame_runtime::FrameWait { deadline, commit_wake_after, keyboard_check };
        let visible = |window_id| wins.iter().any(|w| w.shell_id() == window_id && w.alive && !w.minimized && w.ws == current_ws);
        pointer.pending_key = desktop_result!(pointer,frame_runtime::wait_for_frame(wait, visible, server, clients, &mut reload_requested, &mut notify_requests, &mut performance, transfers),"frame wait");
        if pointer.pending_key.is_some() {
            pending_presentation = Some(deadline);
        }
        performance.frame();
        ticks += 1;
        // Report the average whole loop period (work plus deadline wait), not
        // pure compositing cost. The PIT-backed clock has 10 ms resolution.
        // Optional PERF-SERVER diagnostics separate elapsed stages.
        if ticks == 20 {
            let mut st = libdunit::SystemStats::default();
            if libdunit::get_system_stats(&mut st) >= 0 {
                prev_uptime = st.uptime_ticks;
                prev_tick = ticks;
            }
        } else if ticks == 80 && prev_tick != 0 {
            let mut st = libdunit::SystemStats::default();
            if libdunit::get_system_stats(&mut st) >= 0 {
                let win = (ticks - prev_tick) as u64;
                let dt = st.uptime_ticks.saturating_sub(prev_uptime); // 100 Hz PIT
                let ms = (dt * 10 / win).min(999);
                let mut line = *b"gui_server: frame ~000 ms";
                line[19] = b'0' + ((ms / 100) % 10) as u8;
                line[20] = b'0' + ((ms / 10) % 10) as u8;
                line[21] = b'0' + (ms % 10) as u8;
                if let Ok(s) = core::str::from_utf8(&line) {
                    libdunit::println(s);
                }
            }
        }
    }
}
