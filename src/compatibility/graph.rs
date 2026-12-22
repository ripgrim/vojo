//! Direct dependencies are followed through decoded edges, not guessed by
//! matching common helper prologues. Unclassified indirect calls stay explicit.
use super::{Binding, Image, Pe, candidates, family, imports, instructions};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};

#[derive(Serialize, Deserialize)]
struct Node {
    body: String,
    unwind: bool,
    entry_offset: u32,
    import: Option<String>,
    memory: BTreeMap<usize, MemoryContract>,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
enum MemoryContract {
    Import(String),
    Bytes(String),
}
fn body_at<'a>(
    pe: &Pe<'a>,
    ranges: &BTreeMap<u32, u32>,
    rva: u32,
) -> Result<(&'a [u8], bool, u32)> {
    let start = ranges
        .range(..=rva)
        .next_back()
        .filter(|(_, end)| rva < **end)
        .map_or(rva, |(start, _)| *start);
    let (body, unwind) = family::function_body(pe, ranges, start)?;
    // A direct edge into a shared function tail must preserve its exact
    // instruction offset, while the entire containing function is checked.
    let mut decoder =
        iced_x86::Decoder::with_ip(64, body, start as u64, iced_x86::DecoderOptions::NONE);
    let mut boundary = false;
    while decoder.can_decode() {
        let i = decoder.decode();
        ensure!(!i.is_invalid(), "Invalid dependency instruction");
        boundary |= i.ip() == rva as u64;
    }
    ensure!(boundary, "Dependency enters an instruction body");
    Ok((body, unwind, start))
}
#[derive(Serialize, Deserialize)]
struct Graph {
    schema: u32,
    nodes: BTreeMap<u32, Node>,
}
pub(super) struct Coverage {
    pub bindings: BTreeMap<String, Binding>,
    pub report: Value,
}

fn validate(pe: &Pe<'_>, graph: &Graph, roots: Vec<(u32, u32)>) -> Result<Coverage> {
    ensure!(
        graph.schema == 2 && !graph.nodes.is_empty(),
        "Dependency graph is missing"
    );
    let ranges = pe.ranges()?;
    let iat = imports::read(pe)?;
    let mut pending: VecDeque<_> = roots.into();
    let mut visited = BTreeMap::new();
    let mut bindings = BTreeMap::new();
    let mut unclassified = Vec::new();
    let mut imported = 0;
    let mut data_edges = 0;
    let mut checked_constants = 0;
    let mut checked_imports = 0;
    while let Some((reference_rva, rva)) = pending.pop_front() {
        if let Some(prior) = visited.insert(reference_rva, rva) {
            ensure!(
                prior == rva,
                "Inconsistent dependency identity at {reference_rva:x}"
            );
            continue;
        }
        ensure!(visited.len() <= 20000, "Dependency graph exceeds bound");
        let node = graph
            .nodes
            .get(&reference_rva)
            .with_context(|| format!("Unmodeled direct dependency {reference_rva:x}"))?;
        let original = candidates::unhex(&node.body)?;
        let (body, unwind, start) = body_at(pe, &ranges, rva)
            .with_context(|| format!("Cannot bound dependency {reference_rva:x} at {rva:x}"))?;
        ensure!(
            node.unwind == unwind && rva - start == node.entry_offset,
            "Dependency unwind contract changed at {rva:x}"
        );
        let reference = instructions::decode(
            &original,
            reference_rva
                .checked_sub(node.entry_offset)
                .context("Invalid reference entry")? as u64,
        )?;
        let actual = instructions::decode(body, start as u64)?;
        ensure!(
            instructions::same_shape(&reference, &actual),
            "Dependency body changed: {reference_rva:x} -> {rva:x}"
        );
        for (before, after) in reference
            .references
            .iter()
            .zip(&actual.references)
            .filter(|(r, _)| r.kind == instructions::ReferenceKind::Memory)
        {
            let target = u32::try_from(after.target)?;
            ensure!(
                pe.sections
                    .iter()
                    .any(|s| target >= s.rva && target < s.end()),
                "Dependency data target outside image"
            );
            match node.memory.get(&before.instruction) {
                Some(MemoryContract::Import(symbol)) => {
                    ensure!(
                        iat.get(&target) == Some(symbol),
                        "Dependency pointer import changed: {symbol}"
                    );
                    checked_imports += 1;
                }
                Some(MemoryContract::Bytes(hex)) => {
                    let data = candidates::unhex(hex)?;
                    ensure!(
                        pe.sections.iter().any(|s| s.flags & 0xa0000000 == 0
                            && target >= s.rva
                            && target as u64 + data.len() as u64 <= s.end() as u64)
                            && pe.rva_bytes(target, data.len())? == data,
                        "Dependency constant changed at {reference_rva:x}+{:x}",
                        before.instruction
                    );
                    bindings.insert(
                        format!("constant/{reference_rva:x}/{}", before.instruction),
                        Binding {
                            rva: target,
                            pattern: data,
                            relocations: Vec::new(),
                            executable: false,
                        },
                    );
                    checked_constants += 1;
                }
                None => data_edges += 1,
            }
        }
        if let Some(expected) = &node.import {
            ensure!(
                imports::thunk(pe, &iat, rva)?.as_ref() == Some(expected),
                "Dependency import changed: {expected}"
            );
            imported += 1;
        } else {
            for (before, after) in reference.references.iter().zip(&actual.references) {
                if before.internal {
                    continue;
                }
                if before.kind == instructions::ReferenceKind::Branch {
                    pending
                        .push_back((u32::try_from(before.target)?, u32::try_from(after.target)?));
                }
            }
            for offset in &actual.indirect_transfers {
                if matches!(node.memory.get(offset), Some(MemoryContract::Import(_))) {
                    continue;
                }
                // Imported pointer calls can be resolved without treating the
                // current IAT address as stable across builds.
                let symbol = actual
                    .references
                    .iter()
                    .find(|e| e.instruction == *offset)
                    .and_then(|e| u32::try_from(e.target).ok())
                    .and_then(|r| iat.get(&r));
                unclassified.push(json!({"reference_function":format!("0x{reference_rva:x}"),
                    "candidate_function":format!("0x{rva:x}"),"instruction":offset,"import_candidate":symbol}));
            }
        }
        let relocations = pe
            .relocations
            .iter()
            .copied()
            .filter(|p| *p >= start && (*p as u64) < start as u64 + body.len() as u64)
            .map(|p| {
                let offset = (p - start) as usize;
                let value = super::u64_at(body, offset)?;
                Ok(super::Relocation {
                    offset,
                    target_rva: value
                        .checked_sub(pe.base)
                        .context("Dependency relocation outside image")?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        bindings.insert(
            format!("dependency/{reference_rva:x}"),
            Binding {
                rva: start,
                pattern: body.to_vec(),
                relocations,
                executable: true,
            },
        );
    }
    Ok(Coverage {
        report: json!({"direct_code_contract_passed":true,"functions":visited.len(),"import_thunks":imported,
        "checked_pointer_imports":checked_imports,"checked_constants":checked_constants,
        "unclassified_indirect_transfers":unclassified,"data_edges_requiring_contracts":data_edges,
        "authorizes_attachment":false,"scope":"direct_code_and_selected_constants"}),
        bindings,
    })
}

pub(super) fn check(
    bytes: &[u8],
    bindings: &BTreeMap<String, Binding>,
    descriptors: Option<&Value>,
    registry: Option<&Value>,
) -> Result<Coverage> {
    let pe = Pe::parse(bytes)?;
    let rules: candidates::Rules =
        serde_json::from_str(include_str!("../../compatibility/instruction-rules.json"))?;
    let graph: Graph =
        serde_json::from_str(include_str!("../../compatibility/dependency-graph.json"))?;
    // Frame entrypoints establish hook/context layouts. Vojo doesn't invoke
    // their UI rendering dependencies, which already run without the bridge.
    let mut roots = rules
        .functions
        .iter()
        .filter(|r| !matches!(r.name.as_str(), "editor_frame" | "output_frame"))
        .map(|r| {
            Ok((
                r.rva,
                bindings
                    .get(&r.name)
                    .context("Missing dependency root")?
                    .rva,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    if let Some(actual) = descriptors {
        let reference: Value =
            serde_json::from_str(include_str!("../../compatibility/reflection-family.json"))?;
        let old = family::targets(&reference["descriptors"])?;
        let new = family::targets(actual)?;
        ensure!(old.keys().eq(new.keys()), "Dependency callback set differs");
        roots.extend(old.iter().map(|(name, rva)| (*rva, new[name])));
    }
    if let Some(actual) = registry {
        let reference: Value =
            serde_json::from_str(include_str!("../../compatibility/reflection-family.json"))?;
        let old = family::targets(&reference["registry"]["classes"])?;
        let new = family::targets(&actual["classes"])?;
        ensure!(
            old.keys().eq(new.keys()),
            "Registry dependency callback set differs"
        );
        roots.extend(old.iter().map(|(name, rva)| (*rva, new[name])));
    }
    validate(&pe, &graph, roots)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(start: u32) -> Vec<u8> {
        let (mut bytes, _) = super::super::tests::fixture();
        let at = 0x200 + (start - 0x1000) as usize;
        bytes[at..at + 6].copy_from_slice(&[0xe8, 0x3b, 0, 0, 0, 0xc3]);
        bytes[at + 64..at + 70].copy_from_slice(&[0xb8, 7, 0, 0, 0, 0xc3]);
        bytes[0x98 + 112 + 3 * 8..0x98 + 116 + 3 * 8].copy_from_slice(&0x2000u32.to_le_bytes());
        bytes[0x98 + 116 + 3 * 8..0x98 + 120 + 3 * 8].copy_from_slice(&24u32.to_le_bytes());
        for (i, rva) in [start, start + 64].into_iter().enumerate() {
            let at = 0x400 + i * 12;
            bytes[at..at + 4].copy_from_slice(&rva.to_le_bytes());
            bytes[at + 4..at + 8].copy_from_slice(&(rva + 6).to_le_bytes());
        }
        bytes
    }
    #[test]
    fn follows_relinked_edges_and_rejects_changed_callees() {
        let bytes = fixture(0x1000);
        let pe = Pe::parse(&bytes).unwrap();
        let graph = generate(&pe, vec![0x1000]).unwrap();
        let mut moved = fixture(0x1100);
        let result = validate(&Pe::parse(&moved).unwrap(), &graph, vec![(0x1000, 0x1100)]).unwrap();
        assert_eq!(result.bindings["dependency/1040"].rva, 0x1140);
        assert_eq!(result.report["authorizes_attachment"], false); // code alone never approves an ABI
        moved[0x341] = 8;
        assert!(validate(&Pe::parse(&moved).unwrap(), &graph, vec![(0x1000, 0x1100)]).is_err());
        moved[0x341] = 7;
        moved[0x301] = 0x3c; // redirect to the middle of the otherwise unchanged helper
        assert!(validate(&Pe::parse(&moved).unwrap(), &graph, vec![(0x1000, 0x1100)]).is_err());
    }
    fn generate(pe: &Pe<'_>, roots: Vec<u32>) -> Result<Graph> {
        let ranges = pe.ranges()?;
        let iat = imports::read(pe)?;
        let mut graph = Graph {
            schema: 2,
            nodes: BTreeMap::new(),
        };
        let mut pending: VecDeque<_> = roots.into();
        while let Some(rva) = pending.pop_front() {
            if graph.nodes.contains_key(&rva) {
                continue;
            }
            ensure!(graph.nodes.len() < 20000, "Reference graph exceeds bound");
            let (body, unwind, start) = body_at(pe, &ranges, rva)
                .with_context(|| format!("Cannot bound reference dependency {rva:x}"))?;
            let symbol = imports::thunk(pe, &iat, rva)?;
            let shape = instructions::decode(body, start as u64)?;
            let mut memory = BTreeMap::new();
            for edge in shape
                .references
                .iter()
                .filter(|e| e.kind == instructions::ReferenceKind::Memory)
            {
                let target = u32::try_from(edge.target)?;
                if let Some(symbol) = iat.get(&target) {
                    memory.insert(edge.instruction, MemoryContract::Import(symbol.clone()));
                } else if edge.width > 0
                    && pe.sections.iter().any(|s| {
                        s.flags & 0xa0000000 == 0
                            && target >= s.rva
                            && target as u64 + edge.width as u64 <= s.end() as u64
                    })
                    && !pe.relocations.iter().any(|p| {
                        (*p as u64) < target as u64 + edge.width as u64
                            && *p as u64 + 8 > target as u64
                    })
                {
                    let data = pe.rva_bytes(target, edge.width)?;
                    memory.insert(
                        edge.instruction,
                        MemoryContract::Bytes(data.iter().map(|b| format!("{b:02x}")).collect()),
                    );
                }
            }
            if symbol.is_none() {
                for edge in shape.references {
                    if edge.kind == instructions::ReferenceKind::Branch && !edge.internal {
                        pending.push_back(u32::try_from(edge.target)?);
                    }
                }
            }
            graph.nodes.insert(
                rva,
                Node {
                    body: body.iter().map(|b| format!("{b:02x}")).collect(),
                    unwind,
                    entry_offset: rva - start,
                    import: symbol,
                    memory,
                },
            );
        }
        Ok(graph)
    }
    #[test]
    #[ignore = "requires the reference Studio executable and explicit output path"]
    fn generate_dependency_graph() {
        let profile: super::super::Profile =
            serde_json::from_str(include_str!("../../compatibility/vortex-0.11.1.json")).unwrap();
        let bytes = std::fs::read(std::env::var_os("VOJO_PROOF_STUDIO").unwrap()).unwrap();
        assert_eq!(crate::native::hash(&bytes), profile.reference_sha256);
        let pe = Pe::parse(&bytes).unwrap();
        let rules: candidates::Rules =
            serde_json::from_str(include_str!("../../compatibility/instruction-rules.json"))
                .unwrap();
        let reference: Value =
            serde_json::from_str(include_str!("../../compatibility/reflection-family.json"))
                .unwrap();
        let mut roots: Vec<_> = rules
            .functions
            .iter()
            .filter(|r| !matches!(r.name.as_str(), "editor_frame" | "output_frame"))
            .map(|r| r.rva)
            .collect();
        roots.extend(
            family::targets(&reference["descriptors"])
                .unwrap()
                .values()
                .copied(),
        );
        if !reference["registry"].is_null() {
            roots.extend(
                family::targets(&reference["registry"]["classes"])
                    .unwrap()
                    .values()
                    .copied(),
            );
        }
        let graph = generate(&pe, roots.clone()).unwrap();
        let proof = validate(&pe, &graph, roots.iter().map(|r| (*r, *r)).collect()).unwrap();
        eprintln!(
            "Dependency graph: {} functions, {} unresolved indirect sites",
            graph.nodes.len(),
            proof.report["unclassified_indirect_transfers"]
                .as_array()
                .unwrap()
                .len()
        );
        std::fs::write(
            std::env::var_os("VOJO_GRAPH_OUTPUT").unwrap(),
            serde_json::to_string(&graph).unwrap() + "\n",
        )
        .unwrap();
    }
}
