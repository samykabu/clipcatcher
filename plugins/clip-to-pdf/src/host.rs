//! The line between the plugin and ClipCatcher.
//!
//! Text crosses it as a pointer and a length in the plugin's own memory. The
//! two `extern` functions below are all this plugin can ask for; ClipCatcher
//! answers each with 0, or with a number that says what went wrong.

/// ClipCatcher's error number, handed back unchanged when a step fails.
pub type Refused = i32;

/// What the plugin needs from ClipCatcher. The tests use a pretend one.
pub trait Host {
    /// The clip as JSON, with its text.
    fn read_clip(&mut self, id: &str) -> Result<Vec<u8>, Refused>;
    /// Hand over a piece of the document: "style", "cover", "contents" or "body".
    fn write(&mut self, section: &str, html: &str) -> Result<(), Refused>;
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::alloc::{alloc as take, dealloc as give, Layout};

    use super::{Host, Refused};

    #[link(wasm_import_module = "host")]
    extern "C" {
        fn host_result(p:*const u8,n:usize)->i32;
        fn host_read_item(id: *const u8, id_len: usize, scope: *const u8, scope_len: usize, out: *mut *mut u8, out_len: *mut usize) -> i32;
        fn host_document_write(section: *const u8, section_len: usize, html: *const u8, html_len: usize) -> i32;
    }

    pub struct ClipperFeed;

    impl Host for ClipperFeed {
        fn read_clip(&mut self, id: &str) -> Result<Vec<u8>, Refused> {
            let (mut at, mut len) = (std::ptr::null_mut(), 0);
            let status = unsafe {
                host_read_item(id.as_ptr(), id.len(), "body".as_ptr(), 4, &mut at, &mut len)
            };
            if status != 0 {
                return Err(status);
            }
            // ClipCatcher asked `alloc` for exactly `len` bytes and filled them.
            Ok(unsafe { taken(at, len) })
        }

        fn write(&mut self, section: &str, html: &str) -> Result<(), Refused> {
            let status = unsafe {
                host_document_write(section.as_ptr(), section.len(), html.as_ptr(), html.len())
            };
            if status == 0 { Ok(()) } else { Err(status) }
        }
    }

    /// Own a buffer that ClipCatcher got from `alloc`.
    pub unsafe fn taken(at: *mut u8, len: usize) -> Vec<u8> {
        if at.is_null() || len == 0 {
            return Vec::new();
        }
        Vec::from_raw_parts(at, len, len)
    }

    /// ClipCatcher calls this to get room for the text it passes in.
    #[no_mangle]
    pub extern "C" fn alloc(len: usize) -> *mut u8 {
        match Layout::array::<u8>(len) {
            Ok(layout) if len > 0 => unsafe { take(layout) },
            _ => std::ptr::null_mut(),
        }
    }

    #[no_mangle]
    pub unsafe extern "C" fn dealloc(at: *mut u8, len: usize) {
        if let Ok(layout) = Layout::array::<u8>(len) {
            if !at.is_null() && len > 0 {
                give(at, layout);
            }
        }
    }

    /// Called once when the plugin is turned on. 0 means ready.
    #[no_mangle]
    pub extern "C" fn init(_version: *const u8, _version_len: usize) -> i32 {
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn on_preview(at:*mut u8,len:usize)->i32 {
        let Ok(request)=serde_json::from_slice::<serde_json::Value>(&taken(at,len)) else {return crate::BAD_PAYLOAD};
        let options=&request["options"];
        let title=options["title"].as_str().filter(|s|!s.is_empty()).unwrap_or("Clip to PDF");
        let body=request["selection"]["text"].as_str().unwrap_or_default();
        let mut html=format!("<h1>{}</h1>",crate::escape(title));
        crate::markdown::render(body,title,crate::direction(&[body]),false,|part|{html.push_str(part);Ok::<(),i32>(())}).unwrap();
        let result=serde_json::json!({"preview":{"title":title,"html":html}}).to_string();
        host_result(result.as_ptr(),result.len())
    }

    /// The command "save-pdf" in the manifest calls this export.
    #[no_mangle]
    pub unsafe extern "C" fn on_save_pdf(at: *mut u8, len: usize) -> i32 {
        crate::run(&mut ClipperFeed, &taken(at, len))
    }
}
