//! Reusable bounded primitives. Calendar and clock consume the native UTC
//! service with a caller-provided fixed offset; no network or new privileges.
use super::*;
use crate::shell_runtime::geometry::hand_endpoint;
pub const MONTHS:[&str;12]=["January","February","March","April","May","June","July","August","September","October","November","December"];
pub const WEEKDAYS:[&str;7]=["Sunday","Monday","Tuesday","Wednesday","Thursday","Friday","Saturday"];
pub const MONTH_SHORT:[&str;12]=["JAN","FEB","MAR","APR","MAY","JUN","JUL","AUG","SEP","OCT","NOV","DEC"];
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Civil{pub year:i32,pub month:u32,pub day:u32,pub weekday:u32,pub hour:u32,pub minute:u32,pub second:u32}
fn leap(year:i32)->bool{year%4==0&&(year%100!=0||year%400==0)}
fn month_days(year:i32,month:u32)->u32{
    match month{2=>if leap(year){29}else{28},4|6|9|11=>30,_=>31}
}
impl Civil{
    pub fn at(unix:u64,offset_minutes:i32)->Option<Self>{
        let local=i64::try_from(unix).ok()?.checked_add(i64::from(offset_minutes)*60)?;
        let days=local.div_euclid(86_400);
        let sod=local.rem_euclid(86_400) as u32;
        // Count complete 400-year Gregorian cycles from the March epoch.
        let z=days.checked_add(719_468)?;
        let era=z.div_euclid(146_097);
        let doe=z.rem_euclid(146_097);
        let yoe=(doe-doe/1460+doe/36524-doe/146096)/365;
        let y=yoe+era.checked_mul(400)?;
        let doy=doe-(365*yoe+yoe/4-yoe/100);
        let mp=(5*doy+2)/153;
        let day=doy-(153*mp+2)/5+1;
        let month=if mp<10{mp+3}else{mp-9};
        let year=y+i64::from(month<=2);
        if !(1..=9999).contains(&year){return None;}
        Some(Self{year:year as i32,month:month as u32,day:day as u32,weekday:(days+4).rem_euclid(7) as u32,
            hour:sod/3600,minute:(sod/60)%60,second:sod%60})
    }
    fn first_slot(self,monday:bool)->u32{
        (self.weekday+7-(self.day-1)%7+if monday{6}else{0})%7
    }
}
fn faded(c:u32,alpha:u32)->u32{((c>>24)*alpha/255)<<24|(c&0xffffff)}
pub(super) fn label(back:&mut[u32],bw:usize,bh:usize,r:Rect,font:&Font,text:&str,px:i32,color:u32){
    let px=px.clamp(1,r.h.max(1)) as f32;
    let x=r.x+((r.w-text_width_ttf(font,text,px))/2).max(0);
    let baseline=r.y+((r.h+px as i32)/2).min(r.h)-1;
    draw_text_ttf_alpha_clipped(back,bw,bh,font,x,baseline,px,text,color,color>>24,tuple(r));
}
pub(super) fn calendar(back:&mut[u32],bw:usize,bh:usize,r:Rect,date:Option<Civil>,monday:bool,font:&Font,fg:u32,accent:u32,accent_text:u32){
    let Some(d)=date else{label(back,bw,bh,r,font,"Date unavailable",14,fg);return;};
    if r.w<42||r.h<42{return;}
    let header=(r.h/7).clamp(12,28);
    let body=Rect{x:r.x,y:r.y+header,w:r.w,h:r.h-header};
    let text=alloc::format!("{} {}",MONTH_SHORT[d.month as usize-1],d.year);
    let px=(header-2).clamp(9,17);
    draw_text_ttf_alpha_clipped(back,bw,bh,font,r.x+4,r.y+px,px as f32,&text,fg,fg>>24,tuple(r));
    let cell=|col:i32,row:i32|{let x=body.w*col/7;let y=body.h*row/7;
        Rect{x:body.x+x,y:body.y+y,w:body.w*(col+1)/7-x,h:body.h*(row+1)/7-y}};
    let names=["S","M","T","W","T","F","S"];
    for col in 0..7{
        let at=cell(col,0);label(back,bw,bh,at,font,names[((col+if monday{1}else{0})%7) as usize],(at.h-3).clamp(6,13),faded(fg,160));
    }
    for day in 1..=month_days(d.year,d.month){
        let index=(d.first_slot(monday)+day-1) as i32;
        let at=cell(index%7,1+index/7);
        if day==d.day {
            let diameter=(at.h.min(at.w)-2).max(1);
            fill_rrect(back,bw,bh,at.x+(at.w-diameter)/2,at.y+(at.h-diameter)/2,diameter,diameter,diameter/2,RR_ALL,accent);
        }
        let text=alloc::format!("{}",day);
        label(back,bw,bh,at,font,&text,(at.h-3).clamp(6,15),if day==d.day{accent_text}else{fg});
    }
}
fn segment(back:&mut[u32],bw:usize,bh:usize,cx:i32,cy:i32,r0:i32,r1:i32,phase:u64,period:u64,col:u32){
    let (a,b)=hand_endpoint(r0,phase,period);let (c,d)=hand_endpoint(r1,phase,period);
    crate::shell_runtime::line(back,bw,bh,cx+a,cy+b,cx+c,cy+d,col);
}
pub(super) fn clock(back:&mut[u32],bw:usize,bh:usize,r:Rect,seconds:u64,numbered:bool,font:Option<&Font>,fg:u32,accent:u32,_:&dunit_style::shell::Visuals){
    let radius=(r.w.min(r.h)/2-3).max(0);
    if radius<8{return;}
    let cx=r.x+r.w/2;let cy=r.y+r.h/2;
    for tick in 0..60 {
        let major=tick%5==0;
        segment(back,bw,bh,cx,cy,radius-if major{(radius/7).max(3)}else{2},radius,tick,60,faded(fg,if major{225}else{105}));
    }
    if numbered && radius>=24 {
        if let Some(font)=font {
            let px=(radius/4).clamp(9,22);
            for hour in 1..=12{
                let (dx,dy)=hand_endpoint(radius*67/100,hour,12);
                let at=Rect{x:cx+dx-px,y:cy+dy-px/2,w:2*px,h:px+2};
                label(back,bw,bh,at,font,&alloc::format!("{}",hour),px,fg);
            }
        }
    }
    // Main hands use a second parallel sample, not a loaded face image.
    for offset in 0..=1 {
        segment(back,bw,bh,cx+offset,cy,0,radius*51/100,seconds,43200,fg);
        segment(back,bw,bh,cx+offset,cy,0,radius*76/100,seconds,3600,fg);
    }
    segment(back,bw,bh,cx,cy,-radius/7,radius*83/100,seconds,60,accent);
    fill_rrect(back,bw,bh,cx-2,cy-2,5,5,2,RR_ALL,fg);
}
pub(super) fn check(back:&mut[u32],bw:usize,bh:usize,r:Rect,font:&Font,text:&str,checked:bool,fg:u32,accent:u32,accent_text:u32,empty_fill:u32){
    let size=r.h.min(20).min(r.w).saturating_sub(4).max(1);
    let x=r.x+2;let y=r.y+(r.h-size)/2;
    fill_rrect(back,bw,bh,x,y,size,size,size/2,RR_ALL,if checked{accent}else{faded(fg,140)});
    if checked && size>=8 {
        crate::shell_runtime::line(back,bw,bh,x+size/4,y+size/2,x+size*2/5,y+size*3/4,accent_text);
        crate::shell_runtime::line(back,bw,bh,x+size*2/5,y+size*3/4,x+size*4/5,y+size/4,accent_text);
    }else if size>2 {fill_rrect(back,bw,bh,x+1,y+1,size-2,size-2,size/2,RR_ALL,empty_fill);}
    let px=(r.h-4).clamp(6,16);
    let baseline=r.y+((r.h+px)/2).min(r.h)-1;
    let fg=if checked{faded(fg,140)}else{fg};
    draw_text_ttf_alpha_clipped(back,bw,bh,font,x+size+7,baseline,px as f32,text,fg,fg>>24,tuple(r));
}
fn arc_contains(dx:i32,dy:i32,ex:i32,ey:i32,sweep:u64)->bool{
    if sweep==0{return false;}
    if sweep>=100{return true;}
    let after_start=dx>=0;
    let before_end=dx*ey-dy*ex>=0;
    if sweep<=50 {after_start&&before_end}else{after_start||before_end}
}
pub(super) fn ring(back:&mut[u32],bw:usize,bh:usize,r:Rect,value:Option<i64>,lo:i32,hi:i32,track:u32,accent:u32,fg:u32,font:Option<&Font>){
    let radius=r.w.min(r.h)/2-4;if radius<4{return;}
    let cx=r.x+r.w/2;let cy=r.y+r.h/2;
    let thickness=(radius/7).clamp(3,10);
    let fraction=value.map(|v|((v.clamp(lo as i64,hi as i64)-lo as i64)*100/(hi as i64-lo as i64).max(1)) as u64);
    let sweep=fraction.unwrap_or(0);
    let (ex,ey)=hand_endpoint(1024,sweep,100);
    // Four coverage samples per pixel give one clean annulus, without the
    // repeated alpha accumulation and seams of a segmented thick line.
    let outer=radius*4;
    let inner=(radius-thickness).max(0)*4;
    for y in cy-radius..=cy+radius {
        for x in cx-radius..=cx+radius {
            let mut active=0;let mut idle=0;
            for sy in [1,3]{for sx in [1,3]{
                let dx=(x-cx)*4+sx;let dy=(y-cy)*4+sy;
                let d=dx*dx+dy*dy;
                if d>=inner*inner&&d<=outer*outer{
                    if arc_contains(dx,dy,ex,ey,sweep){active+=1;}else{idle+=1;}
                }
            }}
            if idle!=0 {blend_pixel(back,bw,bh,x,y,faded(track,idle*255/4));}
            if active!=0 {blend_pixel(back,bw,bh,x,y,faded(accent,active*255/4));}
        }
    }
    if let Some(font)=font {
        let t=fraction.map_or_else(||String::from("--"),|f|alloc::format!("{}%",f));
        label(back,bw,bh,r,font,&t,(radius/2).clamp(8,24),fg);
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn swept_arc_is_clockwise_and_bounded(){
        for (sweep,points) in [(25,[true,true,false,false]),(50,[true,true,true,false]),(75,[true,true,true,true])] {
            let(ex,ey)=hand_endpoint(1024,sweep,100);
            let actual=[(0,-10),(10,0),(0,10),(-10,0)].map(|(x,y)|arc_contains(x,y,ex,ey,sweep));
            assert_eq!(actual,points);
        }
        assert!(!arc_contains(1,-2,0,-1024,0));
        assert!(arc_contains(-1,-2,0,-1024,100));
    }
    #[test]fn gregorian_utc_offsets_and_leap_boundaries(){
        assert_eq!(Civil::at(0,0).unwrap(),Civil{year:1970,month:1,day:1,weekday:4,hour:0,minute:0,second:0});
        let previous=Civil::at(0,-60).unwrap();
        assert_eq!((previous.year,previous.month,previous.day,previous.hour),(1969,12,31,23));
        let feb=Civil::at(1709164800,0).unwrap();
        assert_eq!((feb.year,feb.month,feb.day,feb.weekday),(2024,2,29,4));
        assert_eq!(month_days(2000,2),29);assert_eq!(month_days(2100,2),28);
        assert_eq!(feb.first_slot(true),3);
        assert_eq!(feb.first_slot(false),4);
        assert_eq!(Civil::at(u64::MAX,0),None);
    }
}
pub(super) fn cover(back:&mut[u32],bw:usize,bh:usize,r:Rect,im:&dunit_image::Image){
    if r.w<=0||r.h<=0||im.width==0||im.height==0||im.pixels.len()!=im.width.saturating_mul(im.height){return;}
    let dw=r.w as usize;let dh=r.h as usize;
    let (sw,sh)=if im.width.saturating_mul(dh)>im.height.saturating_mul(dw){
        ((im.height.saturating_mul(dw)/dh).max(1),im.height)
    }else{(im.width,(im.width.saturating_mul(dh)/dw).max(1))};
    let ox=(im.width-sw)/2;let oy=(im.height-sh)/2;
    for y in 0..dh {
        let sy=oy+y*sh/dh;
        for x in 0..dw {
            let sx=ox+x*sw/dw;
            blend_pixel(back,bw,bh,r.x+x as i32,r.y+y as i32,im.pixels[sy*im.width+sx]);
        }
    }
}
