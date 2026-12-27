//! A client title is bounded visual metadata, never an application identity.
extern crate alloc;
use alloc::{rc::Rc,string::String};

// The accepted GUI-v1 SetTitle limit. The compositor keeps this bound even
// when called from a future local adapter.
const MAX_BYTES:usize=160;

#[derive(Clone,Debug,Default,PartialEq,Eq)]
pub(crate) struct Title(Option<Rc<str>>);
impl Title {
    /// Called only after model acceptance of the authenticated surface request.
    /// Keep a single readable line; directional controls cannot reorder chrome.
    /// Empty/whitespace titles select the existing registry fallback.
    pub fn from_accepted(text:&str)->Self {
        if text.len()>MAX_BYTES{return Self::default();}
        let clean:String=text.chars().map(|c|if c.is_control()||matches!(c,
            '\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'|'\u{2029}'|
            '\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{206f}') {' '}else{c}).collect();
        let line=clean.trim();
        Self((!line.is_empty()).then(||Rc::from(line)))
    }
    pub fn as_str(&self)->Option<&str>{self.0.as_deref()}
    pub fn display<'a>(&'a self,fallback:&'a str)->&'a str{self.as_str().unwrap_or(fallback)}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]fn ordinary_utf8_and_bound(){
        let text="Окно — 日本語";
        assert_eq!(Title::from_accepted(text).display("Fallback"),text);
        let full="é".repeat(80);
        assert_eq!(Title::from_accepted(&full).as_str(),Some(full.as_str()));
        assert_eq!(Title::from_accepted(&(full+"x")).display("Fallback"),"Fallback");
    }
    #[test]fn empty_and_controls_have_a_manifest_fallback(){
        assert_eq!(Title::from_accepted("").display("Manifest"),"Manifest");
        assert_eq!(Title::from_accepted(" \n\t\u{202e} ").display("Manifest"),"Manifest");
        assert_eq!(Title::from_accepted("one\n\u{202e}two\u{2069}").display("Manifest"),"one  two");
    }
    #[test]fn visual_snapshot_has_exact_value_equality(){
        let a=Title::from_accepted("A");let snapshot=a.clone();
        assert_eq!(a,snapshot);
        assert_ne!(snapshot,Title::from_accepted("B"));
        assert_ne!(snapshot,Title::default());
        assert_eq!(Title::from_accepted("A"),Title::from_accepted("A"));
    }
}
