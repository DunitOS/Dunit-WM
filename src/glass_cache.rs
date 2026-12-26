//! Exact-input, single-entry optical backdrop cache for one desktop widget.
//! A hit is allowed only with identical renderer, geometry, material, and
//! source pixels (including the CPU optics halo). Tint, glint, text and
//! cursor remain live paint; this caches neither a complete frame nor UI.
use alloc::vec::Vec;
use dunit_style::shell::GlassMaterial;

// At most eight widgets exist. Bound each retained source to 256 KiB and
// each result to 127*127 pixels. Larger/clipped/striped optical regions
// follow the existing uncached path; no rendering quality is reduced.
const MAX_EXTENT: usize = 127;
const MAX_INPUT: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Backend {
    Cpu,
    // Constructed only by the explicitly enabled G3 path and tests.
    #[allow(dead_code)]
    Gpu,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Key {
    pub backend: Backend,
    pub screen: (usize, usize),
    pub rect: (i32, i32, i32, i32),
    pub radius: i32,
    pub glass: GlassMaterial,
    pub blur: i32,
    pub passes: i32,
}

#[derive(Clone, Copy)]
struct Region {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}
impl Region {
    fn pixels(self) -> Option<usize> {
        self.w.checked_mul(self.h)
    }
    fn rows(self, stride: usize) -> impl Iterator<Item = core::ops::Range<usize>> {
        (self.y..self.y + self.h).map(move |y| {
            let start = y * stride + self.x;
            start..start + self.w
        })
    }
}
impl Key {
    fn regions(self, buf_len: usize) -> Option<(Region, Region)> {
        let (bw, bh) = self.screen;
        if bw.checked_mul(bh)? > buf_len {
            return None;
        }
        let (x, y, w, h) = self.rect;
        let (x, y, w, h) = (
            usize::try_from(x).ok()?,
            usize::try_from(y).ok()?,
            usize::try_from(w).ok()?,
            usize::try_from(h).ok()?,
        );
        if w == 0 || h == 0 || w > MAX_EXTENT || h > MAX_EXTENT {
            return None;
        }
        let right = x.checked_add(w)?;
        let bottom = y.checked_add(h)?;
        if right > bw || bottom > bh {
            return None;
        }
        let output = Region { x, y, w, h };
        // CPU refract_region's immutable snapshot includes displacement,
        // multipass blur support and one interpolation pixel. GPU's current
        // fixed shader reads only the copied tile. Match these exact domains.
        let pad = match self.backend {
            Backend::Gpu => 0,
            Backend::Cpu => {
                self.glass.refraction.clamp(0, 24) as usize
                    + self.blur.clamp(0, 32) as usize * self.passes.clamp(0, 4) as usize
                    + 1
            }
        };
        let sx = x.saturating_sub(pad);
        let sy = y.saturating_sub(pad);
        let source = Region {
            x: sx,
            y: sy,
            w: right.saturating_add(pad).min(bw) - sx,
            h: bottom.saturating_add(pad).min(bh) - sy,
        };
        if source.pixels()? > MAX_INPUT {
            return None;
        }
        Some((source, output))
    }
}
fn ensure(v: &mut Vec<u32>, n: usize) -> bool {
    if v.len() < n {
        if v.try_reserve_exact(n - v.len()).is_err() {
            return false;
        }
        v.resize(n, 0);
    }
    true
}

#[derive(Default)]
pub(super) struct Cache {
    pending: Option<Key>,
    valid: Option<Key>,
    source: Vec<u32>,
    result: Vec<u32>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Begin {
    Hit,
    Capture,
    Bypass,
}

impl Cache {
    /// Compare all source pixels, never a probabilistic hash. On a hit, write
    /// only the cached rectangle; untouched corner pixels are also identical
    /// because the original complete input was compared.
    pub fn begin(&mut self, buf: &mut [u32], key: Key) -> Begin {
        let Some((source, output)) = key.regions(buf.len()) else {
            self.abort();
            return Begin::Bypass;
        };
        let stride = key.screen.0;
        let n = source.pixels().unwrap();
        let m = output.pixels().unwrap();
        if self.valid == Some(key)
            && self.source.len() >= n
            && self.result.len() >= m
            && source
                .rows(stride)
                .zip(self.source[..n].chunks_exact(source.w))
                .all(|(row, old)| &buf[row] == old)
        {
            for (row, old) in output
                .rows(stride)
                .zip(self.result[..m].chunks_exact(output.w))
            {
                buf[row].copy_from_slice(old);
            }
            self.pending = None;
            return Begin::Hit;
        }
        self.abort();
        if !ensure(&mut self.source, n) || !ensure(&mut self.result, m) {
            return Begin::Bypass;
        }
        for (row, target) in source
            .rows(stride)
            .zip(self.source[..n].chunks_exact_mut(source.w))
        {
            target.copy_from_slice(&buf[row]);
        }
        self.pending = Some(key);
        Begin::Capture
    }
    /// Only call after a successful complete render. Failure, allocation
    /// fallback, device loss, or unsupported query must never commit a tile.
    pub fn finish(&mut self, buf: &[u32], key: Key) {
        if self.pending != Some(key) {
            return;
        }
        self.pending = None;
        let Some((_, output)) = key.regions(buf.len()) else {
            return;
        };
        let m = output.pixels().unwrap();
        if self.result.len() < m {
            return;
        }
        for (row, target) in output
            .rows(key.screen.0)
            .zip(self.result[..m].chunks_exact_mut(output.w))
        {
            target.copy_from_slice(&buf[row]);
        }
        self.valid = Some(key);
    }
    pub fn abort(&mut self) {
        self.pending = None;
        self.valid = None;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use dunit_style::shell::GlassPreset;
    fn key(backend: Backend) -> Key {
        Key {
            backend,
            screen: (190, 150),
            rect: (30, 20, 112, 96),
            radius: 18,
            glass: GlassMaterial {
                refraction: 8,
                edge_width: 14,
                highlight: 165,
                preset: GlassPreset::Regular,
            },
            blur: 2,
            passes: 1,
        }
    }
    fn source() -> Vec<u32> {
        (0..190 * 150).map(|p| p as u32 * 7919).collect()
    }
    fn paint(buf: &mut [u32], key: Key) {
        let (_, out) = key.regions(buf.len()).unwrap();
        for r in out.rows(key.screen.0) {
            for p in &mut buf[r] {
                *p ^= 0x5a5a;
            }
        }
    }
    #[test]
    fn exact_source_roundtrip_and_outside_preservation() {
        let mut c = Cache::default();
        let k = key(Backend::Cpu);
        let mut a = source();
        assert_eq!(c.begin(&mut a, k), Begin::Capture);
        paint(&mut a, k);
        c.finish(&a, k);
        let mut b = source();
        b[0] ^= 1;
        a[0] ^= 1;
        assert_eq!(c.begin(&mut b, k), Begin::Hit);
        assert_eq!(a, b);
    }
    #[test]
    fn every_halo_pixel_and_material_or_backend_change_invalidates() {
        let mut c = Cache::default();
        let k = key(Backend::Cpu);
        let mut a = source();
        assert_eq!(c.begin(&mut a, k), Begin::Capture);
        paint(&mut a, k);
        c.finish(&a, k);
        let mut b = source();
        let (halo, _) = k.regions(b.len()).unwrap();
        b[halo.y * k.screen.0 + halo.x] ^= 1;
        let untouched = b.clone();
        assert_eq!(c.begin(&mut b, k), Begin::Capture);
        assert_eq!(b, untouched);
        paint(&mut b, k);
        c.finish(&b, k);
        let mut b = source();
        let mut other = k;
        other.radius += 1;
        assert_eq!(c.begin(&mut b, other), Begin::Capture);
        paint(&mut b, other);
        c.finish(&b, other);
        assert_eq!(c.begin(&mut source(), key(Backend::Gpu)), Begin::Capture);
    }
    #[test]
    fn gpu_tile_excludes_cpu_halo_but_never_crosses_material_or_backend() {
        let mut c = Cache::default();
        let k = key(Backend::Gpu);
        let mut a = source();
        assert_eq!(c.begin(&mut a, k), Begin::Capture);
        paint(&mut a, k);
        c.finish(&a, k);
        let mut b = source();
        // Entire fixed shader source is the tile, not neighboring pixels.
        let adjacent = 40 * k.screen.0 + k.rect.0 as usize - 1;
        b[adjacent] ^= 1;
        a[adjacent] ^= 1;
        assert_eq!(c.begin(&mut b, k), Begin::Hit);
        assert_eq!(a, b);
        let mut changed = k;
        changed.glass.refraction += 1;
        assert_eq!(c.begin(&mut source(), changed), Begin::Capture);
        let mut b = source();
        paint(&mut b, changed);
        c.finish(&b, changed);
        let cpu = Key {
            backend: Backend::Cpu,
            ..changed
        };
        assert_eq!(c.begin(&mut source(), cpu), Begin::Capture);
    }
    #[test]
    fn failure_never_publishes_and_unqualified_geometry_bypasses() {
        let mut c = Cache::default();
        let k = key(Backend::Gpu);
        let mut a = source();
        assert_eq!(c.begin(&mut a, k), Begin::Capture);
        c.abort();
        paint(&mut a, k);
        c.finish(&a, k);
        assert_eq!(c.begin(&mut source(), k), Begin::Capture);
        for rect in [
            (-1, 0, 50, 50),
            (0, 0, 128, 100),
            (i32::MAX, 0, 1, 1),
            (190, 150, 1, 1),
        ] {
            let mut k = k;
            k.rect = rect;
            let mut src = source();
            let before = src.clone();
            assert_eq!(c.begin(&mut src, k), Begin::Bypass);
            assert_eq!(src, before);
        }
        assert_eq!(c.begin(&mut [0u32; 1], k), Begin::Bypass);
        let large = Key {
            backend: Backend::Cpu,
            screen: (1024, 768),
            rect: (400, 300, 127, 127),
            glass: GlassMaterial {
                refraction: 24,
                ..k.glass
            },
            blur: 32,
            passes: 4,
            ..k
        };
        let mut frame = alloc::vec![0u32;1024*768];
        assert_eq!(c.begin(&mut frame, large), Begin::Bypass);
    }
}
