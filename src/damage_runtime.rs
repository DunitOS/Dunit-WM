//! Retained desktop content path. Scene changes use the existing full painter;
//! stable opaque, unscaled, unobscured content patches use committed CPU images.
use super::*;
use crate::damage_plan::{self as plan, Rect, Surface, Update};

#[derive(PartialEq, Eq)]
struct VisualKey {
    window_id: u32,
    surface: Option<crate::surface_image::SurfaceKey>,
    app: u8,
    title: crate::window_title::Title,
    alive: bool,
    minimized: bool,
    ws: usize,
    has_image: bool,
    content: (i32, i32, i32, i32),
    source: (i32, i32),
    alpha: i32,
    theme: Theme,
    effects: Effects,
    title_h: i32,
    border: i32,
    lights: bool,
    format: u32,
}
#[derive(PartialEq, Eq)]
struct Key {
    epoch: u64,
    shell: u64,
    shell_hover: u64,
    title_hover: Option<(u32, u8)>,
    ws: usize,
    focus: Option<usize>,
    z: Vec<usize>,
    wins: Vec<VisualKey>,
    theme: Theme,
    layout: Layout,
    effects: Effects,
    widgets: (bool, u64, u32, u64),
    widget_revision:u64,
    notif_sig: u64,
}
#[derive(Default)]
struct PlanningScratch {
    surfaces: Vec<Surface>,
    updates: Vec<Update>,
    windows: Vec<usize>,
    planner: plan::Planner,
}

pub struct Cache {
    previous: Option<(Key, Option<(i32,i32)>)>,
    planning: PlanningScratch,
    pub(super) present: Vec<u32>,
    pub(super) optical: plan::PixelSnapshot,
    announced: bool,
    pub(super) cursor_rect: Option<(i32, i32, usize, usize)>,
    pub(super) cursor_under: Vec<u32>,
    cursor_pos: (i32, i32),
    cursor_shape: crate::cursor::Shape,
    cursor_visible: bool,
    cursor_ready: bool,
}
pub(super) enum Composition {
    Full,
    Partial,
    Idle,
}

pub struct Context<'a> {
    pub wins: &'a [Win],
    pub z: &'a [usize],
    pub focused: Option<usize>,
    pub workspace: usize,
    pub mouse: (i32, i32),
    pub logical_mouse: (i32, i32),
    pub cursor_visible: bool,
    pub cursor: &'a crate::cursor::Cursor,
    pub cursor_shape: crate::cursor::Shape,
    pub now: u64,
    pub duration: u32,
    pub epoch: u64,
    pub theme: &'a Theme,
    pub layout: &'a Layout,
    pub skin: &'a dunit_style::shell::Visuals,
    pub effects: &'a Effects,
    pub shell: &'a shell_runtime::Shell,
    pub window_effects: &'a window_effects::Effects,
    pub blocked: bool,
    pub trace: bool,
    pub widgets: (bool, u64, u32, u64),
    pub widget_revision:u64,
    pub widget_refraction:bool,
    pub notif_sig: u64,
    pub notif_blockers: &'a [Rect],
    pub shared_back_handle: Option<u32>,
}

fn to_rect(r: (i32, i32, usize, usize)) -> Rect {
    Rect {
        x: r.0,
        y: r.1,
        w: r.2 as u32,
        h: r.3 as u32,
    }
}

/// Publish final CPU pixels without a backend transition on a partial image.
/// Shared failure (any errno) returns Full to the caller, which repaints the
/// complete frame before it may try the ordinary framebuffer backend.
fn present_regions(
    shared_back_handle: Option<u32>,
    back:&[u32],bw:usize,bh:usize,
    batch:&plan::PresentBatch,
    scratch:&mut Vec<u32>,
    performance:&mut crate::performance::Profiler,
)->bool{
    if bw.checked_mul(bh)!=Some(back.len()){return false;}
    let (Ok(width),Ok(height))=(u32::try_from(bw),u32::try_from(bh))else{return false;};
    batch.dispatch(shared_back_handle.is_some(),|submission|match submission{
        plan::Submission::Shared{rects,pixels}=>{
            let perf_present=performance.stamp();
            let res=libdunit::display_present_shared(shared_back_handle.unwrap(),width,height,rects,None);
            performance.present(perf_present,pixels,res==0);
            res==0
        }
        plan::Submission::Legacy([x,y,w,h])=>{
            let pixels=(w as usize).checked_mul(h as usize).unwrap();
            scratch.clear();
            if scratch.try_reserve(pixels).is_err(){return false;}
            for yy in y as usize..(y+h) as usize {
                let start=yy*bw+x as usize;
                scratch.extend_from_slice(&back[start..start+w as usize]);
            }
            let bytes=unsafe{core::slice::from_raw_parts(scratch.as_ptr() as *const u8,scratch.len()*4)};
            let perf_present=performance.stamp();
            let res=libdunit::fb_present(bytes,w,h,x,y);
            performance.present_legacy(perf_present,u64::from(w)*u64::from(h),res==0,bytes.len(),true);
            res==0
        }
    })
}

/// The normal full painter has already finished. Compare its complete output
/// to the prior accepted image. On any failure, the caller still owns a fully
/// valid new frame and takes the ordinary full-publication/fallback path.
pub(super) fn publish_optical(
    snapshot: &mut plan::PixelSnapshot, scratch: &mut Vec<u32>,
    shared_back_handle: Option<u32>, back: &[u32], bw: usize, bh: usize,
    performance: &mut crate::performance::Profiler, trace: bool,
) -> bool {
    let Some(batch) = snapshot.take_batch(back,bw,bh) else { return false; };
    if !present_regions(shared_back_handle,back,bw,bh,&batch,scratch,performance) {
        return false;
    }
    if trace {
        libdunit::println(&alloc::format!("[DAMAGE] optical repainted={} presented={} regions={}",
            back.len(),batch.pixels(),batch.len()));
    }
    true
}

impl Cache {
    pub fn invalidate(&mut self) {
        self.previous = None;
        self.cursor_ready = false;
        self.optical.invalidate();
    }
    pub fn new() -> Self {
        Self {
            previous: None,
            planning: PlanningScratch::default(),
            present: Vec::new(),
            optical: plan::PixelSnapshot::default(),
            announced: false,
            cursor_rect: None,
            cursor_under: Vec::new(),
            cursor_pos: (0, 0),
            cursor_shape: crate::cursor::Shape::Arrow,
            cursor_visible: false,
            cursor_ready: false,
        }
    }
    pub fn mark_cursor(&mut self, mx: i32, my: i32, visible: bool, shape: crate::cursor::Shape) {
        self.cursor_pos = (mx, my);
        self.cursor_visible = visible;
        self.cursor_shape = shape;
        self.cursor_ready = true;
    }
    pub fn compose(
        &mut self,
        c: Context<'_>,
        clients: &[ClientState],
        back: &mut [u32],
        bw: usize,
        bh: usize,
        performance: &mut crate::performance::Profiler,
    ) -> Composition {
        let mut stable =
            !c.blocked && c.shell.reusable(c.now) && !c.window_effects.animating(c.now);
        let mut wins = Vec::new();
        let planning = &mut self.planning;
        planning.surfaces.clear();
        planning.updates.clear();
        planning.windows.clear();
        let mut title_hover = None;
        for w in c.wins {
            let (v, t, fx) = c.window_effects.visual(w, c.now, c.theme, c.effects);
            let alpha = (c.window_effects.entrance(w.shell_id(), c.now, animation::progress(c.now, w.born, c.duration, false))
                * c.window_effects.alpha(w.shell_id(), c.now)
                / 255
                * w.opacity as u32
                / 255) as i32;
            if w.motion.is_some() || alpha != w.opacity as i32 {
                stable = false;
            }
            if title_hover.is_none()
                && w.alive
                && !w.minimized
                && w.ws == c.workspace
                && v.traffic_lights
            {
                for role in 0..3u8 {
                    if in_rect(v.control_rect(role as i32, c.skin), c.logical_mouse.0, c.logical_mouse.1) {
                        title_hover = Some((w.shell_id(), role));
                        break;
                    }
                }
            }
            wins.push(VisualKey {
                window_id: w.shell_id(),
                surface: w.surface,
                app: w.app,
                title: w.title.clone(),
                alive: w.alive,
                minimized: w.minimized,
                ws: w.ws,
                has_image: !w.buf_ptr.is_null(),
                content: (v.cx, v.cy, v.sw, v.sh),
                source: (w.surface_w, w.surface_h),
                alpha,
                theme: t,
                effects: fx,
                title_h: v.title_h,
                border: v.border,
                lights: v.traffic_lights,
                format: v.format,
            });
        }
        let (shell_hover, optical_pointer) = c.shell.hover_token(c.mouse.0, c.mouse.1);
        let key = Key {
            epoch: c.epoch,
            shell: c.shell.revision,
            shell_hover,
            title_hover,
            ws: c.workspace,
            focus: c.focused,
            z: c.z.to_vec(),
            wins,
            theme: *c.theme,
            layout: *c.layout,
            effects: *c.effects,
            widgets: c.widgets,
            widget_revision:c.widget_revision,
            notif_sig: c.notif_sig,
        };
        for &wi in c.z {
            let w = &c.wins[wi];
            if !w.alive || w.minimized || w.ws != c.workspace {
                continue;
            }
            let v = &key.wins[wi];
            let margin = v
                .effects
                .shadow
                .max(0)
                .saturating_add(v.effects.blur_radius.max(0));
            let x = v.content.0 - v.border;
            let y = v.content.1 - v.title_h - v.border;
            let ww = v.content.2 + 2 * v.border;
            let hh = v.content.3 + v.title_h + 2 * v.border;
            // The opaque flag now also proves the full painter has a
            // complete valid image. A non-null pointer alone is insufficient
            // when the surface is used to establish occlusion.
            let valid_image = w.surface_w > 0 && w.surface_h > 0 && !w.buf_ptr.is_null()
                && (w.surface_w as usize).checked_mul(w.surface_h as usize)
                    .and_then(|pixels| pixels.checked_mul(4)).is_some_and(|bytes| bytes <= w.buf_size);
            let surface = Surface {
                content: Rect {
                    x: v.content.0,
                    y: v.content.1,
                    w: v.content.2.max(0) as u32,
                    h: v.content.3.max(0) as u32,
                },
                cover: Rect {
                    x: x - margin,
                    y: y - margin,
                    w: (ww + 2 * margin).max(0) as u32,
                    h: (hh + 2 * margin).max(0) as u32,
                },
                width: w.surface_w.max(0) as u32,
                height: w.surface_h.max(0) as u32,
                opaque: !(v.effects.round_window_content && v.effects.corner_radius > 0) && w.format == FORMAT_XRGB8888 && v.alpha == 255 && valid_image,
            };
            if let Some(client) = clients.iter().find(|client| client.owns_window(w)) {
                if client.buffers.surface.frame.is_some_and(|f| f.damage.continuous) {
                    stable = false;
                }
                for &rect in client.dirty.rects() {
                    planning.updates.push(Update {
                        surface: planning.surfaces.len(),
                        rect,
                    });
                }
            }
            planning.surfaces.push(surface);
            // Keep each planner index tied to its source window in z order.
            planning.windows.push(wi);
        }
        if stable && !self.announced {
            libdunit::println("[DAMAGE] scene reusable");
            self.announced = true;
        }
        let same_scene = stable && self.previous.as_ref().is_some_and(|(old,_)|old==&key);
        let old_pointer = self.previous.as_ref().and_then(|(_,p)|*p);
        let same = same_scene && old_pointer == optical_pointer;
        self.optical.invalidate();
        if same_scene && self.cursor_ready && planning.updates.is_empty()
            && old_pointer.is_some() && optical_pointer.is_some() && old_pointer != optical_pointer {
            // The retained backing still holds the actual last successful CPU
            // publication. Only the optical point changed. Repaint normally
            // and compare *all* final pixels, including overlapping effects.
            self.optical.capture(back,bw,bh);
        }
        self.previous = if stable { Some((key,optical_pointer)) } else { None };
        if !same || !self.cursor_ready {
            self.cursor_ready = false;
            return Composition::Full;
        }

        let new_cursor = if c.cursor_visible {
            crate::cursor::bounds(c.mouse.0, c.mouse.1, c.cursor, bw, bh)
        } else {
            None
        };
        let cursor_changed = new_cursor != self.cursor_rect
            || c.cursor_visible != self.cursor_visible
            || (c.cursor_visible && (c.mouse != self.cursor_pos || c.cursor_shape != self.cursor_shape));

        if planning.updates.is_empty() {
            if !cursor_changed {
                return Composition::Idle;
            }
            let old_cursor = self.cursor_rect;
            if let Some(old) = old_cursor {
                crate::cursor::restore_under(back, bw, old, &self.cursor_under);
            }
            if let Some(new) = new_cursor {
                crate::cursor::save_under(back, bw, new, &mut self.cursor_under);
                draw_cursor(
                    back,
                    bw,
                    bh,
                    c.mouse.0,
                    c.mouse.1,
                    c.cursor,
                    c.shell.visuals.cursor_colors(),
                );
            } else {
                self.cursor_under.clear();
            }
            let mut batch=plan::PresentBatch::default();
            let bounded = match (old_cursor.map(to_rect),new_cursor.map(to_rect)){
                (Some(a),Some(b))=>{
                    let x0=a.x.min(b.x);let y0=a.y.min(b.y);
                    let x1=(a.x+a.w as i32).max(b.x+b.w as i32);
                    let y1=(a.y+a.h as i32).max(b.y+b.h as i32);
                    let union=Rect{x:x0,y:y0,w:(x1-x0)as u32,h:(y1-y0)as u32};
                    if u64::from(union.w)*u64::from(union.h)
                        <=(u64::from(a.w)*u64::from(a.h)+u64::from(b.w)*u64::from(b.h))*2{
                        batch.add(union,bw,bh)
                    }else{batch.add(a,bw,bh)&&batch.add(b,bw,bh)}
                }
                (Some(r),None)|(None,Some(r))=>batch.add(r,bw,bh),
                (None,None)=>true,
            };
            if !bounded || !present_regions(c.shared_back_handle,back,bw,bh,&batch,&mut self.present,performance){
                self.cursor_ready=false;
                return Composition::Full;
            }
            if c.trace&&c.shared_back_handle.is_some()&&batch.len()>1{
                libdunit::println(&alloc::format!("[DAMAGE] shared batch regions={} pixels={}",batch.len(),batch.pixels()));
            }
            self.cursor_rect = new_cursor;
            self.cursor_pos = c.mouse;
            self.cursor_visible = c.cursor_visible;
        self.cursor_shape = c.cursor_shape;
            return Composition::Partial;
        }

        // Dirty client pixels can bend into neighbouring glass panes.
        // Idle/cursor-only reuse above remains safe.
        if c.shell.refractive() || c.widget_refraction {
            self.cursor_ready = false;
            return Composition::Full;
        }
        let mut blockers = c.shell.damage_blockers(c.now, c.effects);
        blockers.extend_from_slice(c.notif_blockers);
        let Some(p) = planning.planner.plan(
            &planning.surfaces,
            &planning.updates,
            &blockers,
            bw as u32,
            bh as u32,
        ) else {
            if c.trace { libdunit::println("[DAMAGE] conservative full fallback"); }
            self.cursor_ready = false;
            return Composition::Full;
        };
        if p.occluded_pixels > 0 && c.trace {
            libdunit::println(&alloc::format!("[DAMAGE] opaque occluded pixels={} rendered={}",p.occluded_pixels,p.pixels));
        }
        // The producer's committed image is retained independently of the
        // desktop backbuffer and frame completion is still serviced by main.
        // If no visible pixel or software cursor changed, do no paint/present.
        if p.copies.is_empty() && !cursor_changed {
            return Composition::Idle;
        }
        let old_cursor = self.cursor_rect;
        // Bound and validate the entire publication before touching the back
        // buffer. Both client patches and cursor damage use the same result.
        let mut batch=plan::PresentBatch::default();
        for copy in p.copies {
            if !batch.add(copy.destination,bw,bh){
                self.cursor_ready=false;return Composition::Full;
            }
        }
        if cursor_changed {
            for r in [old_cursor.map(to_rect),new_cursor.map(to_rect)].into_iter().flatten(){
                if !batch.add(r,bw,bh){self.cursor_ready=false;return Composition::Full;}
            }
        }
        if let Some(old) = old_cursor {
            crate::cursor::restore_under(back, bw, old, &self.cursor_under);
        }
        for copy in p.copies {
            let w = &c.wins[planning.windows[copy.surface]];
            let count = (w.surface_w as usize).saturating_mul(w.surface_h as usize);
            if w.buf_ptr.is_null() || count * 4 > w.buf_size {
                self.cursor_ready = false;
                return Composition::Full;
            }
            let pixels = unsafe { core::slice::from_raw_parts(w.buf_ptr as *const u32, count) };
            if !plan::apply(
                *copy,
                pixels,
                w.surface_w as usize,
                w.surface_h as usize,
                back,
                bw,
                bh,
            ) {
                self.cursor_ready = false;
                return Composition::Full;
            }
        }
        if c.cursor_visible {
            if let Some(new) = new_cursor {
                crate::cursor::save_under(back, bw, new, &mut self.cursor_under);
            } else {
                self.cursor_under.clear();
            }
            draw_cursor(
                back,
                bw,
                bh,
                c.mouse.0,
                c.mouse.1,
                c.cursor,
                c.shell.visuals.cursor_colors(),
            );
        } else {
            self.cursor_under.clear();
        }
        if !present_regions(c.shared_back_handle,back,bw,bh,&batch,&mut self.present,performance){
            self.cursor_ready=false;
            return Composition::Full;
        }
        if c.trace&&c.shared_back_handle.is_some()&&batch.len()>1{
            libdunit::println(&alloc::format!("[DAMAGE] shared batch regions={} pixels={}",batch.len(),batch.pixels()));
        }
        self.cursor_rect = new_cursor;
        self.cursor_pos = c.mouse;
        self.cursor_visible = c.cursor_visible;
        self.cursor_shape = c.cursor_shape;
        if p.pixels > 0 && (c.trace || performance.collecting()) {
            let texture: u64 = clients.iter().map(|c| c.buffers.surface.copied).sum();
            performance.partial_present(texture);
            if c.trace {
                libdunit::println(&alloc::format!(
                    "[DAMAGE] partial composed={} presented={} texture={} screen={}",
                    p.pixels,
                    batch.pixels(),
                    texture,
                    bw * bh
                ));
                if p.pixels < (bw * bh) as u64 && texture > 0 && texture <= p.pixels {
                    libdunit::println("[DAMAGE] partial frame OK");
                }
            }
        }
        if p.pixels > 0 || cursor_changed {
            Composition::Partial
        } else {
            Composition::Idle
        }
    }
}
