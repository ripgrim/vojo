//! Full-function discovery, deliberately separate from permission to attach.
use super::{Pe, instructions, slice, u32_at};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize)]
pub(super) struct Rule {
    pub name: String,
    pub rva: u32,
    pub body: String,
    pub unwind: bool,
    #[serde(default)]
    pub caller: Option<Caller>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Caller {
    pub rva: u32,
    pub body: String,
    pub call_offset: usize,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Rules {
    pub schema: u32,
    pub reference: String,
    pub functions: Vec<Rule>,
}

fn mapped_edges(pe: &Pe<'_>, shape: &instructions::Shape) -> bool {
    shape.references.iter().all(|r| {
        u32::try_from(r.target).ok().is_some_and(|t| {
            pe.sections.iter().any(|s| {
                t >= s.rva
                    && t < s.end()
                    && (r.kind != instructions::ReferenceKind::Branch || s.flags & 0x20000000 != 0)
            })
        })
    })
}

pub(super) fn ranges(pe: &Pe<'_>) -> Result<BTreeMap<u32, u32>> {
    let (start, size) = pe.directories[3];
    ensure!(
        size > 0 && size % 12 == 0,
        "Missing or invalid x64 exception directory"
    );
    let table = pe.rva_bytes(start, size as usize)?;
    let mut result = BTreeMap::new();
    let mut previous_end = 0;
    for entry in table.as_chunks::<12>().0 {
        let begin = u32_at(entry, 0)?;
        let end = u32_at(entry, 4)?;
        ensure!(
            begin >= previous_end && begin < end,
            "Overlapping or unsorted function ranges"
        );
        ensure!(
            pe.sections
                .iter()
                .any(|s| s.flags & 0x20000000 != 0 && begin >= s.rva && end <= s.end()),
            "Function outside executable section"
        );
        pe.rva_bytes(begin, (end - begin) as usize)?;
        previous_end = end;
        result.insert(begin, end);
    }
    Ok(result)
}

pub(super) fn unhex(text: &str) -> Result<Vec<u8>> {
    ensure!(
        text.len().is_multiple_of(2) && text.len() <= 2 * 1024 * 1024,
        "Invalid function contract"
    );
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| Ok(u8::from_str_radix(std::str::from_utf8(p)?, 16)?))
        .collect()
}

fn match_function(
    pe: &Pe<'_>,
    functions: &BTreeMap<u32, u32>,
    rule: &Rule,
    limit: usize,
) -> Result<Vec<serde_json::Value>> {
    let body = unhex(&rule.body)?;
    let reference = instructions::decode(&body, rule.rva as u64)?;
    // Use the longest run of invariant bytes, then verify the entire body.
    let mut longest = (0, 0);
    let mut from = 0;
    for i in 0..=reference.fixed.len() {
        if i == reference.fixed.len() || !reference.fixed[i] {
            if i - from > longest.1 {
                longest = (from, i - from);
            }
            from = i + 1;
        }
    }
    ensure!(
        longest.1 >= 4,
        "{}: no sufficiently selective instruction anchor",
        rule.name
    );
    let anchor = slice(&body, longest.0, longest.1)?;
    let finder = memchr::memmem::Finder::new(anchor);
    let mut matches = Vec::new();
    for section in pe.sections.iter().filter(|s| s.flags & 0x20000000 != 0) {
        let code = pe.rva_bytes(section.rva, section.size.min(section.raw_size) as usize)?;
        let mut cursor = 0;
        while let Some(index) = finder.find(&code[cursor..]) {
            let index = cursor + index;
            cursor = index + 1;
            let Some(at) = index.checked_sub(longest.0) else {
                continue;
            };
            let Some(bytes) = code.get(at..at + body.len()) else {
                continue;
            };
            if !bytes
                .iter()
                .zip(&reference.bytes)
                .zip(&reference.fixed)
                .all(|((a, b), fixed)| !fixed || a == b)
            {
                continue;
            }
            let rva = section.rva + at as u32;
            if rule.unwind && functions.get(&rva).copied() != rva.checked_add(body.len() as u32) {
                continue;
            }
            let Ok(candidate) = instructions::decode(bytes, rva as u64) else {
                continue;
            };
            if !instructions::same_shape(&reference, &candidate) {
                continue;
            }
            // A mask is never enough: every resolved edge must at least be
            // mapped. Semantic dependency checks remain a separate gate.
            if !mapped_edges(pe, &candidate) {
                continue;
            }
            matches.push(serde_json::json!({
                    "rva":format!("0x{rva:x}"), "bytes":body.len(),
                    "instructions":candidate.instructions,
                    "external_edges":candidate.references.iter().filter(|r| !r.internal).collect::<Vec<_>>(),
                    "indirect_transfers":candidate.indirect_transfers,
                }));
            // Reject ambiguity; do not pick the first matching address.
            if matches.len() >= limit {
                break;
            }
        }
        if matches.len() >= limit {
            break;
        }
    }
    Ok(matches)
}

pub(super) fn scan(pe: &Pe<'_>, rules: &Rules) -> Result<serde_json::Value> {
    ensure!(
        rules.schema == 1 && !rules.functions.is_empty(),
        "Unsupported discovery rules"
    );
    let functions = ranges(pe)?;
    let mut results = Vec::new();
    for rule in &rules.functions {
        let mut matches = if rule.caller.is_some() {
            Vec::new()
        } else {
            match_function(pe, &functions, rule, 2)?
        };
        if let Some(caller) = &rule.caller {
            let context = Rule {
                name: format!("{} caller", rule.name),
                rva: caller.rva,
                body: caller.body.clone(),
                unwind: true,
                caller: None,
            };
            let contexts = match_function(pe, &functions, &context, 2)?;
            if contexts.len() == 1 {
                let edge = contexts[0]["external_edges"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| r["instruction"] == caller.call_offset && r["kind"] == "branch");
                if let Some(rva) = edge
                    .and_then(|r| r["target"].as_u64())
                    .and_then(|r| u32::try_from(r).ok())
                {
                    let body = unhex(&rule.body)?;
                    if (!rule.unwind
                        || functions.get(&rva).copied() == rva.checked_add(body.len() as u32))
                        && let Ok(bytes) = pe.rva_bytes(rva, body.len())
                        && let Ok(candidate) = instructions::decode(bytes, rva as u64)
                        && mapped_edges(pe, &candidate)
                        && instructions::same_shape(
                            &instructions::decode(&body, rule.rva as u64)?,
                            &candidate,
                        )
                    {
                        matches.push(serde_json::json!({"rva":format!("0x{rva:x}"),"bytes":body.len(),"instructions":candidate.instructions,
                            "external_edges":candidate.references.iter().filter(|r|!r.internal).collect::<Vec<_>>(),"indirect_transfers":candidate.indirect_transfers}));
                    }
                }
            } else {
                matches.clear();
            }
        }
        results.push(
            serde_json::json!({"name":rule.name,"unique":matches.len()==1,"matches":matches}),
        );
    }
    Ok(
        serde_json::json!({"verified":false,"stage":"instruction_discovery","functions":results,
        "required_checks":["dependency and indirect-call contracts","data layout contracts","isolated behavioral probes","independent save and reopen oracle"]}),
    )
}

pub fn inspect(path: &std::path::Path) -> Result<serde_json::Value> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    ensure!(
        file.metadata()?.len() <= super::LIMIT as u64,
        "Executable exceeds size limit"
    );
    let mut bytes = Vec::new();
    file.take(super::LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    let pe = Pe::parse(&bytes)?;
    let rules: Rules =
        serde_json::from_str(include_str!("../../compatibility/instruction-rules.json"))?;
    scan(&pe, &rules).context("Instruction discovery failed; attachment remains prohibited")
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Maintainer-only generation from the previously validated reference.
    /// Never creates an attachment permission or a behavioral receipt.
    #[test]
    #[ignore = "requires the reference Studio executable and explicit output path"]
    fn generate_instruction_rules() {
        let bytes = std::fs::read(std::env::var_os("VOJO_PROOF_STUDIO").unwrap()).unwrap();
        assert_eq!(
            crate::native::hash(&bytes),
            "97a74f11ed89bdbd3c0294eeef739f0e204265b42b2433c0e15090fe59d5620e"
        );
        let profile: super::super::Profile =
            serde_json::from_str(include_str!("../../compatibility/vortex-0.10.1.json")).unwrap();
        let pe = Pe::parse(&bytes).unwrap();
        let bindings = super::super::discover(&pe, &profile).unwrap();
        let ranges = ranges(&pe).unwrap();
        let mut rules = Rules {
            schema: 1,
            reference: crate::native::hash(&bytes),
            functions: Vec::new(),
        };
        for (name, binding) in bindings.into_iter().filter(|(_, b)| b.executable) {
            // drop_property is a 23-byte leaf with two terminal tail jumps and
            // no unwind metadata. Do not include its following alignment/NOPs.
            let end = ranges.get(&binding.rva).copied().unwrap_or_else(|| {
                assert_eq!(name, "drop_property");
                binding.rva + 23
            });
            let body = pe
                .rva_bytes(binding.rva, (end - binding.rva) as usize)
                .unwrap();
            instructions::decode(body, binding.rva as u64).unwrap();
            rules.functions.push(Rule {
                name,
                rva: binding.rva,
                body: body.iter().map(|b| format!("{b:02x}")).collect(),
                unwind: ranges.contains_key(&binding.rva),
                caller: None,
            });
        }
        for (name, rva) in [
            ("abi_value_clone", 0x1947c0),
            ("abi_value_drop", 0x3881b0),
            ("abi_saved_value", 0x17cc80),
            ("abi_resolve_inner", 0x66e1430),
            ("abi_rc_drop_body", 0x66dda50),
            ("abi_rc_release", 0x66e6860),
            ("abi_source_set", 0x383230),
            ("abi_source_dispatch", 0x71a6880),
            ("abi_source_write", 0x7159d90),
            ("abi_source_read", 0x715a700),
            ("abi_tree_walk", 0x6f006e0),
            ("abi_tree_row", 0x351050),
            ("abi_tree_name", 0x315500),
            ("abi_create_inner", 0x5fb8620),
            ("abi_class_lookup", 0x6ed73f0),
            ("abi_construct", 0x6efff20),
            ("abi_construct_context", 0x69f0770),
            ("abi_construct_dispatch", 0x5fb8490),
            ("abi_factory_dispatch", 0x5fb7e90),
            ("abi_property_set", 0x6edbac0),
            ("abi_parent_wrapper", 0x275710),
            ("abi_parent", 0x6ef69c0),
            ("abi_getter_dispatch", 0x6eec240),
            ("abi_setter_dispatch", 0x6eec6d0),
            ("abi_output_reserve", 0x2bfe30),
            ("abi_output_evict", 0x2b3560),
            ("abi_output_grow", 0x39be10),
        ] {
            let end = ranges
                .get(&rva)
                .unwrap_or_else(|| panic!("Missing unwind range for {name}"));
            let body = pe.rva_bytes(rva, (end - rva) as usize).unwrap();
            instructions::decode(body, rva as u64).unwrap();
            rules.functions.push(Rule {
                name: name.into(),
                rva,
                body: body.iter().map(|b| format!("{b:02x}")).collect(),
                unwind: true,
                caller: None,
            });
        }
        // A generic drop/resolve wrapper can have several identical bodies.
        // Select it through a decoded call in a unique complete caller, never
        // the first byte match or the old address.
        let targets: std::collections::BTreeSet<_> =
            rules.functions.iter().map(|r| r.rva).collect();
        let mut callers: BTreeMap<u32, Vec<(u32, usize)>> = BTreeMap::new();
        for section in pe.sections.iter().filter(|s| s.flags & 0x20000000 != 0) {
            let code = pe
                .rva_bytes(section.rva, section.size.min(section.raw_size) as usize)
                .unwrap();
            for (at, bytes) in code.windows(5).enumerate() {
                if !matches!(bytes[0], 0xe8 | 0xe9) {
                    continue;
                }
                let ip = section.rva as i64 + at as i64;
                let target = ip + 5 + i32::from_le_bytes(bytes[1..5].try_into().unwrap()) as i64;
                let Ok(target) = u32::try_from(target) else {
                    continue;
                };
                if !targets.contains(&target) {
                    continue;
                }
                let Some((&start, &end)) = ranges.range(..=ip as u32).next_back() else {
                    continue;
                };
                if ip as u32 >= end || start == target || !(100..=65536).contains(&(end - start)) {
                    continue;
                }
                callers
                    .entry(target)
                    .or_default()
                    .push((start, ip as usize - start as usize));
            }
        }
        for rule in &mut rules.functions {
            if match_function(&pe, &ranges, rule, 2).unwrap().len() == 1 {
                continue;
            }
            let mut choices = callers.remove(&rule.rva).unwrap_or_default();
            choices.sort_by_key(|(rva, _)| (!targets.contains(rva), ranges[rva] - rva));
            for (start, offset) in choices {
                let body = pe
                    .rva_bytes(start, (ranges[&start] - start) as usize)
                    .unwrap();
                let Ok(shape) = instructions::decode(body, start as u64) else {
                    continue;
                };
                if !shape.references.iter().any(|r| {
                    r.instruction == offset
                        && r.kind == instructions::ReferenceKind::Branch
                        && r.target == rule.rva as u64
                }) {
                    continue;
                }
                let context = Rule {
                    name: rule.name.clone(),
                    rva: start,
                    body: body.iter().map(|b| format!("{b:02x}")).collect(),
                    unwind: true,
                    caller: None,
                };
                if match_function(&pe, &ranges, &context, 2).unwrap().len() != 1 {
                    continue;
                }
                rule.caller = Some(Caller {
                    rva: start,
                    body: context.body,
                    call_offset: offset,
                });
                break;
            }
            assert!(rule.caller.is_some(), "No unique caller for {}", rule.name);
        }
        let check = scan(&pe, &rules).unwrap();
        assert!(
            check["functions"]
                .as_array()
                .unwrap()
                .iter()
                .all(|f| f["unique"] == true)
        );
        let output = std::env::var_os("VOJO_RULES_OUTPUT").expect("Set VOJO_RULES_OUTPUT");
        std::fs::write(output, serde_json::to_string_pretty(&rules).unwrap() + "\n").unwrap();
    }
}
