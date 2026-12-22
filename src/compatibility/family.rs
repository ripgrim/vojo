//! Reflected callback contracts captured from the disposable reference project.
//! These checks complement discovery; they never turn a partial probe into an
//! attachment permission.
use super::{Binding, Image, Pe, candidates, imports, instructions};
use anyhow::{Context, Result, bail, ensure};
use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, OpKind, Register};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize)]
struct Function {
    body: String,
    unwind: bool,
    literals: Vec<Literal>,
}
#[derive(Serialize, Deserialize)]
struct Literal {
    instruction: usize,
    bytes: String,
}
#[derive(Serialize, Deserialize)]
struct Family {
    schema: u32,
    descriptors: Value,
    functions: BTreeMap<u32, Function>,
    #[serde(default)]
    tables: Vec<JumpTable>,
    #[serde(default)]
    imports: BTreeMap<u32, String>,
    #[serde(default)]
    registry: Value,
}
#[derive(Serialize, Deserialize)]
struct JumpTable {
    owner: String,
    instruction: usize,
    offsets: Vec<i64>,
}

pub(super) fn registry_location(bytes: &[u8], bindings: &BTreeMap<String, Binding>) -> Result<u32> {
    let binding = bindings
        .get("abi_class_lookup")
        .context("Class registry lookup is not guarded")?;
    let pe = Pe::parse(bytes)?;
    let shape = instructions::decode(
        pe.rva_bytes(binding.rva, binding.pattern.len())?,
        binding.rva as u64,
    )?;
    let target = |instruction| -> Result<u32> {
        u32::try_from(
            shape
                .references
                .iter()
                .find(|r| {
                    r.instruction == instruction && r.kind == instructions::ReferenceKind::Memory
                })
                .context("Registry lookup reference changed")?
                .target,
        )
        .context("Registry locator exceeds image")
    };
    let root = target(0x40)?;
    ensure!(
        root == target(0x4e)? && root.checked_add(0x30) == Some(target(0x32)?),
        "Registry root/state relationship changed"
    );
    pe.rva_bytes(root, 52)?;
    Ok(root)
}

pub(super) fn preflight(bytes: &[u8]) -> Result<BTreeMap<String, Binding>> {
    let pe = Pe::parse(bytes)?;
    let rules: candidates::Rules =
        serde_json::from_str(include_str!("../../compatibility/instruction-rules.json"))?;
    let report = candidates::scan(&pe, &rules)?;
    let mut bindings = BTreeMap::new();
    let mut shapes = BTreeMap::new();
    for item in report["functions"]
        .as_array()
        .context("Missing function discovery")?
    {
        let name = item["name"].as_str().context("Missing function name")?;
        ensure!(
            item["unique"] == true,
            "{name}: native function or caller contract is missing/ambiguous"
        );
        let rva = u32::from_str_radix(
            item["matches"][0]["rva"]
                .as_str()
                .context("Missing function address")?
                .trim_start_matches("0x"),
            16,
        )?;
        let length = item["matches"][0]["bytes"]
            .as_u64()
            .context("Missing function length")? as usize;
        let body = pe.rva_bytes(rva, length)?;
        shapes.insert(name.to_owned(), instructions::decode(body, rva as u64)?);
        bindings.insert(
            name.to_owned(),
            Binding {
                rva,
                pattern: body.to_vec(),
                relocations: Vec::new(),
                executable: true,
            },
        );
    }
    // The Windows compiler inlined these dispatch paths. Each guard
    // covers its complete owner, including all direct dependency edges.
    for (block, owner) in [
        ("abi_value_clone", "abi_saved_value"),
        ("abi_construct_dispatch", "abi_construct_context"),
    ] {
        let guard = bindings.get(owner).context("Missing inline owner")?.clone();
        bindings.insert(block.into(), guard);
    }
    let identities: BTreeMap<_, _> = rules
        .functions
        .iter()
        .map(|r| (r.rva, r.name.as_str()))
        .collect();
    for rule in &rules.functions {
        let reference = instructions::decode(&candidates::unhex(&rule.body)?, rule.rva as u64)?;
        for edge in reference
            .references
            .iter()
            .filter(|e| e.kind == instructions::ReferenceKind::Branch && !e.internal)
        {
            if let Some(name) = identities.get(&(edge.target as u32)) {
                let actual = shapes[&rule.name]
                    .references
                    .iter()
                    .find(|e| e.instruction == edge.instruction)
                    .context("Native call edge disappeared")?;
                ensure!(
                    actual.target == bindings[*name].rva as u64,
                    "Native call relationship changed: {} -> {name}",
                    rule.name
                );
            }
        }
    }
    let family: Family =
        serde_json::from_str(include_str!("../../compatibility/reflection-family.json"))?;
    let actual_imports = imports::read(&pe)?;
    ensure!(!family.imports.is_empty(), "Import contracts are missing");
    for rule in &rules.functions {
        let reference = instructions::decode(&candidates::unhex(&rule.body)?, rule.rva as u64)?;
        check_imports(
            &pe,
            &actual_imports,
            &family.imports,
            &reference,
            &shapes[&rule.name],
        )
        .with_context(|| format!("Import relationship changed: {}", rule.name))?;
    }
    ensure!(
        family.tables.len() == 2
            && ["abi_saved_value", "abi_value_drop"]
                .iter()
                .all(|name| family
                    .tables
                    .iter()
                    .any(|table| table.owner == *name && table.offsets.len() == 16)),
        "Ownership jump-table contracts are missing"
    );
    for table in family.tables {
        let owner = bindings
            .get(&table.owner)
            .context("Jump-table owner missing")?;
        let (rva, pattern) = check_table(&pe, &shapes[&table.owner], owner.rva, &table)?;
        bindings.insert(
            format!("table/{}", table.owner),
            Binding {
                rva,
                pattern,
                relocations: Vec::new(),
                executable: false,
            },
        );
    }
    // Every such value is the same immutable empty HashSet32. Its identity is
    // irrelevant: the agent copies it into private memory and never mutates it.
    let mut empty = None;
    for rva in &pe.relocations {
        let Ok(data) = pe.rva_bytes(*rva, 32) else {
            continue;
        };
        if data[8..].iter().any(|b| *b != 0) {
            continue;
        }
        let pointer = u64::from_le_bytes(data[..8].try_into()?);
        let Some(target) = pointer
            .checked_sub(pe.base)
            .and_then(|r| u32::try_from(r).ok())
        else {
            continue;
        };
        if target % 16 != 0
            || !pe
                .rva_bytes(target, 16)
                .is_ok_and(|b| b.iter().all(|v| *v == 255))
        {
            continue;
        }
        if !pe.sections.iter().any(|s| {
            s.flags & 0xa0000000 == 0
                && *rva >= s.rva
                && *rva + 32 <= s.end()
                && target >= s.rva
                && target + 16 <= s.end()
        }) {
            continue;
        }
        empty = Some((*rva, target, data.to_vec()));
        break;
    }
    let (rva, target, pattern) = empty.context("No verified empty HashSet initializer")?;
    bindings.insert(
        "empty_collapsed_set".into(),
        Binding {
            rva,
            pattern,
            relocations: vec![super::Relocation {
                offset: 0,
                target_rva: target as u64,
            }],
            executable: false,
        },
    );
    bindings.insert(
        "data/empty_controls".into(),
        Binding {
            rva: target,
            pattern: vec![255; 16],
            relocations: Vec::new(),
            executable: false,
        },
    );
    Ok(bindings)
}

fn check_imports(
    pe: &Pe<'_>,
    actual_imports: &BTreeMap<u32, String>,
    expected_imports: &BTreeMap<u32, String>,
    reference: &instructions::Shape,
    actual: &instructions::Shape,
) -> Result<()> {
    ensure!(
        instructions::same_shape(reference, actual),
        "Instruction shape changed"
    );
    for (before, after) in reference.references.iter().zip(&actual.references) {
        if let Some(symbol) = expected_imports.get(&u32::try_from(before.target)?) {
            let target = u32::try_from(after.target)?;
            let resolved = if after.kind == instructions::ReferenceKind::Branch {
                imports::thunk(pe, actual_imports, target)?
            } else {
                actual_imports.get(&target).cloned()
            };
            ensure!(
                resolved.as_ref() == Some(symbol),
                "Expected import {symbol}"
            );
        }
    }
    Ok(())
}

pub(super) fn function_body<'a>(
    pe: &Pe<'a>,
    ranges: &BTreeMap<u32, u32>,
    rva: u32,
) -> Result<(&'a [u8], bool)> {
    if let Some(end) = ranges.get(&rva) {
        return Ok((pe.rva_bytes(rva, (end - rva) as usize)?, true));
    }
    ensure!(
        !ranges
            .range(..rva)
            .next_back()
            .is_some_and(|(_, end)| *end > rva),
        "Callback enters an unwind function body"
    );
    let section = pe
        .sections
        .iter()
        .find(|s| s.executable() && rva >= s.rva && rva < s.rva + s.size.min(s.raw_size))
        .context("Callback is not executable")?;
    let end = ranges
        .range(rva..)
        .next()
        .map(|(start, _)| *start)
        .unwrap_or(section.end())
        .min(rva.saturating_add(4096))
        .min(section.rva + section.size.min(section.raw_size));
    let bytes = pe.rva_bytes(rva, (end - rva) as usize)?;
    let mut decoder = Decoder::with_ip(64, bytes, rva as u64, DecoderOptions::NONE);
    let mut required_end = rva as u64;
    let mut decoded = Vec::new();
    while decoder.can_decode() {
        let i = decoder.decode();
        ensure!(!i.is_invalid(), "Invalid leaf callback instruction");
        if matches!(
            i.flow_control(),
            FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch
        ) {
            let target = i.near_branch_target();
            if target >= rva as u64 && target < end as u64 && !ranges.contains_key(&(target as u32))
            {
                required_end = required_end.max(target + 1);
            }
        }
        // A single memory-indirect tail transfer ends this linear range. Its
        // destination remains an explicit unresolved dependency in the graph.
        let indirect_tail = i.flow_control() == FlowControl::IndirectBranch
            && i.op0_kind() == OpKind::Memory
            && i.memory_index() == Register::None;
        decoded.push(i);
        if i.flow_control() == FlowControl::IndirectBranch && !indirect_tail {
            let targets = bounded_leaf_table(pe, &decoded, rva, end)?;
            required_end = required_end
                .max(targets.into_iter().max().context("Empty leaf jump table")? as u64 + 1);
        }
        let terminal = matches!(
            i.flow_control(),
            FlowControl::Return | FlowControl::Exception | FlowControl::UnconditionalBranch
        ) || indirect_tail;
        if terminal && i.next_ip() >= required_end {
            return Ok((&bytes[..decoder.position()], false));
        }
    }
    bail!("Cannot establish callback boundary")
}

fn bounded_leaf_table(
    pe: &Pe<'_>,
    instructions: &[Instruction],
    start: u32,
    end: u32,
) -> Result<Vec<u32>> {
    let sequence = instructions
        .get(
            instructions
                .len()
                .checked_sub(6)
                .context("Unbounded indirect leaf callback")?..,
        )
        .context("Missing leaf dispatch")?;
    let [cmp, branch, lea, load, add, jump] = sequence else {
        bail!("Unsupported leaf dispatch");
    };
    ensure!(
        cmp.mnemonic() == Mnemonic::Cmp
            && branch.mnemonic() == Mnemonic::Ja
            && lea.mnemonic() == Mnemonic::Lea
            && lea.is_ip_rel_memory_operand()
            && load.mnemonic() == Mnemonic::Movsxd
            && load.op1_kind() == OpKind::Memory
            && add.mnemonic() == Mnemonic::Add
            && jump.mnemonic() == Mnemonic::Jmp
            && jump.op0_kind() == OpKind::Register,
        "Unbounded indirect leaf callback"
    );
    let target = jump.op0_register();
    let base = lea.op0_register();
    ensure!(
        load.op0_register() == target
            && load.memory_base() == base
            && load.memory_index_scale() == 4
            && load.memory_displacement64() == 0
            && load.memory_index() == cmp.op0_register()
            && add.op0_register() == target
            && add.op1_register() == base,
        "Unsupported leaf dispatch register flow"
    );
    ensure!(
        matches!(
            cmp.op1_kind(),
            OpKind::Immediate8
                | OpKind::Immediate8to64
                | OpKind::Immediate32
                | OpKind::Immediate32to64
        ),
        "Unbounded leaf dispatch index"
    );
    let count = cmp
        .immediate(1)
        .checked_add(1)
        .context("Leaf dispatch count overflow")?;
    ensure!((1..=1024).contains(&count), "Leaf dispatch exceeds limit");
    let table = u32::try_from(lea.ip_rel_memory_address())?;
    let bytes = pe.rva_bytes(table, count as usize * 4)?;
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| {
            let address = u32::try_from(table as i64 + i32::from_le_bytes(*b) as i64)?;
            ensure!(
                (start..end).contains(&address),
                "Leaf dispatch escapes bounded range"
            );
            Ok(address)
        })
        .collect()
}

pub(super) fn targets(descriptors: &Value) -> Result<BTreeMap<String, u32>> {
    let mut found = BTreeMap::new();
    for (class, d) in descriptors.as_object().context("Missing descriptor map")? {
        ensure!(d["class_name"] == *class, "Descriptor class key mismatch");
        for (key, value) in [
            ("factory", &d["factory"]),
            ("destructor", &d["instance_vtable"]["destructor"]),
        ] {
            if !value.is_null() {
                found.insert(
                    format!("{class}.{key}"),
                    u32::try_from(value.as_u64().context("Invalid callback RVA")?)?,
                );
            }
        }
        for (name, row) in d["properties"]
            .as_object()
            .context("Missing descriptor properties")?
        {
            for key in ["getter", "setter"] {
                if !row[key].is_null() {
                    found.insert(
                        format!("{class}.{name}.{key}"),
                        u32::try_from(row[key].as_u64().context("Invalid property callback RVA")?)?,
                    );
                }
            }
        }
        if let Some(ancestors) = d["ancestry"].as_array() {
            for ancestor in ancestors {
                let name = ancestor["class_name"]
                    .as_str()
                    .context("Missing ancestor class")?;
                for key in ["parent_getter", "destruction_hook"] {
                    if !ancestor[key].is_null() {
                        found.insert(
                            format!("{class}.ancestor.{name}.{key}"),
                            u32::try_from(
                                ancestor[key]
                                    .as_u64()
                                    .context("Invalid ancestor callback")?,
                            )?,
                        );
                    }
                }
            }
        }
        if !d["source_cast"].is_null() {
            for key in ["callback", "destructor", "type_id_callback"] {
                if !d["source_cast"][key].is_null() {
                    found.insert(
                        format!("{class}.source_cast.{key}"),
                        u32::try_from(
                            d["source_cast"][key]
                                .as_u64()
                                .context("Invalid source cast callback")?,
                        )?,
                    );
                }
            }
        }
    }
    Ok(found)
}

pub(super) fn validate(bytes: &[u8], actual: &Value) -> Result<BTreeMap<String, Binding>> {
    let family: Family =
        serde_json::from_str(include_str!("../../compatibility/reflection-family.json"))?;
    validate_descriptors(bytes, &family.descriptors, actual, &family)
}

pub(super) fn validate_registry(bytes: &[u8], actual: &Value) -> Result<BTreeMap<String, Binding>> {
    let family: Family =
        serde_json::from_str(include_str!("../../compatibility/reflection-family.json"))?;
    validate_descriptors(
        bytes,
        &family.registry["classes"],
        &actual["classes"],
        &family,
    )
}

fn validate_descriptors(
    bytes: &[u8],
    reference_descriptors: &Value,
    actual: &Value,
    family: &Family,
) -> Result<BTreeMap<String, Binding>> {
    let pe = Pe::parse(bytes)?;
    let ranges = pe.ranges()?;
    let actual_imports = imports::read(&pe)?;
    ensure!(
        family.schema == 1 && !family.functions.is_empty(),
        "Missing reflected ABI family"
    );
    let expected = reference_descriptors
        .as_object()
        .context("Missing reference descriptors")?;
    let current = actual.as_object().context("Missing probe descriptors")?;
    ensure!(
        expected.len() == current.len(),
        "Reflected class set changed"
    );
    let mut bindings = BTreeMap::new();
    for (class, reference) in expected {
        let candidate = current
            .get(class)
            .context("Required reflected class missing")?;
        for key in ["class_name", "creatable"] {
            ensure!(
                reference[key] == candidate[key],
                "Class contract changed: {class}.{key}"
            );
        }
        for key in ["size", "alignment"] {
            ensure!(
                reference["instance_vtable"][key] == candidate["instance_vtable"][key],
                "Instance layout changed: {class}.{key}"
            );
        }
        let rows = reference["properties"]
            .as_object()
            .context("Missing properties")?;
        let current_rows = candidate["properties"]
            .as_object()
            .context("Missing candidate properties")?;
        ensure!(
            rows.len() == current_rows.len(),
            "Reflected property set changed"
        );
        for (key, row) in rows {
            let other = current_rows
                .get(key)
                .context("Required reflected property missing")?;
            ensure!(
                row["flags"] == other["flags"],
                "Property flags changed: {class}.{key}"
            );
            for field in ["getter", "setter"] {
                ensure!(
                    row[field].is_null() == other[field].is_null(),
                    "Property callback availability changed"
                );
            }
        }
        ensure!(
            reference["instance_vtable"]["destructor"].is_null()
                == candidate["instance_vtable"]["destructor"].is_null(),
            "Instance destructor availability changed"
        );
        let ancestry = reference["ancestry"]
            .as_array()
            .context("Missing reference ancestry")?;
        let current_ancestry = candidate["ancestry"]
            .as_array()
            .context("Missing candidate ancestry")?;
        ensure!(
            ancestry.len() == current_ancestry.len(),
            "Descriptor ancestry changed: {class}"
        );
        for (index, (before, after)) in ancestry.iter().zip(current_ancestry).enumerate() {
            ensure!(
                before["class_name"] == after["class_name"],
                "Descriptor parent class changed: {class}"
            );
            for key in ["parent_getter", "destruction_hook", "parent_slot"] {
                ensure!(
                    before[key].is_null() == after[key].is_null(),
                    "Descriptor parent contract changed: {class}.{key}"
                );
            }
            let descriptor = u32::try_from(
                after["descriptor"]
                    .as_u64()
                    .context("Missing descriptor address")?,
            )?;
            bindings.insert(
                format!("metadata/{class}/ancestor/{index}"),
                data_binding(&pe, descriptor, 0x93)?,
            );
            if let Some(slot) = after["parent_slot"].as_u64() {
                let slot = u32::try_from(slot)?;
                let next = current_ancestry
                    .get(index + 1)
                    .context("Parent slot without parent")?["descriptor"]
                    .as_u64()
                    .context("Missing parent descriptor")?;
                ensure!(
                    pe.relocations.binary_search(&slot).is_ok()
                        && super::u64_at(pe.rva_bytes(slot, 8)?, 0)?.checked_sub(pe.base)
                            == Some(next),
                    "Parent descriptor slot changed"
                );
                bindings.insert(
                    format!("metadata/{class}/parent/{index}"),
                    data_binding(&pe, slot, 8)?,
                );
            }
        }
        ensure!(
            reference["source_cast"].is_null() == candidate["source_cast"].is_null(),
            "Source cast availability changed"
        );
        if !reference["source_cast"].is_null() {
            for key in ["size", "alignment"] {
                ensure!(
                    reference["source_cast"][key] == candidate["source_cast"][key],
                    "Source cast layout changed: {class}.{key}"
                );
            }
            ensure!(
                reference["source_cast"]["destructor"].is_null()
                    == candidate["source_cast"]["destructor"].is_null(),
                "Source cast destructor availability changed"
            );
            let rva = u32::try_from(
                candidate["source_cast"]["vtable"]
                    .as_u64()
                    .context("Missing source cast vtable")?,
            )?;
            bindings.insert(
                format!("metadata/{class}/source_cast"),
                data_binding(&pe, rva, 32)?,
            );
        }
        if !candidate["instance_vtable"].is_null() {
            let vtable = u32::try_from(
                candidate["instance_vtable"]["rva"]
                    .as_u64()
                    .context("Missing instance vtable")?,
            )?;
            bindings.insert(
                format!("metadata/{class}/vtable"),
                data_binding(
                    &pe,
                    vtable,
                    if candidate["source_cast"].is_null() {
                        24
                    } else {
                        40
                    },
                )?,
            );
        }
        for (name, row) in current_rows {
            let rva = u32::try_from(row["row"].as_u64().context("Missing property descriptor")?)?;
            bindings.insert(
                format!("metadata/{class}/property/{name}"),
                data_binding(&pe, rva, 136)?,
            );
        }
    }
    let expected_targets = targets(reference_descriptors)?;
    let current_targets = targets(actual)?;
    ensure!(
        expected_targets.keys().eq(current_targets.keys()),
        "Callback set changed"
    );
    for (name, old_rva) in expected_targets {
        let rva = current_targets[&name];
        let reference = &family.functions[&old_rva];
        let original = candidates::unhex(&reference.body)?;
        let (body, unwind) =
            function_body(&pe, &ranges, rva).with_context(|| format!("Cannot bound {name}"))?;
        ensure!(
            unwind == reference.unwind,
            "Callback unwind contract changed: {name}"
        );
        let shape = instructions::decode(body, rva as u64)?;
        ensure!(
            instructions::same_shape(&instructions::decode(&original, old_rva as u64)?, &shape),
            "Callback code contract changed: {name}"
        );
        check_imports(
            &pe,
            &actual_imports,
            &family.imports,
            &instructions::decode(&original, old_rva as u64)?,
            &shape,
        )
        .with_context(|| format!("Callback import changed: {name}"))?;
        for literal in &reference.literals {
            let target = shape
                .references
                .iter()
                .find(|r| r.instruction == literal.instruction)
                .context("Callback data reference disappeared")?;
            let data = candidates::unhex(&literal.bytes)?;
            ensure!(
                pe.rva_bytes(u32::try_from(target.target)?, data.len())? == data,
                "Callback constant changed: {name}"
            );
        }
        for table in family.tables.iter().filter(|t| t.owner == name) {
            let (rva, data) = check_table(&pe, &shape, rva, table)?;
            bindings.insert(
                format!("table/{name}"),
                Binding {
                    rva,
                    pattern: data,
                    relocations: Vec::new(),
                    executable: false,
                },
            );
        }
        // Exact candidate bytes are rechecked in the loaded module before the
        // real connection. Discovery masks are never loaded-memory masks.
        bindings.insert(
            format!("reflection/{name}"),
            Binding {
                rva,
                pattern: body.to_vec(),
                relocations: Vec::new(),
                executable: true,
            },
        );
    }
    Ok(bindings)
}

fn check_table(
    pe: &Pe<'_>,
    shape: &instructions::Shape,
    owner: u32,
    table: &JumpTable,
) -> Result<(u32, Vec<u8>)> {
    let target = u32::try_from(
        shape
            .references
            .iter()
            .find(|r| {
                r.instruction == table.instruction && r.kind == instructions::ReferenceKind::Memory
            })
            .context("Boundary dispatch-table reference changed")?
            .target,
    )?;
    let data = pe.rva_bytes(target, table.offsets.len() * 4)?;
    for (index, expected) in table.offsets.iter().enumerate() {
        let actual = target as i64
            + i32::from_le_bytes(data[index * 4..index * 4 + 4].try_into()?) as i64
            - owner as i64;
        ensure!(
            actual == *expected,
            "Boundary dispatch-table variant changed: {}[{index}]",
            table.owner
        );
    }
    Ok((target, data.to_vec()))
}

fn data_binding(pe: &Pe<'_>, rva: u32, len: usize) -> Result<Binding> {
    let bytes = pe.rva_bytes(rva, len)?;
    ensure!(
        pe.sections.iter().any(|s| s.flags & 0xa0000000 == 0
            && rva >= s.rva
            && rva as u64 + len as u64 <= s.end() as u64),
        "Descriptor metadata is not immutable data"
    );
    let relocations = pe
        .relocations
        .iter()
        .copied()
        .filter(|p| *p >= rva && (*p as u64) < rva as u64 + len as u64)
        .map(|p| {
            let offset = (p - rva) as usize;
            Ok(super::Relocation {
                offset,
                target_rva: super::u64_at(bytes, offset)?
                    .checked_sub(pe.base)
                    .context("Metadata pointer outside image")?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Binding {
        rva,
        pattern: bytes.to_vec(),
        relocations,
        executable: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Top-level keys of the agent's `classProperties` object literal.
    fn agent_classes() -> Vec<String> {
        let source = include_str!("../../agents/instance-agent.js");
        let start = source.find("const classProperties={").unwrap() + 23;
        let (mut depth, mut token, mut classes) = (0, String::new(), Vec::new());
        for c in source[start..].chars() {
            match c {
                '{' | '(' => depth += 1,
                '}' | ')' if depth == 0 => break,
                '}' | ')' => depth -= 1,
                ':' if depth == 0 => classes.push(std::mem::take(&mut token)),
                ',' | '\n' | ' ' if depth == 0 => token.clear(),
                c if depth == 0 => token.push(c),
                _ => {}
            }
        }
        classes
    }
    #[test]
    fn every_creatable_class_has_reflected_descriptors() {
        let family: Family =
            serde_json::from_str(include_str!("../../compatibility/reflection-family.json"))
                .unwrap();
        let classes = agent_classes();
        assert!(classes.iter().any(|c| c == "RemoteEvent"));
        assert!(classes.iter().any(|c| c == "RemoteFunction"));
        for class in &classes {
            let descriptor = &family.descriptors[class];
            assert_eq!(descriptor["class_name"], class.as_str(), "{class}");
            assert_eq!(descriptor["creatable"], 1, "{class}");
            assert_eq!(
                descriptor["descriptor"], family.registry["classes"][class]["descriptor"],
                "{class}"
            );
            for property in ["Name", "Parent"] {
                assert!(
                    descriptor["properties"][property]["setter"].is_u64(),
                    "{class}.{property}"
                );
            }
        }
        for class in ["RemoteEvent", "RemoteFunction"] {
            let properties = family.descriptors[class]["properties"].as_object().unwrap();
            assert_eq!(properties.len(), 2, "{class} exposes only Name and Parent");
        }
    }
    #[test]
    fn windows_evidence_matches_reference_and_dispatch_tables() {
        let manifest: Value =
            serde_json::from_str(include_str!("../../native-build.json")).unwrap();
        let profile: super::super::Profile =
            serde_json::from_str(include_str!("../../compatibility/vortex-0.11.1.json")).unwrap();
        let rules: candidates::Rules =
            serde_json::from_str(include_str!("../../compatibility/instruction-rules.json"))
                .unwrap();
        let family: Family =
            serde_json::from_str(include_str!("../../compatibility/reflection-family.json"))
                .unwrap();
        assert_eq!(manifest["studio_sha256"], profile.reference_sha256);
        assert_eq!(manifest["compatibility_profile"], profile.abi);
        assert_eq!(
            manifest["compatibility_contract_sha256"],
            profile.contract_sha256
        );
        assert_eq!(rules.reference, profile.reference_sha256);
        assert_eq!(rules.functions.len(), profile.helpers.len() + 16);
        for (name, rva) in profile.helpers {
            assert!(
                rules
                    .functions
                    .iter()
                    .any(|rule| rule.name == name && rule.rva == rva)
            );
        }
        for (owner, count) in profile.tables {
            assert!(
                family
                    .tables
                    .iter()
                    .any(|table| table.owner == owner && table.offsets.len() == count)
            );
        }
    }
    #[test]
    #[ignore = "requires the installed reference Studio executable"]
    fn real_family_rejects_layout_flags_and_callback_changes() {
        let profile: super::super::Profile =
            serde_json::from_str(include_str!("../../compatibility/vortex-0.11.1.json")).unwrap();
        let mut bytes = std::fs::read(std::env::var_os("VOJO_PROOF_STUDIO").unwrap()).unwrap();
        assert_eq!(crate::native::hash(&bytes), profile.reference_sha256);
        let family: Family =
            serde_json::from_str(include_str!("../../compatibility/reflection-family.json"))
                .unwrap();
        validate(&bytes, &family.descriptors).unwrap();
        validate_registry(&bytes, &family.registry).unwrap();
        let bindings = preflight(&bytes).unwrap();
        for table in &family.tables {
            let rva = bindings[&format!("table/{}", table.owner)].rva;
            let pe = Pe::parse(&bytes).unwrap();
            let section = pe
                .sections
                .iter()
                .find(|s| (s.rva..s.end()).contains(&rva))
                .unwrap();
            let at = (section.raw + rva - section.rva) as usize;
            bytes[at] ^= 1;
            assert!(
                preflight(&bytes)
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("dispatch-table variant changed")
            );
            bytes[at] ^= 1;
        }
        let mut registry = family.registry.clone();
        registry["classes"]
            .as_object_mut()
            .unwrap()
            .remove("Workspace");
        assert!(validate_registry(&bytes, &registry).is_err());
        let mut changed = family.descriptors.clone();
        let size = changed["Part"]["instance_vtable"]["size"].as_u64().unwrap();
        changed["Part"]["instance_vtable"]["size"] = serde_json::json!(size + 8);
        assert!(
            validate(&bytes, &changed)
                .err()
                .unwrap()
                .to_string()
                .contains("Instance layout changed")
        );
        let mut changed = family.descriptors.clone();
        changed["Part"]["properties"]["Name"]["flags"] = serde_json::json!(255);
        assert!(
            validate(&bytes, &changed)
                .err()
                .unwrap()
                .to_string()
                .contains("Property flags changed")
        );
        let mut changed = family.descriptors.clone();
        changed["Script"]["ancestry"][1]["class_name"] = serde_json::json!("DifferentBase");
        assert!(
            validate(&bytes, &changed)
                .err()
                .unwrap()
                .to_string()
                .contains("Descriptor parent class changed")
        );
        let mut changed = family.descriptors.clone();
        changed["Script"]["source_cast"]["alignment"] = serde_json::json!(16);
        assert!(
            validate(&bytes, &changed)
                .err()
                .unwrap()
                .to_string()
                .contains("Source cast layout changed")
        );
        let rva = family.descriptors["Part"]["properties"]["Name"]["getter"]
            .as_u64()
            .unwrap() as u32;
        let pe = Pe::parse(&bytes).unwrap();
        let section = pe
            .sections
            .iter()
            .find(|s| rva >= s.rva && rva < s.end())
            .unwrap();
        let at = (section.raw + rva - section.rva) as usize;
        bytes[at] = 0xcc;
        assert!(validate(&bytes, &family.descriptors).is_err());
    }
    #[test]
    #[ignore = "requires reference Studio and successful disposable descriptor capture"]
    fn generate_reflection_family() {
        let profile: super::super::Profile =
            serde_json::from_str(include_str!("../../compatibility/vortex-0.11.1.json")).unwrap();
        let bytes = std::fs::read(std::env::var_os("VOJO_PROOF_STUDIO").unwrap()).unwrap();
        let hash = crate::native::hash(&bytes);
        assert_eq!(hash, profile.reference_sha256);
        let report: Value = serde_json::from_slice(
            &std::fs::read(std::env::var_os("VOJO_PROBE_REPORT").unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(report["file_sha256"], hash);
        assert_eq!(report["behavioral_probe_passed"], true);
        assert_eq!(report["session_cleanup"], true);
        let pe = Pe::parse(&bytes).unwrap();
        let ranges = pe.ranges().unwrap();
        let mut family = Family {
            schema: 1,
            descriptors: report["descriptors"].clone(),
            functions: BTreeMap::new(),
            tables: Vec::new(),
            imports: imports::read(&pe).unwrap(),
            registry: report["registry"].clone(),
        };
        assert_eq!(family.descriptors.as_object().unwrap().len(), 16);
        let rules: candidates::Rules =
            serde_json::from_str(include_str!("../../compatibility/instruction-rules.json"))
                .unwrap();
        for (owner, count) in &profile.tables {
            let rule = rules.functions.iter().find(|r| &r.name == owner).unwrap();
            let shape =
                instructions::decode(&candidates::unhex(&rule.body).unwrap(), rule.rva as u64)
                    .unwrap();
            let end = rule.rva as u64 + shape.bytes.len() as u64;
            // The dispatch base is the only read-only reference whose i32
            // entries all land inside the owner.
            let selects = |target: u64| {
                pe.rva_bytes(target as u32, count * 4).is_ok_and(|data| {
                    data.as_chunks::<4>().0.iter().all(|b| {
                        let to = target as i64 + i32::from_le_bytes(*b) as i64;
                        to >= rule.rva as i64 && to < end as i64
                    })
                })
            };
            let edges: Vec<_> = shape
                .references
                .iter()
                .filter(|r| r.kind == instructions::ReferenceKind::Memory && selects(r.target))
                .collect();
            assert_eq!(edges.len(), 1, "{owner} dispatch table");
            let edge = edges[0];
            let target = edge.target;
            let data = pe.rva_bytes(target as u32, count * 4).unwrap();
            let offsets = data
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| target as i64 + i32::from_le_bytes(*b) as i64 - rule.rva as i64)
                .collect();
            family.tables.push(JumpTable {
                owner: owner.clone(),
                instruction: edge.instruction,
                offsets,
            });
        }
        let mut callback_targets = targets(&family.descriptors).unwrap();
        if !family.registry.is_null() {
            for (name, rva) in targets(&family.registry["classes"]).unwrap() {
                callback_targets.insert(format!("registry/{name}"), rva);
            }
        }
        for (name, rva) in callback_targets {
            if family.functions.contains_key(&rva) {
                continue;
            }
            let (body, unwind) =
                function_body(&pe, &ranges, rva).unwrap_or_else(|e| panic!("{name} {rva:x}: {e}"));
            let shape = instructions::decode(body, rva as u64).unwrap();
            let mut literals = Vec::new();
            for r in shape
                .references
                .iter()
                .filter(|r| r.kind == instructions::ReferenceKind::Memory && r.width > 0)
            {
                let target = u32::try_from(r.target).unwrap();
                if !pe
                    .sections
                    .iter()
                    .any(|s| s.flags & 0xa0000000 == 0 && target >= s.rva && target < s.end())
                {
                    continue;
                }
                if pe
                    .relocations
                    .iter()
                    .any(|p| *p < target + r.width as u32 && p + 8 > target)
                {
                    continue;
                }
                let data = pe.rva_bytes(target, r.width).unwrap();
                literals.push(Literal {
                    instruction: r.instruction,
                    bytes: data.iter().map(|b| format!("{b:02x}")).collect(),
                });
            }
            family.functions.insert(
                rva,
                Function {
                    body: body.iter().map(|b| format!("{b:02x}")).collect(),
                    unwind,
                    literals,
                },
            );
        }
        let iat = imports::read(&pe).unwrap();
        for (rva, body) in rules
            .functions
            .iter()
            .map(|r| (r.rva, &r.body))
            .chain(family.functions.iter().map(|(rva, f)| (*rva, &f.body)))
        {
            let shape =
                instructions::decode(&candidates::unhex(body).unwrap(), rva as u64).unwrap();
            for edge in shape
                .references
                .iter()
                .filter(|e| e.kind == instructions::ReferenceKind::Branch && !e.internal)
            {
                let target = u32::try_from(edge.target).unwrap();
                if let Some(symbol) = imports::thunk(&pe, &iat, target).unwrap() {
                    family.imports.insert(target, symbol);
                }
            }
        }
        std::fs::write(
            std::env::var_os("VOJO_FAMILY_OUTPUT").unwrap(),
            serde_json::to_string_pretty(&family).unwrap() + "\n",
        )
        .unwrap();
    }
}
