//! Exact-build static evidence for the disposable probe.
use super::{Image, arm64, instructions::ReferenceKind, u64_at};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const PROFILE: &str = include_str!("../../compatibility/vortex-0.11.1-macos-arm64.json");
#[derive(Deserialize)]
struct Target {
    rva: u32,
    length: u32,
    sha256: String,
    executable: bool,
}
#[derive(Deserialize)]
struct Block {
    owner: String,
    rva: u32,
}
#[derive(Deserialize)]
struct Profile {
    schema: u32,
    abi: String,
    reference_sha256: String,
    targets: BTreeMap<String, Target>,
    blocks: BTreeMap<String, Block>,
    classes: BTreeMap<String, u32>,
    direct_dependencies: BTreeMap<String, BTreeSet<String>>,
}
pub(super) fn inspect<'a>(
    image: &impl Image<'a>,
    base: u64,
    ranges: &BTreeMap<u32, u32>,
    hash: &str,
) -> Result<Value> {
    let p: Profile = serde_json::from_str(PROFILE)?;
    ensure!(
        p.schema == 1 && p.abi == "vortex-0.11.1-macos-arm64",
        "Unexpected arm64 contract"
    );
    if hash != p.reference_sha256 {
        return Ok(json!({"reference_match":false,"functions":[],"static_match":false}));
    }
    let mut names = BTreeMap::new();
    let mut lengths = BTreeSet::new();
    for (name, t) in &p.targets {
        ensure!(
            names.insert(t.rva, name).is_none() && t.length > 0,
            "Duplicate or empty arm64 target"
        );
        if t.executable {
            lengths.insert(t.length);
        }
    }
    // Search unmodified full functions, including the displacement bits.
    // Relative branch operands are stable on this pinned slice under ASLR.
    let mut matches = BTreeMap::<String, Vec<u32>>::new();
    for (&start, &end) in ranges {
        if lengths.contains(&(end - start)) {
            let digest = crate::native::hash(image.rva_bytes(start, (end - start) as usize)?);
            matches.entry(digest).or_default().push(start);
        }
    }
    let mut functions = Vec::new();
    let mut data = Vec::new();
    let mut graph = BTreeMap::<String, BTreeSet<String>>::new();
    let mut complete = true;
    for (name, t) in &p.targets {
        let end = t
            .rva
            .checked_add(t.length)
            .context("Invalid target range")?;
        let section = image
            .sections()
            .iter()
            .find(|s| t.rva >= s.rva && end <= s.end())
            .context("Unmapped arm64 target")?;
        ensure!(
            section.readable()
                && if t.executable {
                    section.name() == "__text" && section.executable()
                } else {
                    // The control bytes live in __TEXT,__const (RX); the two
                    // relocated pointers live in __DATA_CONST,__const.
                    section.name() == "__const"
                        && section.executable() == (name == "data/empty_controls")
                },
            "Invalid section for {name}"
        );
        let bytes = image.rva_bytes(t.rva, t.length as usize)?;
        ensure!(
            crate::native::hash(bytes) == t.sha256,
            "Modified arm64 body for {name}"
        );
        if !t.executable {
            data.push(
                json!({"name":name,"rva":t.rva,"section":section.name(),"bytes":bytes.len()}),
            );
            continue;
        }
        let found = matches.get(&t.sha256).map_or(&[][..], Vec::as_slice);
        let unique = found == [t.rva];
        let decoded = arm64::decode(bytes, t.rva as u64);
        let mut result =
            json!({"name":name,"unique":unique,"rva":t.rva,"matches":found,"bytes":t.length});
        complete &= unique && decoded.is_ok();
        match decoded {
            Ok(shape) => {
                for r in &shape.references {
                    if r.kind == ReferenceKind::Branch
                        && !r.internal
                        && let Ok(addr) = u32::try_from(r.target)
                        && let Some(other) = names.get(&addr)
                    {
                        graph
                            .entry(name.clone())
                            .or_default()
                            .insert((*other).clone());
                    }
                }
                result["indirect_transfers"] = json!(shape.indirect_transfers);
            }
            Err(err) => result["error"] = json!(err.to_string()),
        }
        functions.push(result);
    }
    for (name, b) in &p.blocks {
        let owner = p
            .targets
            .get(&b.owner)
            .context("Missing arm64 block owner")?;
        ensure!(
            owner.executable
                && b.rva.is_multiple_of(4)
                && (owner.rva..owner.rva + owner.length).contains(&b.rva),
            "Invalid internal block {name}"
        );
        functions.push(json!({"name":name,"owner":b.owner,"rva":b.rva,"callable":false}));
    }
    for (pointer, target) in [
        ("empty_collapsed_set", "data/empty_controls"),
        ("data/string_vtable", "drop_string"),
    ] {
        let slot = p.targets.get(pointer).context("Missing arm64 pointer")?;
        let dest = p
            .targets
            .get(target)
            .context("Missing arm64 pointer target")?;
        ensure!(
            u64_at(image.rva_bytes(slot.rva, 8)?, 0)?.checked_sub(base) == Some(dest.rva as u64),
            "Unexpected arm64 pointer in {pointer}"
        );
    }
    ensure!(
        graph == p.direct_dependencies,
        "Unexpected arm64 dependencies"
    );
    let reflection = descriptors(image, base, ranges, &p.classes)?;
    Ok(
        json!({"reflection":reflection,"abi":p.abi,"reference_match":true,"static_match":complete,
        "functions":functions,"data":data,"direct_dependencies":graph}),
    )
}

fn descriptors<'a>(
    image: &impl Image<'a>,
    base: u64,
    ranges: &BTreeMap<u32, u32>,
    classes: &BTreeMap<String, u32>,
) -> Result<Value> {
    let pointer = |row: &[u8], at| -> Result<u32> {
        Ok(u32::try_from(
            u64_at(row, at)?
                .checked_sub(base)
                .context("Pointer below image")?,
        )?)
    };
    let name = |row: &[u8], at| -> Result<&'a str> {
        let len = usize::try_from(u64_at(row, at + 8)?)?;
        ensure!((1..=256).contains(&len), "Invalid descriptor name");
        Ok(std::str::from_utf8(
            image.rva_bytes(pointer(row, at)?, len)?,
        )?)
    };
    let mut callbacks = BTreeSet::new();
    let mut check = |row: &[u8], at| -> Result<()> {
        if u64_at(row, at)? != 0 {
            let target = pointer(row, at)?;
            ensure!(
                ranges.contains_key(&target),
                "Descriptor callback outside a function start"
            );
            callbacks.insert(target);
        }
        Ok(())
    };
    ensure!(classes.len() == 143, "Incomplete class table");
    let mut rows = 0;
    let mut parents = BTreeMap::new();
    let known: BTreeSet<u32> = classes.values().copied().collect();
    for (klass, &rva) in classes {
        let descriptor = image.rva_bytes(rva, 152)?;
        ensure!(
            name(descriptor, 0)? == klass,
            "Descriptor mismatch for {klass}"
        );
        for offset in (64..=136).step_by(8) {
            check(descriptor, offset)?;
        }
        if u64_at(descriptor, 64)? != 0 {
            let getter = pointer(descriptor, 64)?;
            let code = image.rva_bytes(getter, 12)?;
            let shape = arm64::decode(code, getter.into())?;
            ensure!(
                shape.bytes == [0, 0, 0, 0x90, 0, 0, 0, 0x91, 0xc0, 3, 0x5f, 0xd6]
                    && shape.references.len() == 1,
                "Invalid parent getter for {klass}"
            );
            let target = u32::try_from(shape.references[0].target)?;
            ensure!(known.contains(&target), "Missing parent of {klass}");
            parents.insert(rva, target);
        }
        let count = usize::try_from(u64_at(descriptor, 56)?)?;
        ensure!((1..=512).contains(&count), "Invalid property count");
        let table = image.rva_bytes(pointer(descriptor, 48)?, count * 136)?;
        let mut has_name = false;
        for row in table.as_chunks::<136>().0 {
            let property = name(row, 72)?;
            for offset in [24, 32, 40] {
                check(row, offset)?;
            }
            ensure!(
                u64_at(row, 24)? != 0,
                "Missing getter on {klass}.{property}"
            );
            has_name |= property == "Name" && row[122] & 1 == 0;
            rows += 1;
        }
        ensure!(has_name, "Missing Name selector on {klass}");
    }
    for &start in &known {
        let mut current = start;
        let mut seen = BTreeSet::new();
        while let Some(&parent) = parents.get(&current) {
            ensure!(
                seen.len() < 32 && seen.insert(current),
                "Invalid descriptor ancestry"
            );
            current = parent;
        }
    }
    Ok(
        json!({"classes":classes.len(),"properties":rows,"callbacks":callbacks.len(),"parents":parents.len()}),
    )
}

// The caller must still run the disposable probe. A preflight result alone
// cannot be passed to Bridge::attach or published as a receipt.
pub(super) fn candidate<'a>(
    image: &impl Image<'a>,
    base: u64,
    ranges: &BTreeMap<u32, u32>,
    hash: String,
) -> Result<super::Verified> {
    let p: Profile = serde_json::from_str(PROFILE)?;
    ensure!(
        hash == p.reference_sha256,
        "Unsupported macOS Studio build, expected the pinned 0.11.1 universal image"
    );
    ensure!(
        inspect(image, base, ranges, &hash)?["static_match"] == true,
        "Incomplete ARM64 binding evidence"
    );
    let mut bindings = BTreeMap::new();
    let binding = |rva: u32, len: usize, executable: bool| -> Result<super::Binding> {
        let pattern = image.rva_bytes(rva, len)?.to_vec();
        let mut relocations = Vec::new();
        if !executable && rva >= 0xb3bc000 {
            ensure!(
                rva as usize + len <= 0xbd68000,
                "Data guard outside __DATA_CONST"
            );
            // This exact image uses ordinary 64-bit rebases. Only aligned
            // pointer fields in its immutable records are relocated.
            for offset in (0..len).step_by(8) {
                if let Some(target_rva) = u64_at(&pattern, offset)?
                    .checked_sub(base)
                    .filter(|&v| v < 0xbe54000)
                {
                    relocations.push(super::Relocation { offset, target_rva });
                }
            }
        }
        Ok(super::Binding {
            rva,
            pattern,
            relocations,
            executable,
        })
    };
    for (name, t) in &p.targets {
        bindings.insert(
            name.clone(),
            binding(t.rva, t.length as usize, t.executable)?,
        );
    }
    for (name, b) in &p.blocks {
        // The guard covers the complete owner. Inline blocks have no
        // independently callable entry point.
        bindings.insert(name.clone(), bindings[&b.owner].clone());
    }
    let mut callbacks = BTreeSet::new();
    let pointer = |data: &[u8], offset: usize| -> Result<u32> {
        Ok(u32::try_from(
            u64_at(data, offset)?
                .checked_sub(base)
                .context("Invalid arm64 pointer")?,
        )?)
    };
    for (class, &rva) in &p.classes {
        let desc = image.rva_bytes(rva, 152)?;
        bindings.insert(format!("metadata/{class}"), binding(rva, 152, false)?);
        for offset in (64..=136).step_by(8) {
            if u64_at(desc, offset)? != 0 {
                callbacks.insert(pointer(desc, offset)?);
            }
        }
        let rows = pointer(desc, 48)?;
        for i in 0..u32::try_from(u64_at(desc, 56)?)? {
            let row = rows + i * 136;
            let data = image.rva_bytes(row, 136)?;
            for offset in [24, 32, 40] {
                if u64_at(data, offset)? != 0 {
                    callbacks.insert(pointer(data, offset)?);
                }
            }
            if data[122] & 1 == 0 {
                let name = std::str::from_utf8(
                    image.rva_bytes(pointer(data, 72)?, u64_at(data, 80)? as usize)?,
                )?;
                bindings.insert(
                    format!("metadata/{class}/property/{name}"),
                    binding(row, 136, false)?,
                );
            }
        }
    }
    // The script factories return these two Rc vtables. The third cast
    // alternative in each callback is the source TypeId used by Studio.
    for (class, table, cast) in [
        ("Script", 0xbacf248, 0xbb24948),
        ("LocalScript", 0xbacf248, 0xbb24948),
        ("ModuleScript", 0xbc8c898, 0xbcecb60),
    ] {
        let instance = binding(table, 40, false)?;
        let callback = pointer(&instance.pattern, 32)?;
        let pair = arm64::decode(
            image.rva_bytes(callback + 0x94, 8)?,
            u64::from(callback + 0x94),
        )?;
        ensure!(
            pair.references.len() == 1 && pair.references[0].target == u64::from(cast),
            "Unexpected source cast"
        );
        let source = binding(cast, 32, false)?;
        callbacks.extend([
            callback,
            pointer(&instance.pattern, 0)?,
            pointer(&source.pattern, 0)?,
            pointer(&source.pattern, 24)?,
        ]);
        bindings.insert(format!("instance/{class}"), instance);
        bindings.insert(format!("source/{class}"), source);
    }
    for rva in callbacks {
        let end = *ranges
            .get(&rva)
            .context("Callback outside arm64 function table")?;
        bindings.insert(
            format!("callback/{rva:x}"),
            binding(rva, (end - rva) as usize, true)?,
        );
    }
    let locator = 0xbe46de8;
    let lookup = p.blocks["abi_class_lookup"].rva;
    let code = arm64::decode(image.rva_bytes(lookup, 20)?, lookup.into())?;
    ensure!(
        code.references
            .iter()
            .any(|r| r.target == u64::from(locator))
            && code
                .references
                .iter()
                .any(|r| r.target == u64::from(locator + 48)),
        "Unexpected registry address"
    );
    let locators = BTreeMap::from([
        ("class_registry".into(), locator),
        ("text_end".into(), 0xb3bc000),
        ("const_end".into(), 0xbd68000),
        ("image_end".into(), 0xbe54000),
    ]);
    Ok(super::Verified {
        abi: p.abi,
        file_sha256: hash,
        contract_sha256: crate::native::hash(PROFILE),
        bindings,
        locators,
        expected_registry: None,
    })
}

pub(super) fn validate_registry(verified: &super::Verified, registry: &Value) -> Result<()> {
    let p: Profile = serde_json::from_str(PROFILE)?;
    ensure!(
        verified.file_sha256 == p.reference_sha256
            && verified.abi == p.abi
            && verified.contract_sha256 == crate::native::hash(PROFILE),
        "Wrong arm64 contract"
    );
    let classes = registry["classes"]
        .as_object()
        .context("Missing Mac registry")?;
    ensure!(
        classes.keys().eq(p.classes.keys()),
        "Unexpected macOS registry class set ({} observed, {} expected)",
        classes.len(),
        p.classes.len()
    );
    for (name, entry) in classes {
        ensure!(
            entry["descriptor"] == p.classes[name] && entry["class_name"] == *name,
            "Class descriptor mismatch for {name}"
        );
        ensure!(
            entry["properties"]["Name"].is_object(),
            "Missing Name on {name}"
        );
        for (property, row) in entry["properties"]
            .as_object()
            .context("Missing property rows")?
        {
            let binding = verified
                .bindings
                .get(&format!("metadata/{name}/property/{property}"))
                .context("Unverified property")?;
            ensure!(
                row["row"] == binding.rva && row["flags"] == binding.pattern[48],
                "Invalid {name}.{property} selector"
            );
            for (key, offset) in [("getter", 24), ("setter", 32)] {
                ensure!(
                    row[key]
                        == json!(
                            binding
                                .relocations
                                .iter()
                                .find(|r| r.offset == offset)
                                .map(|r| r.target_rva)
                        ),
                    "Unexpected {name}.{property} {key}"
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_covers_the_bridge_and_identifies_inlined_blocks() {
        let profile: Profile = serde_json::from_str(PROFILE).unwrap();
        let manifest: Value =
            serde_json::from_str(include_str!("../../native-build-macos-arm64.json")).unwrap();
        assert_eq!(profile.reference_sha256, manifest["studio_sha256"]);
        let rules: super::super::candidates::Rules =
            serde_json::from_str(include_str!("../../compatibility/instruction-rules.json"))
                .unwrap();
        for f in rules.functions {
            assert_ne!(
                profile.targets.contains_key(&f.name),
                profile.blocks.contains_key(&f.name)
            );
        }
        for t in profile.targets.values() {
            assert_eq!(t.sha256.len(), 64);
            assert!(t.length > 0);
        }
        assert_eq!(
            profile.targets.values().filter(|t| t.executable).count(),
            40
        );
        assert_eq!(profile.classes.len(), 143);
        for name in [
            "RemoteEvent",
            "RemoteFunction",
            "Script",
            "LocalScript",
            "ModuleScript",
        ] {
            assert!(profile.classes.contains_key(name));
        }
    }
}
