use serde_json::{json, Value};
fn draw(req: &Value) -> String {
    let text = req["selection"]["text"].as_str().unwrap_or_default();
    let max = req["settings"]["maxNodes"].as_u64().unwrap_or(60) as usize;
    let labels = req["options"]["labels"] != false;
    let horizontal = req["options"]["direction"] == "start";
    let nodes: Vec<_> = text
        .split("->")
        .flat_map(str::lines)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(max)
        .collect();
    let (w, h) = if horizontal {
        (180 * nodes.len(), 60)
    } else {
        (180, 60 * nodes.len())
    };
    let mut svg = format!(r#"<svg viewBox="0 0 {w} {h}">"#);
    for (i, node) in nodes.iter().enumerate() {
        let (x, y) = if horizontal {
            (180 * i, 0)
        } else {
            (0, 60 * i)
        };
        if i > 0 {
            let path = if horizontal {
                format!("M{} 20h20", x - 20)
            } else {
                format!("M80 {}v20", y - 20)
            };
            svg.push_str(&format!(r#"<path d="{path}" stroke="currentColor"/>"#))
        }
        let label = if labels {
            node.chars()
                .take(18)
                .collect::<String>()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        } else {
            String::new()
        };
        svg.push_str(&format!(r#"<rect x="{x}" y="{y}" width="160" height="40" rx="6" fill="white" stroke="gray"/><text x="{}" y="{}" text-anchor="middle" fill="black">{label}</text>"#,x+80,y+25));
    }
    svg + "</svg>"
}
#[test]
fn escape() {
    assert!(draw(&json!({"selection":{"text":"مرحبا -> <test>"}})).contains("&lt;test&gt;"))
}
#[cfg(target_arch = "wasm32")]
mod guest {
    use super::*;
    use std::alloc::{alloc as take, dealloc as give, Layout};
    #[link(wasm_import_module = "host")]
    extern "C" {
        fn host_result(p: *const u8, n: usize) -> i32;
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

    unsafe fn run(p: *mut u8, n: usize, mode: &str) -> i32 {
        let Ok(req) = serde_json::from_slice::<Value>(&taken(p, n)) else {
            return 1;
        };
        let text = req["selection"]["text"].as_str().unwrap_or_default();
        let reply = if text.trim().is_empty() {
            json!({"nothing":"Select lines to draw."})
        } else {
            match mode {
                "preview" => json!({"preview":{"title":"Diagram","svg":draw(&req)}}),
                "file" => json!({"file":draw(&req)}),
                "edit" => {
                    json!({"edit":{"replace":format!("\x60\x60\x60diagram\n{text}\n\x60\x60\x60")}})
                }
                _ => json!({"nothing":"See the outline preview."}),
            }
        };
        let bytes = reply.to_string();
        host_result(bytes.as_ptr(), bytes.len())
    }
    #[no_mangle]
    pub unsafe extern "C" fn on_preview(p: *mut u8, n: usize) -> i32 {
        run(p, n, "preview")
    }
    #[no_mangle]
    pub unsafe extern "C" fn on_save_svg(p: *mut u8, n: usize) -> i32 {
        run(p, n, "file")
    }
    #[no_mangle]
    pub unsafe extern "C" fn on_make_diagram(p: *mut u8, n: usize) -> i32 {
        run(p, n, "edit")
    }
    #[no_mangle]
    pub unsafe extern "C" fn on_outline(p: *mut u8, n: usize) -> i32 {
        run(p, n, "outline")
    }
}
