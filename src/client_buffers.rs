//! Owned capability mappings are staged/imported independently of the displayed
//! texture. Only the reference server's accepted committed frame selects pixels.
use alloc::{rc::Rc, vec::Vec};
use core::cell::RefCell;
use gui_protocol_v1::{frame::Frame, server::Server};
use crate::surface_image::{SurfaceImage, SurfaceKey};

struct Mapping {
    object: u64,
    handle: u32,
    address: usize,
    bytes: usize,
}
impl Drop for Mapping {
    fn drop(&mut self) {
        libdunit::shared_buffer::release(self.handle, self.address, self.bytes);
    }
}
/// Imported mappings belong to an authenticated connection, never a surface.
pub struct ConnectionImports {
    announced: Option<Mapping>,
    imports: Vec<Mapping>,
}
impl ConnectionImports {
    pub const fn new() -> Self {
        Self { announced: None, imports: Vec::new() }
    }
    pub fn announce(&mut self, object: u64, handle: u32) {
        if self.imports.iter().any(|m| m.handle == handle)
            || self.announced.as_ref().is_some_and(|m| m.handle == handle)
        {
            return;
        }
        let bytes = libdunit::handle_shared_len(handle);
        if bytes <= 0 {
            return;
        }
        let address = libdunit::handle_map(handle, 0, bytes as usize);
        if address <= 0 {
            libdunit::handle_close(handle);
            return;
        }
        self.announced = Some(Mapping {
            object,
            handle,
            address: address as usize,
            bytes: bytes as usize,
        });
    }
    pub fn capability(&self, object: u64) -> Option<u64> {
        self.announced
            .as_ref()
            .filter(|m| m.object == object)
            .map(|m| m.bytes as u64)
    }
    pub fn import(&mut self, object: u64, accepted: bool) {
        if let Some(mapping) = self.announced.take() {
            if accepted && mapping.object == object {
                self.imports.push(mapping);
            }
        }
    }
    pub fn destroy(&mut self, object: u64) {
        self.imports.retain(|m| m.object != object);
    }
    pub fn clear(&mut self) {
        self.announced = None;
        self.imports.clear();
    }

    fn bytes(&self, object: u64) -> Option<&[u8]> {
        self.imports.iter().find(|m| m.object == object).map(|mapping|
            unsafe { core::slice::from_raw_parts(mapping.address as *const u8, mapping.bytes) })
    }

    fn handle(&self, object: u64) -> Option<u32> {
        self.imports.iter().find(|m| m.object == object).map(|m| m.handle)
    }
}

/// One retained image per surface; imported mappings are owned by the
/// authenticated peer. Sharing this owner never shares pixels or damage.
pub struct Buffers {
    imports: Rc<RefCell<ConnectionImports>>,
    pub surface: SurfaceImage,
}
impl Buffers {
    pub fn new() -> Self {
        Self { imports: Rc::new(RefCell::new(ConnectionImports::new())), surface: SurfaceImage::new() }
    }
    pub fn sibling(&self) -> Self {
        Self { imports: Rc::clone(&self.imports), surface: SurfaceImage::new() }
    }
    pub fn announce(&mut self, object: u64, handle: u32) { self.imports.borrow_mut().announce(object,handle); }
    pub fn capability(&self, object: u64) -> Option<u64> { self.imports.borrow().capability(object) }
    pub fn import(&mut self, object: u64, accepted: bool) { self.imports.borrow_mut().import(object,accepted); }
    pub fn destroy(&mut self, object: u64) { self.imports.borrow_mut().destroy(object); }
    pub fn clear(&mut self) {
        self.imports.borrow_mut().clear();
        self.surface.clear();
    }
    pub fn sync(&mut self, server: &Server, conn: u32, surface: u64) -> Result<(), &'static str> {
        let imports = self.imports.borrow();
        self.surface.sync(SurfaceKey::new(conn,surface), server.frame(conn,surface), |object| imports.bytes(object))
    }
    pub fn image(&self) -> (*const u8, usize) { self.surface.image() }
    pub fn active_shared(&self) -> Option<(u32, Frame)> {
        let frame = self.surface.frame?;
        Some((self.imports.borrow().handle(frame.buffer)?,frame))
    }
}
