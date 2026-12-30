//! Read only the legacy archive index and the collision table, never the art.
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

fn offset(entry: &[u8]) -> Option<u64> {
    Some(u32::from_le_bytes(entry.get(..4)?.try_into().ok()?).into())
}

fn flags(mut archive: impl Read + Seek) -> Option<Vec<u8>> {
    let mut header = [0; 4];
    archive.read_exact(&mut header).ok()?;
    let count = usize::try_from(u32::from_le_bytes(header)).ok()?;
    if !(2..=65536).contains(&count) {
        return None;
    }
    let mut index = vec![0; count * 17];
    archive.read_exact(&mut index).ok()?;
    let end = archive.seek(SeekFrom::End(0)).ok()?;
    let mut previous = u64::try_from(index.len() + 4).ok()?;
    let mut found = None;
    let entries = index.as_chunks::<17>().0;
    if entries.last()?[4] != 0 {
        return None;
    }
    let mut entries = entries.iter().peekable();
    while let Some(entry) = entries.next() {
        let start = offset(entry)?;
        if !(previous..=end).contains(&start) {
            return None;
        }
        previous = start;
        let name = entry[4..].split(|&b| b == 0).next()?;
        if name.eq_ignore_ascii_case(b"sotp.dat") {
            let stop = offset(*entries.peek()?)?;
            if found.replace((start, stop)).is_some() {
                return None;
            }
        }
    }
    let (start, stop) = found?;
    let size = usize::try_from(stop.checked_sub(start)?).ok()?;
    if !(1..=65535).contains(&size) {
        return None;
    }
    archive.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = vec![0; size];
    archive.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

fn mask(id: u16, flags: &[u8]) -> Option<u8> {
    match id {
        0 | 10000 => Some(0),
        _ => Some(flags.get(usize::from(id) - 1)? & 15),
    }
}

pub(super) fn load(directory: &Path, id: u16, cells: usize) -> Option<Vec<Option<bool>>> {
    let bytes = crate::api::maps::read(directory, id).ok()?;
    let body = bytes.get(..cells.checked_mul(6)?)?;
    let flags = flags(File::open(directory.parent()?.join("ia.dat")).ok()?)?;
    Some(
        body.as_chunks::<6>()
            .0
            .iter()
            .map(|c| {
                let left = mask(u16::from_le_bytes([c[2], c[3]]), &flags)?;
                let right = mask(u16::from_le_bytes([c[4], c[5]]), &flags)?;
                match left | right {
                    0 => Some(false),
                    15 => Some(true),
                    _ => None,
                }
            })
            .collect(),
    )
}
