//! Compiles GPUI's D3D11 shaders (gpui_renderer_d3d11/src/shaders.hlsl) to .cso with
//! D3DCompiler_43.dll, as its build script does with fxc.exe (`/T *_4_1 /E <entry> /O3`).
use std::ffi::{CString, c_void};

type Compile = unsafe extern "system" fn(
    *const c_void,
    usize,
    *const i8,
    *const c_void,
    *const c_void,
    *const i8,
    *const i8,
    u32,
    u32,
    *mut *mut Blob,
    *mut *mut Blob,
) -> i32;

#[repr(C)]
struct Blob {
    vtable: *const BlobVtable,
}
#[repr(C)]
struct BlobVtable {
    query: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut Blob) -> u32,
    pointer: unsafe extern "system" fn(*mut Blob) -> *const u8,
    size: unsafe extern "system" fn(*mut Blob) -> usize,
}

unsafe extern "system" {
    fn LoadLibraryA(name: *const i8) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const i8) -> *mut c_void;
}

unsafe fn bytes(blob: *mut Blob) -> Vec<u8> {
    unsafe {
        let v = &*(*blob).vtable;
        std::slice::from_raw_parts((v.pointer)(blob), (v.size)(blob)).to_vec()
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (source_path, out_dir) = (&args[1], &args[2]);
    let source = std::fs::read(source_path).expect("read hlsl");
    let modules = [
        "quad",
        "opaque_quad",
        "shadow",
        "path_tile",
        "underline",
        "monochrome_sprite",
        "subpixel_sprite",
        "polychrome_sprite",
    ];
    unsafe {
        let dll = LoadLibraryA(c"D3DCompiler_43.dll".as_ptr());
        assert!(!dll.is_null(), "D3DCompiler_43.dll not found");
        let compile: Compile = std::mem::transmute(GetProcAddress(dll, c"D3DCompile".as_ptr()));
        let name = CString::new("shaders.hlsl").unwrap();
        for module in modules {
            for (stage, suffix) in [("vertex", "vs"), ("fragment", "ps")] {
                let entry = CString::new(format!("{module}_{stage}")).unwrap();
                let profile = CString::new(format!("{suffix}_4_1")).unwrap();
                let (mut code, mut errors) = (std::ptr::null_mut(), std::ptr::null_mut());
                let hr = compile(
                    source.as_ptr().cast(),
                    source.len(),
                    name.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    entry.as_ptr(),
                    profile.as_ptr(),
                    1 << 15,
                    0,
                    &mut code,
                    &mut errors,
                );
                if !errors.is_null() {
                    eprintln!(
                        "{module}_{stage}: {}",
                        String::from_utf8_lossy(&bytes(errors))
                    );
                }
                assert!(
                    hr >= 0 && !code.is_null(),
                    "{module}_{stage} failed: {hr:#x}"
                );
                std::fs::write(format!("{out_dir}/{module}_{suffix}.cso"), bytes(code)).unwrap();
                println!("{module}_{suffix}.cso");
            }
        }
    }
}
