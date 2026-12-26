//! Shared software raster, blur, clipping and TrueType primitives.
use super::*;
pub(super) fn fill_rect(buf: &mut [u32], bw: usize, bh: usize, x: i32, y: i32, w: i32, h: i32, color: u32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let x0 = x.max(0) as usize;
    let y0 = y.max(0) as usize;
    let x1 = ((x + w).max(0) as usize).min(bw);
    let y1 = ((y + h).max(0) as usize).min(bh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for yy in y0..y1 {
        let row = yy * bw;
        buf[row + x0..row + x1].fill(color);
    }
}

// ===========================================================================
// Compositor visual effects (concept §5): alpha blending, gradients, rounded
// corners, soft shadows, backdrop blur. All integer math (no FP in userspace),
// all gated by `settings::Effects` so the flat look is one config flag away.
// ===========================================================================

/// Blend one ARGB pixel into the back buffer (bounds-checked).
#[inline]
pub(super) fn blend_pixel(buf: &mut [u32], bw: usize, bh: usize, x: i32, y: i32, src: u32) {
    if x < 0 || y < 0 || x as usize >= bw || y as usize >= bh {
        return;
    }
    let idx = y as usize * bw + x as usize;
    buf[idx] = blend(buf[idx], src);
}

/// Shift every RGB channel of `c` by `delta` (positive = lighten), clamped. Used
/// to derive gradient endpoints from a single theme color.
#[inline]
pub(super) fn shade(c: u32, delta: i32) -> u32 {
    let cl = |v: i32| v.clamp(0, 255) as u32;
    let r = ((c >> 16) & 0xFF) as i32 + delta;
    let g = ((c >> 8) & 0xFF) as i32 + delta;
    let b = (c & 0xFF) as i32 + delta;
    (cl(r) << 16) | (cl(g) << 8) | cl(b)
}

pub(super) use dunit_render::raster::lerp_color;

/// Blend a translucent solid ARGB rect into the buffer.
pub(super) fn fill_rect_alpha(buf: &mut [u32], bw: usize, bh: usize, x: i32, y: i32, w: i32, h: i32, color: u32) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(bw as i32);
    let y1 = (y + h).min(bh as i32);
    let mut py = y0;
    while py < y1 {
        let mut px = x0;
        while px < x1 {
            blend_pixel(buf, bw, bh, px, py, color);
            px += 1;
        }
        py += 1;
    }
}

/// No animation clock means instant transitions, never a frozen half-open UI.
pub(super) fn animation_time_ms() -> Option<u64> {
    let mut stats = libdunit::SystemStats::default();
    if libdunit::get_system_stats(&mut stats) < 0 || stats.uptime_available == 0
        || stats.uptime_hz == 0 { return None; }
    Some((stats.uptime_ticks / stats.uptime_hz).saturating_mul(1000)
        .saturating_add((stats.uptime_ticks % stats.uptime_hz) * 1000 / stats.uptime_hz))
}

pub(super) use dunit_render::raster::{rr_cov, RR_ALL, RR_TOP};

/// Fill a rounded rect with a flat (alpha-aware) `color`. `corners` selects which
/// corners get the arc (e.g. `RR_TOP` for a title bar). `r <= 0` = plain rect.
pub(super) fn fill_rrect(buf: &mut [u32], bw: usize, bh: usize, x: i32, y: i32, w: i32, h: i32, r: i32, corners: u8, color: u32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let r = r.max(0).min(w / 2).min(h / 2);
    let base_a = (color >> 24) & 0xFF;
    if base_a == 0 {
        return;
    }
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(bw as i32);
    let y1 = (y + h).min(bh as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let rgb = color & 0x00FF_FFFF;
    let top_cut = if corners & (dunit_render::raster::RR_TL | dunit_render::raster::RR_TR) != 0 {
        y + r
    } else {
        y
    };
    let bot_cut = if corners & (dunit_render::raster::RR_BL | dunit_render::raster::RR_BR) != 0 {
        y + h - r
    } else {
        y + h
    };
    for py in y0..y1 {
        let row = py as usize * bw;
        if r == 0 || (py >= top_cut && py < bot_cut) {
            if base_a == 255 {
                buf[row + x0 as usize..row + x1 as usize].fill(color);
            } else {
                for px in x0 as usize..x1 as usize {
                    buf[row + px] = blend(buf[row + px], color);
                }
            }
            continue;
        }
        let left_end = (x + r).clamp(x0, x1);
        let right_start = (x + w - r).clamp(left_end, x1);
        for px in x0..left_end {
            let cov = rr_cov(px, py, x, y, w, h, r, corners);
            if cov > 0 {
                let a = base_a * cov / 255;
                if a == 255 {
                    buf[row + px as usize] = 0xFF00_0000 | rgb;
                } else if a > 0 {
                    buf[row + px as usize] = blend(buf[row + px as usize], (a << 24) | rgb);
                }
            }
        }
        if base_a == 255 {
            buf[row + left_end as usize..row + right_start as usize].fill(color);
        } else {
            for px in left_end as usize..right_start as usize {
                buf[row + px] = blend(buf[row + px], color);
            }
        }
        for px in right_start..x1 {
            let cov = rr_cov(px, py, x, y, w, h, r, corners);
            if cov > 0 {
                let a = base_a * cov / 255;
                if a == 255 {
                    buf[row + px as usize] = 0xFF00_0000 | rgb;
                } else if a > 0 {
                    buf[row + px as usize] = blend(buf[row + px as usize], (a << 24) | rgb);
                }
            }
        }
    }
}

/// Fill a rounded rect with a vertical gradient (`top`..`bottom` RGB) at overall
/// opacity `alpha` (0..255), corner arcs anti-aliased. Used for glass panels,
/// title bars and buttons.
pub(super) fn fill_rrect_grad(buf: &mut [u32], bw: usize, bh: usize, x: i32, y: i32, w: i32, h: i32, r: i32, corners: u8, top: u32, bottom: u32, alpha: i32) {
    fill_rrect_grad_cutout(buf, bw, bh, x, y, w, h, r, corners, top, bottom, alpha, None);
}

pub(super) fn fill_rrect_grad_cutout(
    buf: &mut [u32],
    bw: usize,
    bh: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    r: i32,
    corners: u8,
    top: u32,
    bottom: u32,
    alpha: i32,
    cutout: Option<(i32, i32, i32, i32)>,
) {
    if w <= 0 || h <= 0 || alpha <= 0 {
        return;
    }
    let alpha = alpha.min(255) as u32;
    let r = r.max(0).min(w / 2).min(h / 2);
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(bw as i32);
    let y1 = (y + h).min(bh as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let span = (h - 1).max(1) as u32;
    let top_cut = if corners & (dunit_render::raster::RR_TL | dunit_render::raster::RR_TR) != 0 {
        y + r
    } else {
        y
    };
    let bot_cut = if corners & (dunit_render::raster::RR_BL | dunit_render::raster::RR_BR) != 0 {
        y + h - r
    } else {
        y + h
    };
    for py in y0..y1 {
        let t = ((py - y).max(0) as u32 * 255) / span;
        let row_rgb = lerp_color(top, bottom, t) & 0x00FF_FFFF;
        let row_argb = (alpha << 24) | row_rgb;
        let row = py as usize * bw;
        let straight = r == 0 || (py >= top_cut && py < bot_cut);
        let skip = cutout.filter(|&(_sx, sy, sw, sh)| sw > 0 && sh > 0 && py >= sy && py < sy + sh);
        let mut px = x0;
        while px < x1 {
            if let Some((sx, _, sw, _)) = skip {
                if px >= sx && px < sx + sw {
                    px = sx + sw;
                    continue;
                }
            }
            let seg_end = if let Some((sx, _, _, _)) = skip {
                if px < sx { sx.min(x1) } else { x1 }
            } else {
                x1
            };
            if straight {
                if alpha == 255 {
                    buf[row + px as usize..row + seg_end as usize].fill(row_argb);
                } else {
                    for ix in px as usize..seg_end as usize {
                        buf[row + ix] = blend(buf[row + ix], row_argb);
                    }
                }
                px = seg_end;
                continue;
            }
            let left_end = (x + r).clamp(px, seg_end);
            for ix in px..left_end {
                let cov = rr_cov(ix, py, x, y, w, h, r, corners);
                if cov > 0 {
                    let a = alpha * cov / 255;
                    if a == 255 {
                        buf[row + ix as usize] = 0xFF00_0000 | row_rgb;
                    } else if a > 0 {
                        buf[row + ix as usize] = blend(buf[row + ix as usize], (a << 24) | row_rgb);
                    }
                }
            }
            let right_start = (x + w - r).clamp(left_end, seg_end);
            if alpha == 255 {
                buf[row + left_end as usize..row + right_start as usize].fill(row_argb);
            } else {
                for ix in left_end as usize..right_start as usize {
                    buf[row + ix] = blend(buf[row + ix], row_argb);
                }
            }
            for ix in right_start..seg_end {
                let cov = rr_cov(ix, py, x, y, w, h, r, corners);
                if cov > 0 {
                    let a = alpha * cov / 255;
                    if a == 255 {
                        buf[row + ix as usize] = 0xFF00_0000 | row_rgb;
                    } else if a > 0 {
                        buf[row + ix as usize] = blend(buf[row + ix as usize], (a << 24) | row_rgb);
                    }
                }
            }
            px = seg_end;
        }
    }
}

/// Layered soft drop shadow under a rounded rect: `spread` nested black rounded
/// rects, each at `alpha/spread`, so overlap accumulates into a soft falloff.
/// Offset down-right a touch for a light-from-above look. The opaque window
/// interior [x,y,w,h] is skipped — it gets overdrawn, so shadowing it is wasted
/// work (this is the bulk of the pixels, so skipping keeps the effect cheap).
pub(super) fn draw_soft_shadow(skin: &dunit_style::shell::Visuals, buf: &mut [u32], bw: usize, bh: usize, x: i32, y: i32, w: i32, h: i32, r: i32, spread: i32, alpha: i32) {
    draw_shape_shadow(skin,buf,bw,bh,x,y,w,h,r,spread,alpha,false);
}

/// Rounded clients leave four transparent holes inside the bounding box.
/// Shade those too; the straight interior still skips directly to the far edge.
pub(super) fn draw_shape_shadow(skin: &dunit_style::shell::Visuals, buf: &mut [u32], bw: usize, bh: usize, x: i32, y: i32, w: i32, h: i32, r: i32, spread: i32, alpha: i32, rounded:bool) {
    if spread <= 0 || alpha <= 0 {
        return;
    }
    let per = ((alpha / spread).max(1)) as u32;
    let mut s = spread;
    while s >= 1 {
        let off = s / 2 + skin.shadow_offset;
        let (lx, ly2, lw, lh, lr) = (x - s, y - s + off, w + 2 * s, h + 2 * s, r + s);
        let x0 = lx.max(0);
        let y0 = ly2.max(0);
        let x1 = (lx + lw).min(bw as i32);
        let y1 = (ly2 + lh).min(bh as i32);
        let mut py = y0;
        while py < y1 {
            let in_row = py >= y && py < y + h;
            let mut px = x0;
            while px < x1 {
                if in_row && px >= x && px < x + w {
                    let cr = r.clamp(0, w.min(h).max(0)/2);
                    if !rounded || cr==0 || (py>=y+cr && py<y+h-cr) {
                        px = x + w;
                        continue;
                    }
                    if px>=x+cr && px<x+w-cr {
                        px=x+w-cr;
                        continue;
                    }
                    // Shadow follows the underlying surface; the later
                    // silhouette compositing masks it once, including AA edges.
                    if rr_cov(px,py,x,y,w,h,cr,RR_ALL)==255 { px+=1; continue; }
                }
                let cov = rr_cov(px, py, lx, ly2, lw, lh, lr, RR_ALL);
                if cov > 0 {
                    blend_pixel(buf, bw, bh, px, py, ((per * cov / 255) << 24) | (skin.shadow_color & 0x00ff_ffff));
                }
                px += 1;
            }
            py += 1;
        }
        s -= 1;
    }
}

pub(super) use dunit_render::blur::{box_h, box_v};

/// Separable box blur of a sub-region of the back buffer (the acrylic backdrop
/// under the panel/menu/dock). `tmp_a`/`tmp_b` are ping-pong scratch buffers
/// allocated once by the caller; a region larger than the scratch is skipped.
/// `iters` box passes ≈ a Gaussian. Integer-only, O(region) per pass.
pub(super) fn blur_region(buf: &mut [u32], bw: usize, bh: usize, rx: i32, ry: i32, rw: i32, rh: i32, radius: i32, iters: i32, tmp_a: &mut [u32], tmp_b: &mut [u32]) {
    blur_rounded_region(buf,bw,bh,rx,ry,rw,rh,radius,iters,0,tmp_a,tmp_b);
}

/// Filter the sampled underlay, but composite through the same coverage used
/// by the subsequent fill. No rectangular halo outside glass panes.
pub(super) fn blur_rounded_region(buf: &mut [u32], bw: usize, bh: usize, rx: i32, ry: i32, rw: i32, rh: i32, radius: i32, iters: i32, corner: i32, tmp_a: &mut [u32], tmp_b: &mut [u32]) {
    if radius <= 0 || iters <= 0 {
        return;
    }
    let x0 = rx.max(0) as usize;
    let y0 = ry.max(0) as usize;
    let x1 = ((rx + rw).max(0) as usize).min(bw);
    let y1 = ((ry + rh).max(0) as usize).min(bh);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let w = x1 - x0;
    let h = y1 - y0;
    if w * h > tmp_a.len() || w * h > tmp_b.len() {
        return;
    }
    for yy in 0..h {
        let dr = yy * w;
        let sr = (y0 + yy) * bw + x0;
        tmp_a[dr..dr + w].copy_from_slice(&buf[sr..sr + w]);
    }
    let r = radius as usize;
    for _ in 0..iters {
        box_h(tmp_a, tmp_b, w, h, r);
        box_v(tmp_b, tmp_a, w, h, r);
    }
    for yy in 0..h {
        let sr = yy * w;
        let dr = (y0 + yy) * bw + x0;
        super::corner_clip::write_filtered_row(&mut buf[dr..dr+w],&tmp_a[sr..sr+w],
            x0 as i32,(y0+yy) as i32,(rx,ry,rw,rh),corner);
    }
}

/// One-pixel inside specular rim. Use the exact difference between two
/// rounded coverages and avoid scanning the fully covered interior.
pub(super) fn glass_edge(buf:&mut [u32], bw:usize, bh:usize, rect:(i32,i32,i32,i32), radius:i32, alpha:i32) {
    if alpha <= 0 { return; }
    let (x,y,w,h)=rect;
    if w<3 || h<3 { return; }
    let r = radius.clamp(0,w.min(h)/2);
    for py in y.max(0)..(y+h).min(bh as i32) {
        let edge = if py == y || py == y+h-1 { w } else if py < y+r+1 || py >= y+h-r-1 { r+1 } else { 1 };
        let left = (x+edge).min(x+w);
        let right = (x+w-edge).max(left);
        for px in (x.max(0)..left.min(bw as i32)).chain(right.max(0)..(x+w).min(bw as i32)) {
            let outer=rr_cov(px,py,x,y,w,h,r,RR_ALL);
            let inner=if px>x && px<x+w-1 && py>y && py<y+h-1 {
                rr_cov(px,py,x+1,y+1,w-2,h-2,(r-1).max(0),RR_ALL)
            } else { 0 };
            let op=outer.saturating_sub(inner)*alpha.min(255) as u32/255;
            if op>0 { blend_pixel(buf,bw,bh,px,py,(op<<24)|0xffffff); }
        }
    }
}

/// Clip the rect `(x, y, w, h)` to the `bw*bh` framebuffer, returning
/// `(x0, y0, cw, ch)` in buffer pixels (`cw == 0` or `ch == 0` = fully off-screen).
pub(super) fn clip_to_screen(x: i32, y: i32, w: i32, h: i32, bw: usize, bh: usize) -> (usize, usize, usize, usize) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(bw as i32);
    let y1 = (y + h).min(bh as i32);
    if x1 <= x0 || y1 <= y0 {
        return (0, 0, 0, 0);
    }
    (x0 as usize, y0 as usize, (x1 - x0) as usize, (y1 - y0) as usize)
}

/// Blit a client's surface into the back buffer at (x, y), clipped. `argb`
/// selects the compositing rule per the format the client imported its buffer
/// with (captured in `ClientState.format`, mirrored into `Win.format`):
///   * XRGB8888 (`argb == false`): the surface is opaque — a straight copy, the
///     fast path; the top 8 bits are "don't care" so we never read them.
///   * ARGB8888 (`argb == true`):  the surface carries a straight-alpha channel
///     (e.g. a terminal with a translucent background) — src-over blend each
///     pixel over the already-composited desktop so the wallpaper/windows behind
///     show through, while opaque pixels (text, icons: alpha 255) overwrite.
/// Window opacity modulates the source alpha before blending.
pub(super) fn blit_surface(
    buf: &mut [u32],
    bw: usize,
    bh: usize,
    x: i32,
    y: i32,
    src: &[u32],
    sw: usize,
    sh: usize,
    argb: bool,
    opacity: u8,
) {
    let (dx0, dy0, cw, ch) = clip_to_screen(x, y, sw as i32, sh as i32, bw, bh);
    if cw == 0 || ch == 0 {
        return;
    }
    let sx0 = (dx0 as i32 - x) as usize;
    let sy0 = (dy0 as i32 - y) as usize;
    for ry in 0..ch {
        let drow = &mut buf[(dy0 + ry) * bw + dx0..(dy0 + ry) * bw + dx0 + cw];
        let srow = &src[(sy0 + ry) * sw + sx0..(sy0 + ry) * sw + sx0 + cw];
        if opacity == 255 {
            if argb {
                crate::composite::blend_span(drow, srow);
            } else {
                for (dst, &pixel) in drow.iter_mut().zip(srow) {
                    *dst = 0xff00_0000 | pixel;
                }
            }
        } else {
            let opacity = u32::from(opacity);
            for (dst, &pixel) in drow.iter_mut().zip(srow) {
                let alpha = if argb {
                    (pixel >> 24) * opacity / 255
                } else {
                    opacity
                };
                *dst = blend(*dst, (alpha << 24) | (pixel & 0x00ff_ffff));
            }
        }
    }
}
pub(super) use crate::cursor::draw_cursor;
// ===========================================================================
// DWM shell — top panel / taskbar (M4 slice 5)
// ===========================================================================
//
// A compositor-owned panel across the top of the screen: a launcher glyph on
// the left, one taskbar button per live window (click to raise + focus) in the
// middle, and an uptime clock on the right. The panel is drawn on top of every
// window each tick and its band is reserved — windows are kept below it and
// pointer input over the panel is consumed by the shell, never forwarded to a
// client.

// Panel/launcher/taskbar/menu geometry now lives in `settings::Layout` (loaded
// from the `[layout]` TOML table); `max_windows` there also caps launcher spawns
// so a stuck loop cannot fork the machine to death.

// The application registry (ids, names, exec paths, icons, labels) and the
// dock / launcher / autostart lists are no longer hardcoded here: they live in
// `settings::Applications`, built from the `[application.*]` / `[dock]` /
// `[launcher]` / `[startup]` TOML tables (baseline in `Applications::baseline`).
// A window's `app` field is an index into that live registry (0xFF = unknown).

// Shell-content geometry is laid out along the panel's MAIN axis (X for a
// top/bottom panel, Y for a left/right panel) so one set of helpers serves all
// four edges. `panel_slot` maps a 1-D span on the main axis to a screen rect
// spanning the full cross-axis thickness; `inset_cross` trims the cross axis.
// For the default top panel these reproduce the old fixed geometry byte-for-byte.

/// The panel strip itself: `ly.panel_h` thick, flush against `panel_edge`, owning
/// its corners (offset 0). For the default top panel this is `(0, 0, bw, panel_h)`.
pub(super) fn panel_strip(ly: &Layout, ins: &Insets, edge: Edge, bw: usize, bh: usize) -> (i32, i32, i32, i32) {
    strip_rect(edge, ly.panel_h, 0, ins, bw, bh)
}

/// Top-left origin `(x, y)` of the launcher dropdown, flying out PERPENDICULAR to
/// the panel edge: below a top panel, above a bottom panel, right of a left panel,
/// left of a right panel. `item_count` sizes the "above" case. The menu itself is
/// always a vertical list of `menu_item_h` rows.
pub(super) fn menu_origin(ly: &Layout, edge: Edge, panel: (i32, i32, i32, i32), item_count: i32) -> (i32, i32) {
    let (px, py, pw, ph) = panel;
    let full_h = item_count * ly.menu_item_h;
    match edge {
        Edge::Top => (px, py + ph),
        Edge::Bottom => (px, py - full_h),
        Edge::Left => (px + pw, py),
        Edge::Right => (px - ly.menu_w, py),
    }
}

/// Rect of the i-th launcher-menu entry, stacked vertically from `origin`.
pub(super) fn menu_item_rect(ly: &Layout, origin: (i32, i32), i: i32) -> (i32, i32, i32, i32) {
    (origin.0, origin.1 + i * ly.menu_item_h, ly.menu_w, ly.menu_item_h)
}

/// Quick-settings flyout card: `rows` toggle rows flying out PERPENDICULAR to the
/// panel edge from the applet cell (same convention as the launcher `menu_origin`).
pub(super) fn qs_flyout_rect(ly: &Layout, skin:&dunit_style::shell::Visuals, edge:Edge,
    applet:(i32,i32,i32,i32), tiles:bool, bw:usize, bh:usize)->(i32,i32,i32,i32) {
    let (ax,ay,aw,ah)=applet;
    let (w,h) = skin.qs_size(ly.menu_item_h, if tiles { 6 } else { 2 });
    let (w,h) = (w.min(bw as i32),h.min(bh as i32));
    let (x,y) = match edge {
        Edge::Top => (ax,ay+ah),
        Edge::Bottom => (ax,ay-h),
        Edge::Left => (ax+aw,ay),
        Edge::Right => (ax-w,ay),
    };
    (x.clamp(0,bw as i32-w),y.clamp(0,bh as i32-h),w,h)
}

/// Geometry is shared by hit testing and paint, including the gutter.
pub(super) fn qs_row_rect(ly:&Layout,skin:&dunit_style::shell::Visuals,
    rect:(i32,i32,i32,i32), i:i32, tiles:bool)->(i32,i32,i32,i32) {
    if !tiles { return skin.qs_row(rect,ly.menu_item_h,i); }
    let p=skin.qs_padding.min(rect.2/6).min(rect.3/4);
    let span=(rect.2-3*p).max(0);
    let w=span/2;
    let unit=((rect.3-2*p)/6).max(0);
    let y=rect.1+p+unit;
    match i {
        0|1 => (rect.0+p+i*(w+p),y,if i==0 { w } else { span-w },2*unit),
        2 => (rect.0+p, y+2*unit+p, rect.2-2*p,(2*unit-p).max(0)),
        _ => (rect.0+p,y+4*unit+p,rect.2-2*p,(unit-p).max(0)),
    }
}

/// True when the point is inside `rect`.
pub(super) fn in_rect(rect: (i32, i32, i32, i32), x: i32, y: i32) -> bool {
    x >= rect.0 && x < rect.0 + rect.2 && y >= rect.1 && y < rect.1 + rect.3
}

/// Legacy numeric call sites use the same configured TrueType font as shell text.
pub(super) fn draw_shell_text(buf:&mut[u32],bw:usize,bh:usize,font:Option<&Font>,x:i32,y:i32,px:i32,color:u32,s:&[u8])->i32 {
    match (font,core::str::from_utf8(s)) {
        (Some(font),Ok(text))=>draw_text_ttf_alpha(buf,bw,bh,font,x,y+px,px as f32,text,color,color>>24),
        _=>x,
    }
}

/// Write a zero-padded two-digit value into `out[off..off+2]`.


// --- Crisp TTF text for the shell (panel titles, window titles, tray) --------
// All user-visible shell text uses the configured TrueType font.

/// Load the configured TTF from the VFS, falling back to the shipped default
/// font in the initrd (/assets/fonts) — assets live on the filesystem, not baked
/// into the ELF. The live font path is a config knob (`[desktop] font`). `None`
/// only if even the default font fails to parse; the caller reports the error.
pub(super) fn load_font_path(path:&str)->Option<Font>{
    if let Some(bytes) = libdunit::read_binary(path, 4 * 1024 * 1024) {
        if let Ok(f) = Font::parse(bytes) {
            return Some(f);
        }
    }
    libdunit::read_binary("/assets/fonts/DejaVuSans.ttf", 4 * 1024 * 1024).and_then(|b| Font::parse(b).ok())
}

pub(super) fn round_i32(v: f32) -> i32 {
    if v <= 0.0 {
        0
    } else {
        (v + 0.5) as i32
    }
}

/// Total advance width of `text` at `px`, rounded to whole pixels.
pub(super) fn text_width_ttf(font: &Font, text: &str, px: f32) -> i32 {
    round_i32(font.layout_line(text, px).1)
}

/// Draw one line of TTF `text` into the back buffer with its left edge at `x`
/// and baseline at `baseline`, blending each glyph's 8-bit coverage as alpha
/// over packed ARGB `color`. Returns the x just past the last glyph.
pub(super) fn draw_text_ttf(
    back: &mut [u32],
    bw: usize,
    bh: usize,
    font: &Font,
    x: i32,
    baseline: i32,
    px: f32,
    text: &str,
    color: u32,
) -> i32 {

    draw_text_ttf_alpha(back,bw,bh,font,x,baseline,px,text,color,255)
}
pub(super) fn draw_text_ttf_alpha(
    back: &mut [u32],
    bw: usize,
    bh: usize,
    font: &Font,
    x: i32,
    baseline: i32,
    px: f32,
    text: &str,
    color: u32,
    opacity:u32,
) -> i32 {
    draw_text_ttf_alpha_clipped(back, bw, bh, font, x, baseline, px, text, color,
        opacity, (0, 0, bw as i32, bh as i32))
}

pub(super) fn draw_text_ttf_alpha_clipped(
    back: &mut [u32], bw: usize, bh: usize, font: &Font,
    x: i32, baseline: i32, px: f32, text: &str, color: u32, opacity: u32,
    clip: (i32, i32, i32, i32),
) -> i32 {
    let rgb = color & 0x00FF_FFFF;
    let (glyphs, adv) = font.layout_line(text, px);
    for g in glyphs {
        if let Some(bmp) = font.rasterize(g.glyph, px) {
            let ox = x + round_i32(g.x) + bmp.left;
            let oy = baseline - bmp.top;
            for row in 0..bmp.height {
                for col in 0..bmp.width {
                    let cov = bmp.coverage[row * bmp.width + col] as u32*opacity.min(255)/255;
                    if cov == 0 || !in_rect(clip, ox + col as i32, oy + row as i32) {
                        continue;
                    }
                    blend_pixel(back, bw, bh, ox + col as i32, oy + row as i32, (cov << 24) | rgb);
                }
            }
        }
    }
    x + round_i32(adv)
}

// Opt-in G3 experiment: complete small cards, not tiled large panels. The
// native fixed shader only reads its own immutable tile (edge clamp), unlike
// the CPU filter's full external halo. Do not select this for normal desktop
// builds or claim output parity. CPU handles every unsupported or failed case.
#[cfg(feature="private-g3-glass")]
fn try_gpu_card(
    buf:&mut[u32],bw:usize,bh:usize,r:(i32,i32,i32,i32),radius:i32,
    blur:i32,iters:i32,glass:dunit_style::shell::GlassMaterial,a:&mut Vec<u32>,
    mut cache:Option<&mut crate::glass_cache::Cache>,
)->bool{
    use core::sync::atomic::{AtomicBool,AtomicU8,Ordering};
    static CACHE_HIT_LOGGED:AtomicBool=AtomicBool::new(false);
    static STATE:AtomicU8=AtomicU8::new(0);
    // Only opt into supported material values, not silent clamps.
    let(x,y,w,h)=r;
    if !glass.physical()||x<0||y<0||w<=0||h<=0||w>127||h>127||
        (x as usize).checked_add(w as usize).is_none_or(|v|v>bw)||
        (y as usize).checked_add(h as usize).is_none_or(|v|v>bh)||
        bw.checked_mul(bh).is_none_or(|n|n>buf.len())||
        radius<0||radius>64||radius>w.min(h)/2||blur<0||blur>8||iters>1||(blur>0&&iters!=1)||
        glass.refraction<0||glass.refraction>16{return false;}
    if STATE.load(Ordering::Acquire)==2{return false;}
    let limits=match libdunit::display_gpu::glass_query(){
        Ok(limits)=>limits,
        Err(_)=>{STATE.store(2,Ordering::Release);return false;}
    };
    if w as u16>limits.max_width||h as u16>limits.max_height{return false;}
    // The device query always precedes reuse: a failed/recovered device can
    // never return a stale GPU approximation instead of native CPU optics.
    let key=crate::glass_cache::Key{backend:crate::glass_cache::Backend::Gpu,
        screen:(bw,bh),rect:r,radius,glass,blur,passes:iters};
    if let Some(c)=cache.as_deref_mut(){
        if c.begin(buf,key)==crate::glass_cache::Begin::Hit{
            if !CACHE_HIT_LOGGED.swap(true,Ordering::AcqRel) {
                libdunit::println("[G3-SHADER] exact backdrop reused");
            }
            return true;
        }
    }
    let n=w as usize*h as usize;
    if a.len()<n {
        if a.try_reserve(n-a.len()).is_err(){if let Some(c)=cache.as_deref_mut(){c.abort();}return false;}
        a.resize(n,0);
    }
    for dy in 0..h as usize {
        let start=(y as usize+dy)*bw+x as usize;
        a[dy*w as usize..(dy+1)*w as usize].copy_from_slice(&buf[start..start+w as usize]);
    }
    // Existing compositor tint/children still own color and content layers.
    // GPU adds its own approximate bezel reflection before the normal WM
    // tint/glint. This experimental pass is intentionally not pixel parity.
    let start=crate::frame_runtime::monotonic_ns().ok();
    let status=libdunit::display_gpu::glass(w as u32,h as u32,radius as u32,
        blur as u32,glass.refraction as u32,0,&mut a[..n]);
    let end=crate::frame_runtime::monotonic_ns().ok();
    if status!=0 {if let Some(c)=cache.as_deref_mut(){c.abort();}STATE.store(2,Ordering::Release);return false;}
    for dy in 0..h as usize {
        let start=(y as usize+dy)*bw+x as usize;
        buf[start..start+w as usize].copy_from_slice(&a[dy*w as usize..(dy+1)*w as usize]);
    }
    if let Some(c)=cache{c.finish(buf,key);}
    if STATE.swap(1,Ordering::AcqRel)==0 {
        libdunit::println("[G3-SHADER] composed complete small card; experimental");
        if let (Some(a),Some(b))=(start,end) {
            libdunit::println(&alloc::format!("[G3-SHADER] {}x{} card submit+readback ns={}",w,h,b.saturating_sub(a)));
        }
    }
    true
}

/// Optical alterations are independent of the existing Blur toggle.
pub(super) fn glass_backdrop(buf:&mut[u32],bw:usize,bh:usize,r:(i32,i32,i32,i32),
    radius:i32,blur:i32,iters:i32,glass:dunit_style::shell::GlassMaterial,a:&mut Vec<u32>,b:&mut Vec<u32>) {
    glass_backdrop_inner(buf,bw,bh,r,radius,blur,iters,glass,a,b,None);
}
/// Only a persistent desktop widget owns a bounded optical cache. Shell
/// overlays and window painting keep their existing uncached behavior.
pub(super) fn glass_backdrop_cached(buf:&mut[u32],bw:usize,bh:usize,r:(i32,i32,i32,i32),
    radius:i32,blur:i32,iters:i32,glass:dunit_style::shell::GlassMaterial,a:&mut Vec<u32>,b:&mut Vec<u32>,
    cache:&mut crate::glass_cache::Cache) {
    glass_backdrop_inner(buf,bw,bh,r,radius,blur,iters,glass,a,b,Some(cache));
}
fn glass_backdrop_inner(buf:&mut[u32],bw:usize,bh:usize,r:(i32,i32,i32,i32),
    radius:i32,blur:i32,iters:i32,glass:dunit_style::shell::GlassMaterial,a:&mut Vec<u32>,b:&mut Vec<u32>,
    mut cache:Option<&mut crate::glass_cache::Cache>) {
    #[cfg(feature="private-g3-glass")]
    if try_gpu_card(buf,bw,bh,r,radius,blur,iters,glass,a,cache.as_deref_mut()){return;}
    let m=crate::liquid_glass::Material::from_style(glass);
    let key=crate::glass_cache::Key{backend:crate::glass_cache::Backend::Cpu,
        screen:(bw,bh),rect:r,radius,glass,blur,passes:iters};
    let mut capture=false;
    if glass.physical() && (m.strength>0 || (blur>0 && iters>0)){
        if let Some(c)=cache.as_deref_mut(){
            match c.begin(buf,key){
                crate::glass_cache::Begin::Hit=>return,
                crate::glass_cache::Begin::Capture=>capture=true,
                crate::glass_cache::Begin::Bypass=>{},
            }
        }
    }
    if crate::liquid_glass::refract(buf,bw,bh,r,radius,m,blur,iters,a,b){
        if capture {if let Some(c)=cache{c.finish(buf,key);}}
    }else{
        // A temporary allocation failure must not memoize degraded optics.
        if let Some(c)=cache{c.abort();}
        blur_rounded_region(buf,bw,bh,r.0,r.1,r.2,r.3,blur,iters,radius,a,b);
    }
}
pub(super) fn glass_specular(buf:&mut[u32],bw:usize,bh:usize,r:(i32,i32,i32,i32),
    radius:i32,glass:dunit_style::shell::GlassMaterial){
    crate::liquid_glass::glint(buf,bw,bh,r,radius,
        crate::liquid_glass::Material::from_style(glass));
}
