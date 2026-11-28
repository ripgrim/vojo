//! Instruction-aware discovery evidence. This module cannot grant attachment.
//! Address operands are separated from bytes; field offsets, tags, sizes and
//! ordinary immediates remain part of the function fingerprint.
use anyhow::{Result, ensure};
use iced_x86::{Decoder, DecoderOptions, FlowControl, OpKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceKind {
    Branch,
    Memory,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reference {
    pub instruction: usize,
    pub operand: usize,
    pub size: usize,
    pub kind: ReferenceKind,
    pub target: u64,
    pub internal: bool,
    #[serde(default)]
    pub width: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Shape {
    pub bytes: Vec<u8>,
    pub fixed: Vec<bool>,
    pub references: Vec<Reference>,
    pub indirect_transfers: Vec<usize>,
    pub instructions: usize,
}

/// Decode exactly one supplied function range. Invalid/truncated instructions
/// and branches into the middle of an instruction are inconclusive, not masks.
pub fn decode(bytes: &[u8], rva: u64) -> Result<Shape> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= 1024 * 1024,
        "Invalid function size"
    );
    let end = rva
        .checked_add(bytes.len() as u64)
        .ok_or_else(|| anyhow::anyhow!("Function address overflow"))?;
    let mut decoder = Decoder::with_ip(64, bytes, rva, DecoderOptions::NONE);
    let mut result = Shape {
        bytes: bytes.to_vec(),
        fixed: vec![true; bytes.len()],
        references: Vec::new(),
        indirect_transfers: Vec::new(),
        instructions: 0,
    };
    let mut starts = BTreeSet::new();
    while decoder.can_decode() {
        let instruction = decoder.decode();
        ensure!(
            !instruction.is_invalid(),
            "Invalid instruction at RVA {:#x}",
            instruction.ip()
        );
        let at = (instruction.ip() - rva) as usize;
        starts.insert(instruction.ip());
        result.instructions += 1;
        let offsets = decoder.get_constant_offsets(&instruction);
        let mut reference = None;
        if instruction.is_ip_rel_memory_operand() {
            ensure!(
                offsets.displacement_size() == 4,
                "Unsupported IP-relative operand"
            );
            reference = Some(Reference {
                instruction: at,
                operand: at + offsets.displacement_offset(),
                size: 4,
                kind: ReferenceKind::Memory,
                target: instruction.ip_rel_memory_address(),
                internal: false,
                width: instruction.memory_size().size(),
            });
        }
        if matches!(
            instruction.op0_kind(),
            OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64
        ) {
            ensure!(reference.is_none(), "Multiple address operands");
            ensure!(
                matches!(offsets.immediate_size(), 1 | 4),
                "Unsupported branch operand"
            );
            reference = Some(Reference {
                instruction: at,
                operand: at + offsets.immediate_offset(),
                size: offsets.immediate_size(),
                kind: ReferenceKind::Branch,
                target: instruction.near_branch_target(),
                internal: false,
                width: 0,
            });
        }
        if matches!(
            instruction.flow_control(),
            FlowControl::IndirectCall | FlowControl::IndirectBranch
        ) {
            result.indirect_transfers.push(at);
        }
        if let Some(mut reference) = reference {
            reference.internal = (rva..end).contains(&reference.target);
            // Internal branch displacements encode control-flow topology and
            // must not be discarded. External edges are checked separately.
            if !reference.internal || reference.kind == ReferenceKind::Memory {
                for i in reference.operand..reference.operand + reference.size {
                    ensure!(result.fixed[i], "Overlapping address operands");
                    result.fixed[i] = false;
                    result.bytes[i] = 0;
                }
            }
            result.references.push(reference);
        }
    }
    for reference in &result.references {
        if reference.internal && reference.kind == ReferenceKind::Branch {
            ensure!(
                starts.contains(&reference.target),
                "Branch enters an instruction body"
            );
        }
    }
    Ok(result)
}

/// A shape equality is discovery evidence only. External edges and indirect
/// transfers need their own contracts before native calls can be authorized.
pub fn same_shape(reference: &Shape, candidate: &Shape) -> bool {
    reference.bytes == candidate.bytes
        && reference.fixed == candidate.fixed
        && reference.indirect_transfers == candidate.indirect_transfers
        && reference
            .references
            .iter()
            .map(|r| {
                (
                    &r.kind,
                    r.instruction,
                    r.operand,
                    r.size,
                    r.internal,
                    r.width,
                )
            })
            .eq(candidate.references.iter().map(|r| {
                (
                    &r.kind,
                    r.instruction,
                    r.operand,
                    r.size,
                    r.internal,
                    r.width,
                )
            }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relinked_calls_and_rip_data_keep_their_semantic_edges() {
        // mov rax,[rcx+0x18]; call rel32; mov rcx,[rip+disp32]; ret
        let original = [
            0x48, 0x8b, 0x41, 0x18, 0xe8, 0xf7, 0x0f, 0, 0, 0x48, 0x8b, 0x0d, 0xf0, 0x1f, 0, 0,
            0xc3,
        ];
        let mut moved = original;
        moved[5..9].copy_from_slice(&0x2ff7i32.to_le_bytes());
        moved[12..16].copy_from_slice(&0x3ff0i32.to_le_bytes());
        let a = decode(&original, 0x1000).unwrap();
        let b = decode(&moved, 0x5000).unwrap();
        assert!(same_shape(&a, &b));
        assert_eq!(a.references[0].target, 0x2000);
        assert_eq!(b.references[0].target, 0x8000);
        assert_eq!(a.references[1].target, 0x3000);
        assert_eq!(b.references[1].target, 0x9000);
        moved[3] = 0x20; // Changed private field offset is never normalized.
        assert!(!same_shape(&a, &decode(&moved, 0x5000).unwrap()));
    }
    #[test]
    fn tags_sizes_and_internal_control_flow_are_not_masked() {
        let bytes = [
            0x48, 0x83, 0xec, 0x38, 0x80, 0x39, 0xff, 0x75, 0x01, 0x90, 0xc3,
        ];
        let a = decode(&bytes, 0x1000).unwrap();
        assert!(same_shape(&a, &decode(&bytes, 0x9000).unwrap()));
        for (at, value) in [(3, 0x40), (6, 0xfe), (8, 0)] {
            let mut changed = bytes;
            changed[at] = value;
            assert!(!same_shape(&a, &decode(&changed, 0x1000).unwrap()));
        }
    }
    #[test]
    fn ambiguous_or_incomplete_decoding_is_rejected() {
        assert!(decode(&[0x48, 0x8b], 0x1000).is_err());
        assert!(decode(&[0xeb, 0x01, 0x48, 0x89, 0xc0, 0xc3], 0x1000).is_err());
        let shape = decode(&[0xff, 0xd0, 0xc3], 0x1000).unwrap();
        assert_eq!(shape.indirect_transfers, vec![0]);
    }
}
