//! Pure shell geometry shared by hit testing and painting.
use dunit_style::shell::{GlassMaterial, Visuals};

pub type Rect = (i32, i32, i32, i32);

/// The physical optical rim alone consumes the live hover point. Manual glass
/// has a fixed directional highlight, and zero highlight paints no rim.
pub fn glass_pointer(glass: GlassMaterial, hot: Option<(i32, i32)>) -> Option<(i32, i32)> {
    hot.filter(|_| glass.physical() && glass.highlight > 0)
}
pub fn intersect(a: Rect, b: Rect) -> Rect {
    let x = a.0.max(b.0);
    let y = a.1.max(b.1);
    (
        x,
        y,
        (a.0 + a.2).min(b.0 + b.2).saturating_sub(x).max(0),
        (a.1 + a.3).min(b.1 + b.3).saturating_sub(y).max(0),
    )
}
pub fn item_rect(r: Rect, horizontal: bool, index: usize, count: usize, gap: i32) -> Rect {
    if count == 0 || index >= count {
        return (r.0, r.1, 0, 0);
    }
    let n = count as i32;
    let i = index as i32;
    let length = if horizontal { r.2 } else { r.3 }.max(0);
    let gap = if n > 1 {
        gap.max(0).min(length / (n - 1))
    } else {
        0
    };
    let usable = (length - gap * (n - 1)).max(0);
    // Distribute remainder pixels rather than losing the final item at the edge.
    let start = usable * i / n + i * gap;
    let end = usable * (i + 1) / n + i * gap;
    if horizontal {
        (r.0 + start, r.1, end - start, r.3.max(0))
    } else {
        (r.0, r.1 + start, r.2.max(0), end - start)
    }
}
pub fn popup(
    anchor: Rect,
    width: i32,
    height: i32,
    count: usize,
    presentation: &str,
    skin: &Visuals,
) -> Rect {
    let n = count.max(1) as i32;
    let (w, h) = match presentation {
        "list" => (
            skin.group_list_width,
            n * skin.group_row_height + 2 * skin.group_padding,
        ),
        "fan" => (
            skin.group_fan_size + (n - 1) * skin.group_fan_step_x + 2 * skin.group_padding,
            skin.group_fan_size + (n - 1) * skin.group_fan_step_y + 2 * skin.group_padding,
        ),
        _ => (
            n.min(skin.group_columns) * skin.group_grid_cell + 2 * skin.group_padding,
            ((n + skin.group_columns - 1) / skin.group_columns) * skin.group_grid_cell
                + 2 * skin.group_padding,
        ),
    };
    let w = w.min(width.max(1));
    let h = h.min(height.max(1));
    let x = (anchor.0 + anchor.2 / 2 - w / 2).clamp(0, (width - w).max(0));
    let y = if anchor.1 >= h {
        anchor.1 - h
    } else {
        anchor.1 + anchor.3
    }
    .clamp(0, (height - h).max(0));
    (x, y, w, h)
}
/// Command menus align with the anchor's leading edge and clamp to the output.
/// Row size fits text while keeping the menu usable on compact displays.
pub fn commands_popup(anchor: Rect, width: i32, height: i32, count: usize,
    menu_width: i32, row_h: i32, pad: i32) -> Rect {
    let w = menu_width.max(1).min(width.max(1));
    let h = (row_h.max(1) * count.max(1) as i32 + 2 * pad.max(0)).min(height.max(1));
    let x = anchor.0.clamp(0, (width - w).max(0));
    let y = if anchor.1 + anchor.3 + h <= height {
        anchor.1 + anchor.3
    } else {
        anchor.1 - h
    }.clamp(0, (height - h).max(0));
    (x, y, w, h)
}
pub fn command_row(r: Rect, index: usize, count: usize, pad: i32) -> Rect {
    let p = pad.max(0).min(r.2.min(r.3).max(0) / 2);
    item_rect((r.0 + p, r.1 + p, r.2 - 2*p, r.3 - 2*p),
        false, index, count, 0)
}
pub fn group_cell(r: Rect, index: usize, count: usize, presentation: &str, skin: &Visuals) -> Rect {
    if count == 0 || index >= count {
        return (r.0, r.1, 0, 0);
    }
    let pad = skin.group_padding.min(r.2.min(r.3).max(0) / 2);
    let inner = (
        r.0 + pad,
        r.1 + pad,
        (r.2 - pad * 2).max(0),
        (r.3 - pad * 2).max(0),
    );
    if presentation == "list" {
        return item_rect(inner, false, index, count, 0);
    }
    if presentation == "fan" {
        let size = skin.group_fan_size.min(inner.2).min(inner.3).max(0);
        let steps = count.saturating_sub(1).max(1) as i32;
        return (
            inner.0 + (inner.2 - size) * index as i32 / steps,
            inner.1 + (inner.3 - size) * index as i32 / steps,
            size,
            size,
        );
    }
    let columns = count.min(skin.group_columns as usize).max(1);
    let rows = count.div_ceil(columns);
    let row = item_rect(inner, false, index / columns, rows, 0);
    item_rect(row, true, index % columns, columns, 0)
}
/// Integer Bhaskara sine approximation. Unlike polygon interpolation, the hand
/// keeps approximately constant length while moving between clock markers.
fn sine(phase: u64, period: u64) -> i32 {
    let p = period.max(1);
    let phase = phase % p;
    let negative = phase >= p / 2;
    let x = ((phase * 2048 / p) % 1024) as i64;
    let product = x * (1024 - x);
    let value = 16 * product * 1024 / (5 * 1024 * 1024 - 4 * product);
    if negative {
        -(value as i32)
    } else {
        value as i32
    }
}
pub fn hand_endpoint(radius: i32, phase: u64, period: u64) -> (i32, i32) {
    let p = period.max(4);
    let x = sine(phase, p);
    let y = -sine((phase % p + p / 4) % p, p);
    (x * radius / 1024, y * radius / 1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn metrics() -> Visuals {
        let base = dunit_style::parse(include_str!("../../../../assets/dwm/sdk/dark.dss")).unwrap();
        let sheet = dunit_style::parse_with_tokens(
            include_str!("../../../../assets/dwm/sdk/shell.dss"),
            &base.tokens,
        )
        .unwrap();
        Visuals::from_tokens(&sheet.tokens).unwrap()
    }
    fn inside(a: Rect, b: Rect) -> bool {
        a.0 >= b.0 && a.1 >= b.1 && a.0 + a.2 <= b.0 + b.2 && a.1 + a.3 <= b.1 + b.3
    }
    #[test]
    fn glass_pointer_tracks_only_enabled_physical_glint() {
        use dunit_style::shell::GlassPreset;
        let a = Some((31, 48));
        let b = Some((32, 48));
        for preset in [GlassPreset::Regular, GlassPreset::Clear] {
            let glass = GlassMaterial::preset(preset);
            assert_eq!(glass_pointer(glass, a), a);
            assert_ne!(glass_pointer(glass, a), glass_pointer(glass, b));
            assert_eq!(glass_pointer(glass, None), None);
            // Refraction is independent of the live highlight.
            assert_eq!(glass_pointer(GlassMaterial { refraction: 0, ..glass }, a), a);
            assert_eq!(glass_pointer(GlassMaterial { highlight: 0, ..glass }, a), None);
        }
        let manual = GlassMaterial { highlight: 185, ..GlassMaterial::default() };
        assert_eq!(glass_pointer(manual, a), None);
        assert_eq!(glass_pointer(GlassMaterial::preset(GlassPreset::None), b), None);
    }
    #[test]
    fn command_rows_align_to_panel_and_fit_output() {
        let r = commands_popup((50, 0, 60, 28), 400, 300, 5, 240, 26, 6);
        assert_eq!(r, (50, 28, 240, 142));
        for i in 0..5 {
            assert!(inside(command_row(r, i, 5, 6), r));
        }
        let r = commands_popup((310, 210, 8, 24), 320, 240, 16, 280, 32, 6);
        assert!(inside(r, (0, 0, 320, 240)));
        for i in 0..16 {
            assert!(inside(command_row(r, i, 16, 6), r));
        }
    }
    #[test]
    fn items_stay_clipped_with_large_gaps_and_preserve_remainder() {
        let r = (5, 9, 101, 23);
        for gap in [0, 2, 80, 16384] {
            for i in 0..7 {
                assert!(inside(item_rect(r, true, i, 7, gap), r));
            }
        }
        let last = item_rect(r, true, 6, 7, 2);
        assert_eq!(last.0 + last.2, 106);
        assert_eq!(item_rect(r, true, 0, 0, 0).2, 0);
    }
    #[test]
    fn popup_cells_fit_small_displays_for_every_presentation() {
        for presentation in ["grid", "list", "fan"] {
            for n in [1, 4, 5, 32] {
                let r = popup((300, 220, 20, 20), 320, 240, n, presentation, &metrics());
                assert!(inside(r, (0, 0, 320, 240)));
                for i in 0..n {
                    assert!(inside(group_cell(r, i, n, presentation, &metrics()), r));
                }
            }
        }
    }
    #[test]
    fn selected_group_metrics_change_popup_and_hit_cells_together() {
        let base = dunit_style::parse(include_str!("../../../../assets/dwm/sdk/dark.dss")).unwrap();
        let source = format!(
            "{}\n$shell-group-columns:2; $shell-group-grid-cell:48; $shell-group-padding:10;",
            include_str!("../../../../assets/dwm/sdk/shell.dss")
        );
        let sheet = dunit_style::parse_with_tokens(&source, &base.tokens).unwrap();
        let skin = Visuals::from_tokens(&sheet.tokens).unwrap();
        let r = popup((100, 300, 40, 40), 800, 600, 5, "grid", &skin);
        assert_eq!((r.2, r.3), (116, 164));
        let cell = group_cell(r, 2, 5, "grid", &skin);
        assert_eq!((cell.0, cell.1), (r.0 + 10, r.1 + 58));
        assert!(inside(cell, r));
        assert_ne!(cell, group_cell(r, 2, 5, "grid", &metrics()));
    }
    #[test]
    fn fan_has_distinct_overlapping_cards() {
        let r = popup((100, 100, 40, 40), 800, 600, 5, "fan", &metrics());
        let a = group_cell(r, 0, 5, "fan", &metrics());
        let b = group_cell(r, 1, 5, "fan", &metrics());
        assert!(b.0 > a.0 && b.1 > a.1);
        assert!(intersect(a, b).2 > 0);
    }
    #[test]
    fn intersection_removes_offscreen_left_and_top_parts() {
        assert_eq!(
            intersect((-20, -10, 30, 20), (0, 0, 100, 100)),
            (0, 0, 10, 10)
        );
        assert_eq!(intersect((110, 0, 10, 10), (0, 0, 100, 100)).2, 0);
    }
    #[test]
    fn clock_hands_keep_radius_and_move_between_second_ticks() {
        assert_eq!(hand_endpoint(100, 0, 60000), (0, -100));
        assert_eq!(hand_endpoint(100, 15000, 60000), (100, 0));
        assert_ne!(hand_endpoint(100, 0, 60000), hand_endpoint(100, 500, 60000));
        for phase in (0..60000).step_by(500) {
            let (x, y) = hand_endpoint(100, phase, 60000);
            assert!((9700..=10200).contains(&(x * x + y * y)));
        }
    }
}
