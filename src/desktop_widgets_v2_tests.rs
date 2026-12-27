#![allow(dead_code,unused_imports)]
extern crate alloc;
#[path="../../../../userspace/dwm_settings/src/widget_tree.rs"] pub mod widget_tree;
#[path="lua_policy.rs"] mod lua_policy;
#[path="../../../../runtime/dunit-render/src/raster.rs"] mod raster;
use raster::{rr_cov,RR_ALL};
#[path="corner_clip.rs"] mod corner_clip;
mod settings{
    pub use crate::widget_tree;
    pub const WIDGETS_DIR:&str="/system/share/dwm/widgets";
    pub struct Config{pub shell:Shell,pub apps:super::Applications,pub settings:Settings}
    pub struct Settings{pub widgets:Widgets}
    pub struct Widgets{pub directory:String}
    pub struct Shell{pub stylesheet:String}
    pub mod policy{
        #[derive(Clone,Debug,PartialEq,Eq)] pub enum Action{Launch(String)}
        pub fn action(s:&str,_:&super::super::Applications)->Result<Action,&'static str>{
            s.strip_prefix("launch:").map(|id|Action::Launch(id.into())).ok_or("unsupported")
        }
    }
}
struct Applications;
struct Font;
#[derive(Clone,Copy)] struct Insets{left:i32,right:i32,top:i32,bottom:i32}
struct Theme{menu:u32,panel_text:u32,taskbtn:u32,menu_hover:u32,launcher:u32}
struct Effects{blur:bool,blur_radius:i32,blur_iters:i32,menu_alpha:i32,shadow:i32,shadow_alpha:i32,glass_edge_alpha:i32}
impl Effects{
 fn baseline()->Self{Self{blur:true,blur_radius:5,blur_iters:1,menu_alpha:220,shadow:1,shadow_alpha:40,glass_edge_alpha:0}}
 fn widget_radius(&self)->i32{12}
}
mod libdunit{
    pub const ENOENT:isize=-2;
    pub const SYSCALL_CLOCK_GET_TIME:usize=1;
    pub fn syscall2(_:usize,_:usize,_:usize)->isize{ENOENT}
    pub const FILE_TYPE_FILE:u32=1;
    #[derive(Clone)] pub struct DirEntry{pub file_type:u32}
    impl DirEntry{pub fn empty()->Self{Self{file_type:1}} pub fn name(&self)->&str{""}}
    pub fn readdir(_: &str,_:&mut[DirEntry])->isize{ENOENT}
    pub fn println(_: &str){}
    pub fn read_binary(_: &str,_:usize)->Option<Vec<u8>>{None}
    pub fn read_binary_checked(_: &str,_:usize)->Result<Vec<u8>,isize>{Err(ENOENT)}
    #[derive(Default)] pub struct SystemStats{pub pmm_total_bytes:u64,pub uptime_ticks:u64,pub uptime_available:u64,pub uptime_hz:u64}
    impl SystemStats{pub fn live_processes(&self)->u64{3} pub fn memory_used_percent(&self)->u32{20}}
    pub fn get_system_stats(_: &mut SystemStats)->isize{ENOENT}
}
mod shell_theme{
    pub struct Profile{pub tokens:dunit_style::Tokens}
    pub fn prepare(_: &super::settings::Config)->Result<Profile,String>{Err("unavailable".into())}
}
mod dunit_image{
    pub struct Image{pub width:usize,pub height:usize,pub pixels:Vec<u32>}
    pub fn decode(_: &[u8])->Result<Image,()>{Err(())}
    pub fn load(_: &str,_:u32,_:u32)->Result<Image,()>{Err(())}
}
mod desktop_resources{
    pub fn image_result(_: &str,result:Result<super::dunit_image::Image,()>)->Option<super::dunit_image::Image>{result.ok()}
}
fn blend_pixel(_: &mut[u32],_:usize,_:usize,_:i32,_:i32,_:u32){}
fn fill_rrect(_: &mut[u32],_:usize,_:usize,_:i32,_:i32,_:i32,_:i32,_:i32,_:u8,_:u32){}
fn glass_backdrop_cached(_: &mut[u32],_:usize,_:usize,_:(i32,i32,i32,i32),_:i32,_:i32,_:i32,_:dunit_style::shell::GlassMaterial,_:&mut Vec<u32>,_:&mut Vec<u32>,_:&mut glass_cache::Cache){}
fn glass_specular(_: &mut[u32],_:usize,_:usize,_:(i32,i32,i32,i32),_:i32,_:dunit_style::shell::GlassMaterial){}
fn glass_edge(_: &mut[u32],_:usize,_:usize,_:(i32,i32,i32,i32),_:i32,_:i32){}
fn draw_shape_shadow(_: &dunit_style::shell::Visuals,_:&mut[u32],_:usize,_:usize,_:i32,_:i32,_:i32,_:i32,_:i32,_:i32,_:i32,_:bool){}
fn blit_icon(_: &mut[u32],_:usize,_:usize,_:&[u32],_:usize,_:usize,_:i32,_:i32,_:i32,_:i32){}
fn draw_text_ttf_alpha_clipped(_: &mut[u32],_:usize,_:usize,_:&Font,_:i32,_:i32,_:f32,_:&str,_:u32,_:u32,_:(i32,i32,i32,i32))->i32{0}
fn text_width_ttf(_: &Font,_:&str,_:f32)->i32{0}
#[path="shell_geometry.rs"] pub mod primitive_geometry;
mod shell_runtime {
    pub use crate::primitive_geometry as geometry;
    pub fn line(_: &mut[u32],_:usize,_:usize,_:i32,_:i32,_:i32,_:i32,_:u32){}
}
mod liquid_glass{
    pub struct Material;
    impl Material{pub fn from_style(_:dunit_style::shell::GlassMaterial)->Self{Self}}
    pub fn adaptive_tint(_: &[u32],_:usize,_:usize,_:usize,_:(i32,i32,i32,i32),_:dunit_style::shell::GlassMaterial,_:u32)->u32{0}
    pub fn glint_interactive(_: &mut[u32],_:usize,_:usize,_:(i32,i32,i32,i32),_:i32,_:Material,_:Option<(i32,i32)>){}
}
mod glass_cache;
mod desktop_widgets_v2;
fn main(){}
