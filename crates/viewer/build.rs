use std::path::Path;

const ICON: u16 = 3;
const GROUP_ICON: u16 = 14;
const MANIFEST: u16 = 24;
const SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];
const DETAIL: u32 = 8;

const MANIFEST_HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" xmlns:asmv3="urn:schemas-microsoft-com:asm.v3" xmlns:winrtv1="urn:schemas-microsoft-com:winrt.v1" manifestVersion="1.0">
"#;

const MANIFEST_TAIL: &str = r#"  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#;

fn cube(x: f32, y: f32) -> Option<[f32; 3]> {
    let (x, y) = ((x - 0.5) / 0.47, (y - 0.5) / 0.47);
    let side = 3.0f32.sqrt() / 2.0;
    if x.abs() > side || y.abs() > 1.0 - x.abs() / side * 0.5 {
        return None;
    }
    let edge = x.abs() / side * 0.5;
    Some(if y < -edge {
        [245.0, 247.0, 250.0]
    } else if x < 0.0 {
        [126.0, 160.0, 196.0]
    } else {
        [58.0, 84.0, 116.0]
    })
}

fn draw(size: u32) -> Vec<u8> {
    let mut pixels = Vec::new();
    for at in 0..size * size {
        let (x, y) = (at % size, at / size);
        let mut total = [0.0; 3];
        let mut covered = 0.0;
        for step in 0..DETAIL * DETAIL {
            let place = |cell: u32, part: u32| (cell as f32 + (part as f32 + 0.5) / DETAIL as f32) / size as f32;
            if let Some(color) = cube(place(x, step % DETAIL), place(y, step / DETAIL)) {
                (0..3).for_each(|channel| total[channel] += color[channel]);
                covered += 1.0;
            }
        }
        let average = total.map(|value| if covered > 0.0 { value / covered } else { 0.0 } as u8);
        pixels.extend([average[0], average[1], average[2], (covered * 255.0 / (DETAIL * DETAIL) as f32) as u8]);
    }
    pixels
}

fn encode(size: u32) -> Vec<u8> {
    let pixels = draw(size);
    let mut out = Vec::new();
    if size == 256 {
        let mut encoder = png::Encoder::new(&mut out, size, size);
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
        return out;
    }
    for value in [40, size, size * 2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
        out.extend(value.to_le_bytes());
    }
    for row in pixels.chunks(size as usize * 4).rev() {
        row.chunks(4).for_each(|pixel| out.extend([pixel[2], pixel[1], pixel[0], pixel[3]]));
    }
    out.resize(out.len() + (size.div_ceil(32) * 4 * size) as usize, 0);
    out
}

fn resource(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    for value in [0xffff, kind, 0xffff, id, 0, 0, 0x1030, 0x0409] {
        out.extend(value.to_le_bytes());
    }
    out.extend([0; 8]);
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let mut file = Vec::new();
    resource(&mut file, 0, 0, &[]);
    let mut group = [0u16, 1, SIZES.len() as u16].map(u16::to_le_bytes).concat();
    for (index, size) in SIZES.into_iter().enumerate() {
        let image = encode(size);
        let id = index as u16 + 1;
        group.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        group.extend((image.len() as u32).to_le_bytes());
        group.extend(id.to_le_bytes());
        resource(&mut file, ICON, id, &image);
    }
    resource(&mut file, GROUP_ICON, 1, &group);
    let activation = std::env::var("DEP_WINAPPSDK_ACTIVATION").unwrap();
    println!("cargo:rerun-if-changed={activation}");
    let manifest = format!("{MANIFEST_HEAD}{}{MANIFEST_TAIL}", std::fs::read_to_string(&activation).unwrap());
    resource(&mut file, MANIFEST, 1, manifest.as_bytes());
    let out = std::env::var("OUT_DIR").unwrap();
    std::fs::write(Path::new(&out).join("logo.png"), encode(256)).unwrap();
    let path = Path::new(&out).join("focusviewer.res");
    std::fs::write(&path, file).unwrap();
    println!("cargo:rustc-link-arg-bins={}", path.display());
    if std::env::var_os("CARGO_FEATURE_BUNDLE").is_some() {
        bundle();
    }
}

fn bundle() {
    let out = std::env::var("OUT_DIR").unwrap();
    let built = Path::new(&out).ancestors().nth(3).unwrap();
    for (variable, name) in [("FOCUSVIEWER_SHELL", "focusviewer_shell.dll"), ("FOCUSVIEWER_MENU", "focusviewer_menu.dll")] {
        let path = built.join(name);
        assert!(path.is_file(), "{} is missing, build focusviewer-shell and focusviewer-menu with the same profile first", path.display());
        println!("cargo:rerun-if-changed={}", path.display());
        println!("cargo:rustc-env={variable}={}", path.display());
    }
}
