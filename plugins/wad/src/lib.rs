//! Opens the WAD files of Doom and its relatives as archives.
use hc_plugin::{fail, read, size, take, write};
use std::collections::HashMap;

hc_plugin::plugin!("name=Doom WAD\narchives=*.wad\n");

/// Place, size and name of each lump.
fn lumps() -> Vec<(u32, u32, String)> {
    let head: [u8; 12] = take(0);
    if !matches!(&head[..4], b"IWAD" | b"PWAD") {
        fail("This is not a WAD file");
    }
    let number = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let (count, at) = (number(&head[4..]) as usize, number(&head[8..]) as u64);
    if count as u64 * 16 > size().saturating_sub(at) {
        fail("The directory of the WAD file is damaged");
    }
    let name = |b: &[u8]| {
        let text = b.split(|c| *c == 0).next().unwrap_or_default();
        text.iter().map(|c| if c.is_ascii_graphic() && !b"/\\:".contains(c) { *c as char } else { '_' }).collect()
    };
    read(at, count * 16).chunks_exact(16).map(|e| (number(e), number(&e[4..]), name(&e[8..]))).collect()
}

/// `E1M1` or `MAP01`: the lumps after it belong to a map.
fn is_map(n: &str) -> bool {
    matches!(n.as_bytes(), [b'E', a, b'M', b] | [b'M', b'A', b'P', a, b] if a.is_ascii_digit() && b.is_ascii_digit())
}

const OF_MAP: [&str; 11] = [
    "THINGS", "LINEDEFS", "SIDEDEFS", "VERTEXES", "SEGS", "SSECTORS", "NODES", "SECTORS", "REJECT", "BLOCKMAP", "BEHAVIOR",
];

#[unsafe(no_mangle)]
extern "C" fn hc_list() {
    let mut map = String::new();
    let mut used: HashMap<String, u32> = HashMap::new();
    for (_, size, name) in lumps() {
        if is_map(&name) {
            map = name.clone();
        } else if !OF_MAP.contains(&&name[..]) {
            map.clear();
        }
        // The parts of each map have the same names, so every map is a directory.
        let mut path = if map.is_empty() { name } else { format!("{map}/{name}") };
        let n = used.entry(path.clone()).or_default();
        *n += 1;
        if *n > 1 {
            path = format!("{path}~{n}");
        }
        write(format!("{size} 0 - {path}.lmp\n"));
    }
}

#[unsafe(no_mangle)]
extern "C" fn hc_extract(index: u32) {
    let lumps = lumps();
    let Some((at, len, _)) = lumps.get(index as usize) else { fail("There is no such file") };
    let (mut at, end) = (*at as u64, *at as u64 + *len as u64);
    if end > size() {
        fail("This part of the WAD file is missing");
    }
    while at < end {
        let b = read(at, (end - at).min(65536) as usize);
        write(&b);
        at += b.len() as u64;
    }
}
