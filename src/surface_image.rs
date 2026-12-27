//! Retained CPU frame state for exactly one compositor surface. Imported
//! handle ownership is deliberately absent; the connection resolves the
//! buffer of an accepted protocol frame and lends its immutable bytes here.
extern crate alloc;
use alloc::vec::Vec;
use gui_protocol_v1::frame::Frame;

/// Only the authenticated peer connection and its nonzero native surface
/// object identify an image. PID and buffer id are not surface identities.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct SurfaceKey { conn: u32, object: u64 }
impl SurfaceKey {
    pub fn new(conn: u32, object: u64) -> Option<Self> {
        (conn != 0 && object != 0).then_some(Self { conn, object })
    }
    pub fn connection(self)->u32{self.conn}
    pub fn object(self)->u64{self.object}
}

/// A shell slot plus its current authenticated native object. The shell
/// slot persists over a legacy remap; the native object can change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct WindowTarget {
    pub(crate) id: crate::window_identity::WindowId,
    pub(crate) surface: SurfaceKey,
}
#[cfg(test)]
#[path = "window_identity.rs"]
mod window_identity;
#[cfg(test)]
#[path = "input_lifecycle.rs"]
mod input_lifecycle;
#[cfg(test)]
#[test]
fn same_peer_sibling_focus_and_retired_slot_do_not_inherit_held_keys() {
    use input_lifecycle::Lifecycle;
    let ids = window_identity::IdSource::new();
    let a = WindowTarget { id: ids.allocate().unwrap(), surface: SurfaceKey::new(1,7).unwrap() };
    let b = WindowTarget { id: ids.allocate().unwrap(), surface: SurfaceKey::new(1,8).unwrap() };
    let recreated = WindowTarget { id: a.id, surface: SurfaceKey::new(1,9).unwrap() };
    let mut lifecycle = Lifecycle::new();
    lifecycle.focus(Some(a));
    let event = lifecycle.observe(31,true);
    assert!(lifecycle.deliver_make(31,a,event.fresh));
    lifecycle.focus(Some(b));
    let event = lifecycle.observe(31,true);
    assert!(!lifecycle.deliver_make(31,b,event.fresh));
    lifecycle.focus(None); // retire the previous surface before a remap
    lifecycle.focus(Some(recreated));
    let event = lifecycle.observe(31,true);
    assert!(!lifecycle.deliver_make(31,recreated,event.fresh));
    assert_eq!(lifecycle.observe(31,false).released_to,None);
    let event = lifecycle.observe(31,true);
    assert!(lifecycle.deliver_make(31,recreated,event.fresh));
    assert_eq!(lifecycle.observe(31,false).released_to,Some(recreated));
}

pub struct SurfaceImage {
    key: Option<SurfaceKey>,
    pixels: Vec<u32>,
    pub frame: Option<Frame>,
    pub copied: u64,
}

impl SurfaceImage {
    pub const fn new() -> Self {
        Self { key: None, pixels: Vec::new(), frame: None, copied: 0 }
    }

    pub fn clear(&mut self) {
        self.key = None;
        self.frame = None;
        self.pixels.clear();
    }

    /// Retire the visible image but retain its allocation for legacy recovery.
    /// No client pointer or kernel handle is stored by this layer.
    pub fn sync<'a>(
        &mut self,
        key: Option<SurfaceKey>,
        frame: Option<Frame>,
        resolve: impl FnOnce(u64) -> Option<&'a [u8]>,
    ) -> Result<(), &'static str> {
        let Some(frame) = frame else {
            self.key = None;
            self.frame = None;
            return Ok(());
        };
        let Some(key) = key else {
            self.key = None;
            self.frame = None;
            return Err("missing surface identity");
        };
        let rebind = self.key != Some(key);
        let changed = rebind || self.frame.map_or(true, |old| {
            old.commit != frame.commit || old.buffer != frame.buffer
        });
        if !changed && !frame.damage.continuous { return Ok(()); }

        let Some(source) = resolve(frame.buffer) else {
            self.frame = None;
            return Err("missing mapping");
        };
        let Some(count) = (frame.width as usize).checked_mul(frame.height as usize) else {
            self.frame = None;
            return Err("pixels size overflow");
        };
        let full = rebind || self.frame.map_or(true, |old| {
            old.width != frame.width || old.height != frame.height || old.format != frame.format
        });
        if self.pixels.len() != count {
            if self.pixels.try_reserve_exact(count.saturating_sub(self.pixels.len())).is_err() {
                self.frame = None;
                return Err("pixels reserve failed");
            }
            self.pixels.resize(count, 0);
        }
        let Some(copied) = frame.copy_into(source, &mut self.pixels, full) else {
            // A failed copy after resizing must not expose old frame metadata
            // with a differently sized retained allocation.
            self.frame = None;
            return Err("frame copy_into invalid");
        };
        self.copied = self.copied.saturating_add(copied);
        self.key = Some(key);
        self.frame = Some(frame);
        Ok(())
    }

    /// Multi-surface rows must not hold an old surface's allocation alive.
    /// The reference model bounds each currently mapped backing; trim the
    /// retained CPU copy after resizing and release it entirely on unmap.
    pub fn trim_retained(&mut self) {
        if self.frame.is_none() {
            self.pixels=Vec::new();
        } else if self.pixels.capacity()>self.pixels.len() {
            self.pixels.shrink_to_fit();
        }
    }

    pub fn image(&self) -> (*const u8, usize) {
        if self.frame.is_none() {
            (core::ptr::null(), 0)
        } else {
            (self.pixels.as_ptr() as *const u8, self.pixels.len() * 4)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gui_protocol_v1::{frame::Damage, wire::{Rect, FORMAT_XRGB8888}};

    fn frame(buffer: u64, commit: u64, width: u32, damage: Damage) -> Frame {
        Frame { buffer, commit, width, height: 1, stride: width*4,
            offset: 0, format: FORMAT_XRGB8888, damage }
    }

    #[test]
    fn separate_surface_images_can_borrow_one_connection_mapping() {
        let mut a=SurfaceImage::new();
        let mut b=SurfaceImage::new();
        let ka=SurfaceKey::new(1,7);
        let kb=SurfaceKey::new(1,8);
        let input=[1u8,0,0,0,2,0,0,0];
        let f=frame(5,1,2,Damage::full());
        a.sync(ka,Some(f),|id|if id==5 {Some(&input)}else{None}).unwrap();
        b.sync(kb,Some(f),|id|if id==5 {Some(&input)}else{None}).unwrap();
        assert_eq!(a.pixels,b.pixels);
        assert_ne!(a.image().0,b.image().0);
        let new=[3u8,0,0,0,4,0,0,0];
        let damage=Damage::from_validated(&[Rect{x:0,y:0,w:1,h:1}]);
        a.sync(ka,Some(frame(5,2,2,damage)),|_|Some(&new)).unwrap();
        assert_eq!(a.pixels,[3,2]);
        assert_eq!(b.pixels,[1,2]);
        assert_eq!(a.copied,3);
        assert_eq!(b.copied,2);
        a.sync(ka,None, |_|panic!("unmap must not resolve a buffer")).unwrap();
        assert!(a.image().0.is_null());
        assert_eq!(b.pixels,[1,2]);
        assert!(!b.image().0.is_null());
    }

    #[test]
    fn first_map_forces_full_and_same_explicit_damage_commit_is_not_recopied() {
        let mut image=SurfaceImage::new();
        let key=SurfaceKey::new(1,1);
        let damage=Damage::from_validated(&[Rect{x:1,y:0,w:1,h:1}]);
        let f=frame(2,7,2,damage);
        let input=[9u8,0,0,0,8,0,0,0];
        image.sync(key,Some(f),|_|Some(&input)).unwrap();
        assert_eq!(image.pixels,[9,8]);
        image.sync(key,Some(f),|_|panic!("unchanged explicit commit")).unwrap();
        assert_eq!(image.copied,2);
        image.sync(key,None, |_|None).unwrap();
        let next=[2u8,0,0,0,3,0,0,0];
        image.sync(key,Some(frame(2,8,2,damage)),|_|Some(&next)).unwrap();
        assert_eq!(image.pixels,[2,3]); // remap is a fresh baseline
    }

    #[test]
    fn identical_object_ids_in_different_connections_do_not_share_a_baseline() {
        let mut image=SurfaceImage::new();
        let a=SurfaceKey::new(1,7);
        let b=SurfaceKey::new(2,7);
        let damage=Damage::from_validated(&[Rect{x:0,y:0,w:1,h:1}]);
        let f=frame(5,1,2,damage);
        image.sync(a,Some(f),|_|Some(&[1,0,0,0,2,0,0,0])).unwrap();
        image.sync(b,Some(f),|_|Some(&[7,0,0,0,8,0,0,0])).unwrap();
        assert_eq!(image.pixels,[7,8]);
        assert_eq!(image.copied,4);
        assert!(SurfaceKey::new(0,7).is_none());
        assert!(SurfaceKey::new(1,0).is_none());
        assert!(image.sync(None,Some(f),|_|None).is_err());
        assert!(image.image().0.is_null());
    }

    #[test]
    fn invalid_or_missing_source_does_not_publish_stale_pixels() {
        let mut image=SurfaceImage::new();
        let key=SurfaceKey::new(1,1);
        image.sync(key,Some(frame(1,1,1,Damage::full())),|_|Some(&[1,0,0,0])).unwrap();
        assert!(image.sync(key,Some(frame(2,2,2,Damage::full())),|_|Some(&[0,0,0,0])).is_err());
        assert!(image.image().0.is_null());
        assert!(image.sync(key,Some(frame(2,2,2,Damage::full())),|_|None).is_err());
        assert!(image.image().0.is_null());
        image.sync(key,Some(frame(2,2,2,Damage::full())),|_|Some(&[2,0,0,0,3,0,0,0])).unwrap();
        assert_eq!(image.pixels,[2,3]);
        image.clear();
        assert!(image.image().0.is_null());
        assert!(image.pixels.is_empty());
    }
}
