//! Resolve PE imports by DLL and symbol, never by a displacement alone.
use super::{Image, Pe, u32_at, u64_at};
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeMap;

fn name<'a>(pe: &impl Image<'a>, rva: u32) -> Result<String> {
    let mut text = Vec::new();
    for n in 0..1024 {
        let byte = pe.rva_bytes(rva.checked_add(n).context("Import name overflow")?, 1)?[0];
        if byte == 0 {
            ensure!(!text.is_empty(), "Empty import name");
            return String::from_utf8(text).context("Invalid import name");
        }
        ensure!(byte.is_ascii_graphic(), "Invalid import character");
        text.push(byte);
    }
    bail!("Unterminated import name")
}

pub(super) fn read(pe: &Pe<'_>) -> Result<BTreeMap<u32, String>> {
    let (rva, size) = pe.directories[1];
    let mut imports = BTreeMap::new();
    if rva == 0 && size == 0 {
        return Ok(imports);
    }
    ensure!(
        (20..=20 * 4096).contains(&size),
        "Invalid import directory size"
    );
    let directory = pe.rva_bytes(rva, size as usize)?;
    for descriptor in directory.as_chunks::<20>().0 {
        if descriptor.iter().all(|b| *b == 0) {
            return Ok(imports);
        }
        let lookup = u32_at(descriptor, 0)?;
        let dll = name(pe, u32_at(descriptor, 12)?)?.to_ascii_lowercase();
        let iat = u32_at(descriptor, 16)?;
        ensure!(
            lookup != 0 && iat != 0,
            "Unverifiable bound import directory"
        );
        let mut terminated = false;
        for i in 0..65536u32 {
            let slot = iat.checked_add(i * 8).context("IAT overflow")?;
            pe.rva_bytes(slot, 8)?;
            let entry = u64_at(
                pe.rva_bytes(
                    lookup
                        .checked_add(i * 8)
                        .context("Import lookup overflow")?,
                    8,
                )?,
                0,
            )?;
            if entry == 0 {
                terminated = true;
                break;
            }
            let symbol = if entry & (1 << 63) != 0 {
                ensure!(entry & 0x7fff_ffff_ffff_0000 == 0, "Invalid import ordinal");
                format!("#{}", entry & 0xffff)
            } else {
                let target = u32::try_from(entry).context("Import name RVA overflow")?;
                pe.rva_bytes(target, 2)?;
                name(pe, target.checked_add(2).context("Import hint overflow")?)?
            };
            ensure!(
                imports.insert(slot, format!("{dll}!{symbol}")).is_none(),
                "Overlapping import slots"
            );
        }
        ensure!(terminated, "Unterminated import lookup table");
    }
    bail!("Import directory has no terminator")
}

/// Recognize exactly the x64 JMP [RIP+disp32] import thunk. Other code is
/// returned as unresolved and must have its own function contract.
pub(super) fn thunk(
    pe: &Pe<'_>,
    imports: &BTreeMap<u32, String>,
    rva: u32,
) -> Result<Option<String>> {
    let bytes = pe.rva_bytes(rva, 6)?;
    if bytes[..2] != [0xff, 0x25] {
        return Ok(None);
    }
    let target = rva as i64 + 6 + i32::from_le_bytes(bytes[2..6].try_into()?) as i64;
    let target = u32::try_from(target).context("Import thunk target overflow")?;
    Ok(imports.get(&target).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Vec<u8> {
        let (mut bytes, _) = super::super::tests::fixture();
        // Use the fixture's .text padding as a tiny import directory.
        bytes[0x200..0x280].fill(0);
        bytes[0x98 + 120..0x98 + 124].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[0x98 + 124..0x98 + 128].copy_from_slice(&40u32.to_le_bytes());
        bytes[0x200..0x204].copy_from_slice(&0x1040u32.to_le_bytes());
        bytes[0x20c..0x210].copy_from_slice(&0x1060u32.to_le_bytes());
        bytes[0x210..0x214].copy_from_slice(&0x1050u32.to_le_bytes());
        bytes[0x240..0x248].copy_from_slice(&0x1070u64.to_le_bytes());
        bytes[0x260..0x26d].copy_from_slice(b"KERNEL32.dll\0");
        bytes[0x272..0x27c].copy_from_slice(b"HeapAlloc\0");
        bytes[0x2e0..0x2e6].copy_from_slice(&[0xff, 0x25, 0x6a, 0xff, 0xff, 0xff]);
        bytes
    }
    #[test]
    fn resolves_dll_symbol_thunks_and_rejects_a_different_import() {
        let mut bytes = fixture();
        let pe = Pe::parse(&bytes).unwrap();
        let imports = read(&pe).unwrap();
        assert_eq!(imports[&0x1050], "kernel32.dll!HeapAlloc");
        assert_eq!(
            thunk(&pe, &imports, 0x10e0).unwrap().as_deref(),
            Some("kernel32.dll!HeapAlloc")
        );
        bytes[0x272] = b'X';
        assert_ne!(
            read(&Pe::parse(&bytes).unwrap()).unwrap()[&0x1050],
            imports[&0x1050]
        );
    }
    #[test]
    fn malformed_imports_do_not_become_compatible() {
        for (at, value) in [(0x200, 0), (0x20c, 0xff), (0x214, 1), (0x247, 0x40)] {
            let mut bytes = fixture();
            bytes[at] = value;
            assert!(read(&Pe::parse(&bytes).unwrap()).is_err(), "offset {at:x}");
        }
    }
}
