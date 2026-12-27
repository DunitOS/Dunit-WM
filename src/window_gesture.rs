//! Pointer captures keep the original geometry through client resize replies.
type Rect = (i32, i32, i32, i32);
type Point = (i32, i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edges {
    left: bool,
    right: bool,
    top: bool,
    bottom: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeDirection { Arrow, Horizontal, Vertical, DownRight, DownLeft }
impl Edges {
    pub fn cursor(self) -> ResizeDirection {
        use ResizeDirection::*;
        match (self.left||self.right,self.top||self.bottom) {
            (true,true) if self.left==self.top => DownRight,
            (true,true)=>DownLeft,(true,false)=>Horizontal, (false,true)=>Vertical,
            _=>Arrow,
        }
    }
}
pub fn resize_edges(rect: Rect, point: Point, grip: i32) -> Option<Edges> {
    let (x, y, w, h) = rect;
    let (px, py) = point;
    if w <= 0 || h <= 0 || px < x || py < y || px >= x + w || py >= y + h {
        return None;
    }
    let grip = grip.max(1).min((w / 2).max(1)).min((h / 2).max(1));
    let edges = Edges {
        left: px < x + grip,
        right: px >= x + w - grip,
        top: py < y + grip,
        bottom: py >= y + h - grip,
    };
    (edges.left || edges.right || edges.top || edges.bottom).then_some(edges)
}

/// Latest policy geometry is coalesced behind one outstanding configure.
/// A same-size commit or an ACK alone does not release its token.
pub struct ConfigureQueue {
    pending: Option<(u32,u32,u32)>,
    flight: Option<(u64,u64,Option<u64>)>,
}
impl ConfigureQueue {
    pub const fn new()->Self{Self{pending:None,flight:None}}
    pub fn request(&mut self,geometry:(u32,u32,u32)){self.pending=Some(geometry);}
    pub fn next(&mut self,presented:bool,surface:u64)->Option<(u32,u32,u32)>{
        if presented && surface!=0 && self.flight.is_none(){self.pending.take()}else{None}
    }
    pub fn sent(&mut self,surface:u64,token:u64){self.flight=Some((surface,token,None));}
    pub fn accepted(&mut self,surface:u64,token:u64,commit:u64){
        if let Some((s,t,c))=self.flight.as_mut(){if *s==surface && *t==token{*c=Some(commit);}}
    }
    pub fn presented(&mut self,surface:u64,commit:u64){
        if self.flight.is_some_and(|(s,_,c)|s==surface&&c==Some(commit)){self.flight=None;}
    }
    pub fn retire(&mut self){self.flight=None;}
}

#[derive(Clone, Copy, Debug)]
pub enum Capture {
    Move {
        window: usize,
        offset: Point,
        press: Point,
    },
    Resize {
        window: usize,
        origin: Rect,
        pointer: Point,
        edges: Edges,
    },
}
impl Capture {
    pub fn window(self) -> usize {
        match self {
            Self::Move { window, .. } | Self::Resize { window, .. } => window,
        }
    }
    /// Surface retirement ends its own capture even when the same client maps
    /// a replacement during that IPC pump. Return the retired capture so WM
    /// geometry policy can retain it; never hand it to the replacement.
    pub fn cancel_for_surface(capture: &mut Option<Self>, retired: usize) -> Option<Self> {
        if capture.is_some_and(|active| active.window() == retired) {
            capture.take()
        } else {
            None
        }
    }
    pub fn remove_window(capture: &mut Option<Self>, removed: usize) {
        if let Some(current) = capture {
            let window = match current {
                Self::Move { window, .. } | Self::Resize { window, .. } => window,
            };
            if *window == removed {
                *capture = None;
            } else if *window > removed {
                *window -= 1;
            }
        }
    }
    /// Classify a completed WM-owned titlebar drag, not a global touch or
    /// pointer gesture. Small/ambiguous diagonal movement and resize are not
    /// gestures. Absolute pointer distance is bounded in i64 before math.
    pub fn gesture(self,release:Point)->Option<u32>{
        let Self::Move{press,..}=self else{return None};
        let dx=i64::from(release.0)-i64::from(press.0);
        let dy=i64::from(release.1)-i64::from(press.1);
        let (ax,ay)=(dx.abs(),dy.abs());
        if ax>=48&&ax*2>=ay*3 {Some(if dx<0{1}else{2})}
        else if ay>=48&&ay*2>=ax*3 {Some(if dy<0{3}else{4})}
        else{None}
    }
    pub fn geometry(self, current: Rect, point: Point, bounds: Rect, minimum: Point) -> Rect {
        let (bx, by, bw, bh) = bounds;
        let bw = bw.max(1);
        let bh = bh.max(1);
        match self {
            Self::Move { offset, .. } => (
                (point.0 - offset.0).clamp(bx, (bx + bw - current.2).max(bx)),
                (point.1 - offset.1).clamp(by, (by + bh - current.3).max(by)),
                current.2,
                current.3,
            ),
            Self::Resize {
                origin,
                pointer,
                edges,
                ..
            } => {
                let mw = minimum.0.max(1).min(bw.max(1));
                let mh = minimum.1.max(1).min(bh.max(1));
                let mut x = origin.0.clamp(bx, (bx + bw - mw).max(bx));
                let mut y = origin.1.clamp(by, (by + bh - mh).max(by));
                let mut right = (origin.0 + origin.2).clamp(x + mw, (bx + bw).max(x + mw));
                let mut bottom = (origin.1 + origin.3).clamp(y + mh, (by + bh).max(y + mh));
                let dx = point.0.saturating_sub(pointer.0);
                let dy = point.1.saturating_sub(pointer.1);
                if edges.left {
                    x = origin.0.saturating_add(dx).clamp(bx, right - mw);
                }
                if edges.right {
                    right = (origin.0 + origin.2)
                        .saturating_add(dx)
                        .clamp(x + mw, bx + bw);
                }
                if edges.top {
                    y = origin.1.saturating_add(dy).clamp(by, bottom - mh);
                }
                if edges.bottom {
                    bottom = (origin.1 + origin.3)
                        .saturating_add(dy)
                        .clamp(y + mh, by + bh);
                }
                (x, y, right - x, bottom - y)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn surface_retirement_cancels_only_its_capture_without_inheritance() {
        let origin = (100, 100, 300, 200);
        let point = (399, 299);
        let resize = Capture::Resize { window: 2, origin, pointer: point,
            edges: resize_edges(origin, point, 8).unwrap() };
        let mut active = Some(resize);
        assert!(Capture::cancel_for_surface(&mut active, 1).is_none());
        assert_eq!(active.unwrap().window(), 2);
        assert!(matches!(Capture::cancel_for_surface(&mut active, 2), Some(Capture::Resize { .. })));
        assert!(active.is_none());
        assert!(Capture::cancel_for_surface(&mut active, 2).is_none());
        let mut active = Some(Capture::Move { window: 3, offset: (4, 5), press: (10, 20) });
        assert!(matches!(Capture::cancel_for_surface(&mut active, 3), Some(Capture::Move { .. })));
        assert!(active.is_none());
    }

    #[test]
    fn every_edge_and_corner_keeps_the_opposite_edges_anchored() {
        let origin = (100, 100, 300, 200);
        for point in [
            (100, 150),
            (399, 150),
            (200, 100),
            (200, 299),
            (100, 100),
            (399, 100),
            (100, 299),
            (399, 299),
        ] {
            let edges = resize_edges(origin, point, 8).unwrap();
            let capture = Capture::Resize {
                window: 0,
                origin,
                pointer: point,
                edges,
            };
            let result = capture.geometry(
                origin,
                (point.0 + 30, point.1 + 20),
                (0, 0, 800, 600),
                (80, 60),
            );
            if !edges.left {
                assert_eq!(result.0, origin.0);
            }
            if !edges.right {
                assert_eq!(result.0 + result.2, origin.0 + origin.2);
            }
            if !edges.top {
                assert_eq!(result.1, origin.1);
            }
            if !edges.bottom {
                assert_eq!(result.1 + result.3, origin.1 + origin.3);
            }
            assert_ne!(result, origin);
        }
        assert_eq!(resize_edges(origin, (200, 200), 8), None);
        assert_eq!(resize_edges(origin, (99, 150), 8), None);
    }
    #[test]
    fn resize_uses_the_capture_instead_of_drifting_after_client_replies() {
        let origin = (100, 100, 300, 200);
        let pointer = (399, 299);
        let capture = Capture::Resize {
            window: 2,
            origin,
            pointer,
            edges: resize_edges(origin, pointer, 8).unwrap(),
        };
        let bounds = (10, 20, 600, 400);
        let large = capture.geometry(origin, (10000, 10000), bounds, (80, 60));
        assert_eq!(large, (100, 100, 510, 320));
        let small = capture.geometry(large, (-1000, -1000), bounds, (80, 60));
        assert_eq!(small, (100, 100, 80, 60));
        assert_eq!(capture.geometry(small, pointer, bounds, (80, 60)), origin);
    }
    #[test]
    fn small_displays_and_oversized_move_keep_a_reachable_title_bar() {
        let capture = Capture::Move {
            window: 0,
            offset: (5, 5),press:(100,100),
        };
        assert_eq!(
            capture.geometry((0, 0, 1000, 800), (-100, -100), (30, 20, 100, 80), (80, 60)),
            (30, 20, 1000, 800)
        );
        let origin = (0, 0, 100, 100);
        let capture = Capture::Resize {
            window: 0,
            origin,
            pointer: (99, 99),
            edges: resize_edges(origin, (99, 99), 8).unwrap(),
        };
        assert_eq!(
            capture.geometry(origin, (900, 900), (0, 0, 40, 30), (80, 60)),
            (0, 0, 40, 30)
        );
    }
    #[test]
    fn only_dominant_completed_title_drags_are_gestures(){
        let m=Capture::Move{window:0,offset:(2,3),press:(100,100)};
        assert_eq!(m.gesture((52,100)),Some(1));
        assert_eq!(m.gesture((148,100)),Some(2));
        assert_eq!(m.gesture((105,0)),Some(3));
        assert_eq!(m.gesture((90,160)),Some(4));
        for point in [(100,100),(147,100),(160,160),(20,30)]{assert_eq!(m.gesture(point),None);}
        assert_eq!(Capture::Resize{window:0,origin:(0,0,100,100),pointer:(99,99),
            edges:resize_edges((0,0,100,100),(99,99),8).unwrap()}.gesture((200,99)),None);
    }
    #[test]
    fn removal_cancels_its_capture_and_repairs_indices_above_it() {
        let mut capture = Some(Capture::Move {
            window: 3,
            offset: (1, 2),press:(0,0),
        });
        Capture::remove_window(&mut capture, 1);
        assert_eq!(capture.unwrap().window(), 2);
        Capture::remove_window(&mut capture, 2);
        assert!(capture.is_none());
    }
}


#[cfg(test)]
#[test]
fn resize_direction_matches_all_eight_grips() {
    use ResizeDirection::*;
    let r=(10,20,100,80);
    for (p,d) in [((10,20),DownRight),((109,99),DownRight),((109,20),DownLeft),((10,99),DownLeft),
        ((10,50),Horizontal),((109,50),Horizontal),((50,20),Vertical),((50,99),Vertical)] {
        assert_eq!(resize_edges(r,p,6).unwrap().cursor(), d);
    }
    assert!(resize_edges(r,(50,50),6).is_none());
}


#[cfg(test)]
#[test]
fn configure_queue_coalesces_until_exact_presented_commit_and_retires_surfaces() {
    let mut q=ConfigureQueue::new();
    q.request((100,100,1));
    assert_eq!(q.next(false,1),None);
    assert_eq!(q.next(true,1),Some((100,100,1)));
    q.sent(1,34);
    q.request((130,110,1));
    q.request((100,100,1)); // same dimensions as original flight, distinct desired event
    q.request((180,115,1));
    assert_eq!(q.next(true,1),None);
    q.accepted(1,33,90);
    q.presented(1,90);
    assert_eq!(q.next(true,1),None);
    q.accepted(1,34,91);
    q.presented(1,90);
    q.presented(2,91);
    assert_eq!(q.next(true,1),None);
    q.presented(1,91);
    assert_eq!(q.next(true,1),Some((180,115,1)));
    q.sent(1,35);
    q.request((210,130,1));
    q.retire();
    assert_eq!(q.next(false,2),None);
    assert_eq!(q.next(true,2),Some((210,130,1)));
    q.sent(2,36);
    q.accepted(1,35,92);
    q.presented(1,92);
    assert_eq!(q.next(true,2),None);
}
