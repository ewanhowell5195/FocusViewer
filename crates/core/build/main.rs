mod studio;

use std::path::Path;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_ENABLE_STRICTNESS, D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::core::PCSTR;

const SHADERS: [(&str, &str); 18] = [
    ("vs_model", "vs_5_0"),
    ("vs_model_skinned", "vs_5_0"),
    ("vs_shadow", "vs_5_0"),
    ("vs_shadow_skinned", "vs_5_0"),
    ("vs_floor", "vs_5_0"),
    ("vs_screen", "vs_5_0"),
    ("ps_model", "ps_5_0"),
    ("ps_cutout", "ps_5_0"),
    ("gs_wire", "gs_5_0"),
    ("ps_wire", "ps_5_0"),
    ("ps_shadow", "ps_5_0"),
    ("ps_floor", "ps_5_0"),
    ("ps_bands", "ps_5_0"),
    ("ps_blur", "ps_5_0"),
    ("ps_average", "ps_5_0"),
    ("ps_picture", "ps_5_0"),
    ("ps_present", "ps_5_0"),
    ("ps_raw", "ps_5_0"),
];

fn compile(source: &str, entry: &str, target: &str) -> Vec<u8> {
    let name = |text: &str| format!("{text}\0");
    let (entry_name, target_name) = (name(entry), name(target));
    let (mut code, mut errors) = (None, None);
    unsafe {
        let result = D3DCompile(source.as_ptr() as _, source.len(), PCSTR(c"model.hlsl".as_ptr() as _), None, None, PCSTR(entry_name.as_ptr()), PCSTR(target_name.as_ptr()), D3DCOMPILE_OPTIMIZATION_LEVEL3 | D3DCOMPILE_ENABLE_STRICTNESS, 0, &mut code, Some(&mut errors));
        if let Err(error) = result {
            let text = errors.map(|blob| String::from_utf8_lossy(std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())).into_owned()).unwrap_or_default();
            panic!("{entry}: {error}\n{text}");
        }
        let code = code.expect("no shader code");
        std::slice::from_raw_parts(code.GetBufferPointer() as *const u8, code.GetBufferSize()).to_vec()
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build");
    println!("cargo:rerun-if-changed=shaders");
    let out = std::env::var("OUT_DIR").unwrap();
    let out = Path::new(&out);
    let source = std::fs::read_to_string("shaders/model.hlsl").unwrap();
    for (entry, target) in SHADERS {
        std::fs::write(out.join(format!("{entry}.cso")), compile(&source, entry, target)).unwrap();
    }
    let studio = studio::Studio::new();
    std::fs::write(out.join("studio.bin"), studio.cubemap()).unwrap();
    std::fs::write(out.join("lights.bin"), studio.lights()).unwrap();
    std::fs::write(out.join("studio.rs"), format!("pub const FACE: u32 = {};\npub const MIPS: u32 = {};\npub const LIGHTS: usize = {};\n", studio::FACE, studio::MIPS, studio::LIGHTS)).unwrap();
}
