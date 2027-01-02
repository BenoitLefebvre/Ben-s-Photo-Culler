//! On Windows, gives the program its icon and its version, as File Explorer shows
//! them. The resources are written here as the linker reads them, so that no
//! other program is needed for it. See `packaging/windows/make-icon.py` for the
//! icon.

use std::path::Path;

/// Kinds of resources, by the numbers of Windows.
const ICON: u16 = 3;
const GROUP_OF_ICONS: u16 = 14;
const VERSION: u16 = 16;
/// English of the United States, and the text as Unicode.
const LANGUAGE: u16 = 0x0409;
const UNICODE: u16 = 0x04b0;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let icon = std::fs::read("assets/icon.ico").expect("the icon is missing");
    let version = std::env::var("CARGO_PKG_VERSION").expect("no version");
    let made = resources(&icon, &version);
    let out = std::env::var("OUT_DIR").expect("no folder for the result");
    let path = Path::new(&out).join("program.res");
    std::fs::write(&path, made).expect("the resources cannot be written");
    println!("cargo:rustc-link-arg-bins={}", path.display());
}

/// The file of resources: an empty one first, as such a file begins.
fn resources(icon: &[u8], version: &str) -> Vec<u8> {
    let mut all = Vec::new();
    resource(&mut all, 0, 0, &[]);
    let count = usize::from(number(icon, 4));
    let mut group = Vec::new();
    for value in [0, 1, count as u16] {
        group.extend(value.to_le_bytes());
    }
    for at in 0..count {
        let entry = &icon[6 + 16 * at..][..16];
        let size = long(entry, 8) as usize;
        let start = long(entry, 12) as usize;
        let id = at as u16 + 1;
        resource(&mut all, ICON, id, &icon[start..][..size]);
        // The same as in the file, but with the number in place of the position.
        group.extend(&entry[..12]);
        group.extend(id.to_le_bytes());
    }
    resource(&mut all, GROUP_OF_ICONS, 1, &group);
    resource(&mut all, VERSION, 1, &version_info(version));
    all
}

fn number(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn long(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn pad(bytes: &mut Vec<u8>) {
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
}

/// One resource with its header. Kind and name are numbers.
fn resource(all: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    all.extend((data.len() as u32).to_le_bytes());
    all.extend(32u32.to_le_bytes());
    for id in [kind, name] {
        all.extend(0xffffu16.to_le_bytes());
        all.extend(id.to_le_bytes());
    }
    all.extend(0u32.to_le_bytes());
    // As the resource compiler of Windows marks them.
    let flags: u16 = match kind {
        0 => 0,
        ICON => 0x1010,
        GROUP_OF_ICONS => 0x1030,
        _ => 0x0030,
    };
    all.extend(flags.to_le_bytes());
    let language = if kind == 0 { 0 } else { LANGUAGE };
    all.extend(language.to_le_bytes());
    all.extend([0; 8]);
    all.extend(data);
    pad(all);
}

fn wide(text: &str) -> Vec<u8> {
    let units = text.encode_utf16().chain([0]);
    units.flat_map(u16::to_le_bytes).collect()
}

/// A part of the version's description: its length, that of its value, whether
/// the value is text, its name, the value, and the parts inside it.
fn part(name: &str, value: &[u8], is_text: bool, inside: &[Vec<u8>]) -> Vec<u8> {
    let mut made = vec![0; 6];
    made.extend(wide(name));
    pad(&mut made);
    made.extend(value);
    for one in inside {
        pad(&mut made);
        made.extend(one);
    }
    let length = made.len() as u16;
    // Counted in letters for a text.
    let of_value = match is_text {
        true => value.len() / 2,
        false => value.len(),
    } as u16;
    made[..2].copy_from_slice(&length.to_le_bytes());
    made[2..4].copy_from_slice(&of_value.to_le_bytes());
    made[4..6].copy_from_slice(&u16::from(is_text).to_le_bytes());
    made
}

fn version_info(version: &str) -> Vec<u8> {
    let mut numbers = version
        .split('.')
        .map(|one| one.parse::<u32>().unwrap_or(0));
    let mut next = || numbers.next().unwrap_or(0);
    let (most, least) = (next() << 16 | next(), next() << 16);
    let fixed = [
        0xfeef_04bd,
        0x0001_0000,
        most,
        least,
        most,
        least,
        0x3f,
        0,
        // For Windows NT, a program.
        0x0004_0004,
        1,
        0,
        0,
        0,
    ];
    let fixed: Vec<u8> = fixed.into_iter().flat_map(u32::to_le_bytes).collect();
    let texts = [
        ("FileDescription", "Ben's Photo Culler"),
        ("FileVersion", version),
        ("OriginalFilename", "Ben's Photo Culler.exe"),
        ("ProductName", "Ben's Photo Culler"),
        ("ProductVersion", version),
    ];
    let texts: Vec<_> = texts
        .iter()
        .map(|(name, value)| part(name, &wide(value), true, &[]))
        .collect();
    let table = part("040904b0", &[], true, &texts);
    let told = part("StringFileInfo", &[], true, &[table]);
    let mut languages = LANGUAGE.to_le_bytes().to_vec();
    languages.extend(UNICODE.to_le_bytes());
    let spoken = part("Translation", &languages, false, &[]);
    let spoken = part("VarFileInfo", &[], true, &[spoken]);
    part("VS_VERSION_INFO", &fixed, false, &[told, spoken])
}
