//! Instruction discovery for Mach-O. Only PC-relative address fields are
//! normalized. Stack sizes, save/restore pairs, registers and tags stay exact.
use super::instructions::{Reference, ReferenceKind, Shape};
use anyhow::{Context, Result, bail, ensure};
use yaxpeax_arch::{Decoder, U8Reader};
use yaxpeax_arm::armv8::a64::{InstDecoder, Opcode, Operand};

fn mask(shape: &mut Shape, at: usize, bits: u32) {
    for (i, m) in bits.to_le_bytes().into_iter().enumerate() {
        // The fixed map is only an anchor prefilter. same_shape also compares
        // all unmasked bits of partially variable instruction bytes.
        if m != 0 {
            shape.fixed[at + i] = false;
            shape.bytes[at + i] &= !m;
        }
    }
}

// Match a page producer only with an adjacent consumer of that same register.
// Never infer register liveness across unmodeled instructions or branches.
fn consumer(word: u32, rd: u32) -> Option<(u64, usize)> {
    if rd == 31 || (word >> 5) & 31 != rd {
        return None;
    }
    let imm = u64::from((word >> 10) & 4095);
    let width = match word & 0xffc00000 {
        0x91000000 => return Some((imm, 0)), // ADD Xd, Xn, #imm12
        0x39400000 => 1,                     // LDRB
        0x79400000 => 2,                     // LDRH
        0xb9400000 | 0xb9800000 | 0xbd400000 => 4,
        0xf9400000 | 0xfd400000 => 8,
        0x3dc00000 => 16,
        _ => return None,
    };
    Some((imm * width as u64, width))
}

const ADR_BITS: u32 = 0x60ffffe0;
pub(super) fn decode(bytes: &[u8], rva: u64) -> Result<Shape> {
    ensure!(
        !bytes.is_empty()
            && bytes.len() <= 1024 * 1024
            && bytes.len().is_multiple_of(4)
            && rva.is_multiple_of(4),
        "Invalid arm64 function bounds"
    );
    let end = rva
        .checked_add(bytes.len() as u64)
        .context("Function address overflow")?;
    let mut shape = Shape {
        bytes: bytes.to_vec(),
        fixed: vec![true; bytes.len()],
        references: vec![],
        indirect_transfers: vec![],
        instructions: bytes.len() / 4,
    };
    let mut reader = U8Reader::new(bytes);
    let mut page = None;
    for (index, raw) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let at = index * 4;
        let pc = rva + at as u64;
        let word = u32::from_le_bytes(*raw);
        let inst = InstDecoder::default()
            .decode(&mut reader)
            .ok()
            .with_context(|| format!("Invalid arm64 instruction at {pc:#x}"))?;
        use Opcode::*;
        ensure!(
            !matches!(inst.opcode, Invalid | UDF),
            "Undefined arm64 instruction at {pc:#x}"
        );
        if matches!(
            inst.opcode,
            BR | BLR | BRAA | BRAAZ | BRAB | BRABZ | BLRAA | BLRAAZ | BLRAB | BLRABZ
        ) {
            shape.indirect_transfers.push(at);
        }
        if let Some((prior, rd, base)) = page.take()
            && let Some((offset, width)) = consumer(word, rd)
        {
            let target = u64::checked_add(base, offset).context("Page target overflow")?;
            mask(&mut shape, prior, ADR_BITS);
            mask(&mut shape, at, 0x003ffc00);
            shape.references.push(Reference {
                instruction: prior,
                operand: prior,
                size: 8,
                kind: ReferenceKind::Memory,
                target,
                internal: (rva..end).contains(&target),
                width,
            });
        }
        let Some(offset) = inst.operands.iter().find_map(|op| match op {
            Operand::PCOffset(delta) => Some(*delta),
            _ => None,
        }) else {
            continue;
        };
        let origin = if inst.opcode == ADRP { pc & !4095 } else { pc };
        let target = origin
            .checked_add_signed(offset)
            .context("PC-relative address overflow")?;
        let (kind, bits, width) = match inst.opcode {
            ADRP => {
                page = Some((at, word & 31, target));
                continue;
            }
            ADR => (ReferenceKind::Memory, ADR_BITS, 0),
            B | BL => (ReferenceKind::Branch, 0x03ffffff, 0),
            TBZ | TBNZ => (ReferenceKind::Branch, 0x0007ffe0, 0),
            CBZ | CBNZ | Bcc(_) | BCcc(_) => (ReferenceKind::Branch, 0x00ffffe0, 0),
            LDR | LDRSW | PRFM => {
                let width = match word >> 24 {
                    0x18 | 0x98 | 0x1c => 4,
                    0x58 | 0x5c => 8,
                    0x9c => 16,
                    0xd8 => 0,
                    _ => bail!("Unknown literal load at {pc:#x}"),
                };
                (ReferenceKind::Memory, 0x00ffffe0, width)
            }
            _ => bail!("Unmodeled arm64 PC-relative operand at {pc:#x}"),
        };
        let internal = (rva..end).contains(&target);
        if !internal || kind == ReferenceKind::Memory {
            mask(&mut shape, at, bits);
        }
        shape.references.push(Reference {
            instruction: at,
            operand: at,
            size: 4,
            kind,
            target,
            internal,
            width,
        });
    }
    Ok(shape)
}

/// Index anchors only after decoding their entire containing function.
/// The resulting call graph is diagnostic and cannot produce a receipt.
pub(super) fn discover<'a>(
    image: &impl super::Image<'a>,
    ranges: &std::collections::BTreeMap<u32, u32>,
    anchors: &std::collections::BTreeMap<&str, Vec<u32>>,
) -> Result<serde_json::Value> {
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};
    let by_address: BTreeMap<_, _> = anchors
        .iter()
        .flat_map(|(&name, addresses)| addresses.iter().map(move |&addr| (u64::from(addr), name)))
        .collect();
    let mut xrefs = BTreeMap::<_, BTreeSet<u32>>::new();
    let mut functions = BTreeMap::new();
    let mut rejected = 0;
    for (&start, &end) in ranges {
        let body = image.rva_bytes(start, (end - start) as usize)?;
        let Ok(shape) = decode(body, u64::from(start)) else {
            rejected += 1;
            continue;
        };
        let mut hits = Vec::new();
        let mut calls = BTreeSet::new();
        for edge in &shape.references {
            match edge.kind {
                ReferenceKind::Memory => {
                    if let Some(name) = by_address.get(&edge.target) {
                        hits.push(
                            json!({"name":name,"offset":edge.instruction,"target":edge.target}),
                        );
                        xrefs.entry(*name).or_default().insert(start);
                    }
                }
                ReferenceKind::Branch
                    if !edge.internal && body[edge.instruction + 3] & 0xfc == 0x94 =>
                {
                    calls.insert(edge.target);
                }
                _ => {}
            }
        }
        if !hits.is_empty() {
            ensure!(functions.len() < 4096, "Too many anchor functions");
            functions.insert(start,json!({"end":end,"references":hits,"calls":calls,"indirect":shape.indirect_transfers}));
        }
    }
    Ok(
        json!({"decoded":ranges.len()-rejected,"rejected":rejected,"anchor_functions":xrefs,"evidence":functions}),
    )
}

#[cfg(test)]
mod tests {
    use super::super::instructions::same_shape;
    use super::*;
    fn words(w: &[u32]) -> Vec<u8> {
        w.iter().flat_map(|w| w.to_le_bytes()).collect()
    }
    #[test]
    fn resolves_page_add_scaled_load_and_signed_calls() {
        let code = words(&[
            0xb0000009, 0x91048120, 0x9000000a, 0xf9400d41, 0x97fffff8, 0x14000010, 0xd63f0100,
            0xd65f03c0,
        ]);
        let a = decode(&code, 0x1ff8).unwrap();
        assert_eq!(
            a.references
                .iter()
                .map(|r| (r.target, r.width))
                .collect::<Vec<_>>(),
            [(0x2120, 0), (0x2018, 8), (0x1fe8, 0), (0x204c, 0)]
        );
        assert_eq!(a.indirect_transfers, [24]);
        let mut moved = code.clone();
        moved[4..8].copy_from_slice(&0x91088120u32.to_le_bytes());
        assert!(same_shape(&a, &decode(&moved, 0x3ff8).unwrap()));
        moved[4] ^= 1;
        assert!(!same_shape(&a, &decode(&moved, 0x3ff8).unwrap()));
    }
    #[test]
    fn internal_branches_frames_and_unpaired_immediates_stay_fixed() {
        let mut code = words(&[
            0xa9bf7bfd, 0x910003fd, 0xb4000040, 0x90000008, 0x91008120, 0xa8c17bfd, 0xd65f03c0,
        ]);
        let a = decode(&code, 0x1000).unwrap();
        assert_eq!(a.references.len(), 1);
        assert!(a.references[0].internal);
        assert!(a.fixed.iter().all(|b| *b));
        for (i, bit) in [(2, 1), (8, 32), (17, 4), (22, 1)] {
            code[i] ^= bit;
            assert!(!same_shape(&a, &decode(&code, 0x1000).unwrap()));
            code[i] ^= bit;
        }
        assert!(decode(&code[1..], 0x1000).is_err());
        assert!(decode(&code, 0x1002).is_err());
        assert!(decode(&[0; 4], 0x1000).is_err());
    }
}
