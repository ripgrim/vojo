//! Discover and verify the bridge ABI before attaching to a user project.
//! Only a completed disposable proof for the current verifier can authorize it.
mod arm64;
mod arm64_profile;
mod boundary;
pub(crate) mod cache;
mod candidates;
mod family;
mod graph;
mod imports;
mod instructions;
mod macho;
#[cfg(windows)]
mod owned;
#[cfg(not(windows))]
#[path = "compatibility/owned_unix.rs"]
mod owned;
pub mod probe;
mod vrtx;
#[cfg(test)]
use anyhow::bail;
use anyhow::{Context, Result, ensure};
pub use candidates::inspect as inspect_instructions;
use serde::{Deserialize, Serialize};
#[cfg(test)]
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const LIMIT: usize = 512 * 1024 * 1024;
#[derive(Deserialize)]
#[cfg(test)]
struct Profile {
    schema: u32,
    abi: String,
    #[serde(default)]
    reference_sha256: String,
    contract_sha256: String,
    targets: Vec<Target>,
    #[serde(default)]
    helpers: Vec<(String, u32)>,
    /// Variant dispatch tables: owner and variant count.
    #[serde(default)]
    tables: Vec<(String, usize)>,
}
#[derive(Deserialize)]
#[cfg(test)]
struct Target {
    name: String,
    section: String,
    pattern: String,
    relocations: Vec<Relocation>,
}
#[derive(Clone, PartialEq, Deserialize, Serialize)]
pub struct Relocation {
    offset: usize,
    target_rva: u64,
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Binding {
    pub rva: u32,
    pub pattern: Vec<u8>,
    pub relocations: Vec<Relocation>,
    pub executable: bool,
}
#[derive(Serialize, Deserialize)]
pub struct Verified {
    pub abi: String,
    pub file_sha256: String,
    pub contract_sha256: String,
    pub bindings: BTreeMap<String, Binding>,
    pub locators: BTreeMap<String, u32>,
    pub expected_registry: Option<serde_json::Value>,
}
impl Verified {
    pub fn summary(&self) -> serde_json::Value {
        serde_json::json!({"verified":true,"abi":self.abi,"file_sha256":self.file_sha256,
            "contract_sha256":self.contract_sha256,"guard_count":self.bindings.len(),
            "offsets":self.bindings.iter().filter(|(name,_)|!name.starts_with("abi_")&&!name.contains('/')).map(|(name,b)| (name,format!("0x{:x}",b.rva))).collect::<BTreeMap<_,_>>()})
    }
}

#[derive(Clone)]
struct Section {
    name: Vec<u8>,
    rva: u32,
    size: u32,
    raw: u32,
    raw_size: u32,
    flags: u32,
}
impl Section {
    fn name(&self) -> &str {
        std::str::from_utf8(&self.name)
            .unwrap_or("")
            .trim_end_matches('\0')
    }
    fn executable(&self) -> bool {
        self.flags & 0x20000000 != 0
    }
    fn readable(&self) -> bool {
        self.flags & 0x40000000 != 0
    }
    fn end(&self) -> u32 {
        self.rva + self.size
    }
}
/// Addresses are relative to the image base, never offsets into a fat file.
trait Image<'a> {
    fn bytes(&self) -> &'a [u8];
    fn sections(&self) -> &[Section];
    fn ranges(&self) -> Result<BTreeMap<u32, u32>>;
    fn rva_bytes(&self, rva: u32, len: usize) -> Result<&'a [u8]> {
        let section = self
            .sections()
            .iter()
            .find(|s| {
                rva >= s.rva
                    && (u64::from(rva).saturating_add(len as u64))
                        <= s.rva as u64 + s.size.min(s.raw_size) as u64
            })
            .context("RVA is not file-backed")?;
        slice(
            self.bytes(),
            (section.raw + (rva - section.rva)) as usize,
            len,
        )
    }

    fn string_rvas(&self, needle: &[u8]) -> Result<Vec<u32>> {
        ensure!(!needle.is_empty(), "Empty string lookup");
        let mut hits = Vec::new();
        for section in self.sections().iter().filter(|s| {
            s.readable() && matches!(s.name(), ".rdata" | ".data" | "__cstring" | "__const")
        }) {
            let data = self.rva_bytes(section.rva, section.raw_size.min(section.size) as usize)?;
            for offset in memchr::memmem::find_iter(data, needle) {
                ensure!(hits.len() < 65536, "Too many string matches");
                hits.push(section.rva + offset as u32);
            }
        }
        Ok(hits)
    }
}
impl<'a> Image<'a> for Pe<'a> {
    fn bytes(&self) -> &'a [u8] {
        self.bytes
    }
    fn sections(&self) -> &[Section] {
        &self.sections
    }
    fn ranges(&self) -> Result<BTreeMap<u32, u32>> {
        candidates::pe_ranges(self)
    }
}
struct Pe<'a> {
    bytes: &'a [u8],
    #[cfg(test)]
    pe: usize,
    #[cfg(test)]
    opt: usize,
    base: u64,
    sections: Vec<Section>,
    directories: Vec<(u32, u32)>,
    relocations: Vec<u32>,
}
fn slice(bytes: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    bytes
        .get(at..at.checked_add(len).context("Image range overflow")?)
        .context("Truncated image range")
}
fn u16_at(bytes: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(slice(bytes, at, 2)?.try_into()?))
}
fn u32_at(bytes: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(slice(bytes, at, 4)?.try_into()?))
}
fn u64_at(bytes: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(slice(bytes, at, 8)?.try_into()?))
}

impl<'a> Pe<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        ensure!(
            bytes.len() <= LIMIT && slice(bytes, 0, 2)? == b"MZ",
            "Expected a Windows PE executable"
        );
        let pe = u32_at(bytes, 0x3c)? as usize;
        ensure!(
            slice(bytes, pe, 4)? == b"PE\0\0" && u16_at(bytes, pe + 4)? == 0x8664,
            "Expected a Windows x64 PE executable"
        );
        let count = u16_at(bytes, pe + 6)? as usize;
        ensure!((1..=96).contains(&count), "Unsupported PE section count");
        let opt = pe + 24;
        let opt_size = u16_at(bytes, pe + 20)? as usize;
        ensure!(
            opt_size >= 240 && u16_at(bytes, opt)? == 0x20b,
            "Expected PE32+ optional header"
        );
        slice(bytes, opt, opt_size)?;
        ensure!(
            u32_at(bytes, opt + 108)? == 16,
            "Unsupported PE data directories"
        );
        let image_size = u32_at(bytes, opt + 56)?;
        let headers_size = u32_at(bytes, opt + 60)?;
        ensure!(
            image_size as usize <= LIMIT && headers_size as usize <= bytes.len(),
            "Unsupported image size"
        );
        let mut sections = Vec::new();
        let mut names = BTreeSet::new();
        for i in 0..count {
            let at = opt + opt_size + i * 40;
            let s = Section {
                name: slice(bytes, at, 8)?.to_vec(),
                size: u32_at(bytes, at + 8)?,
                rva: u32_at(bytes, at + 12)?,
                raw_size: u32_at(bytes, at + 16)?,
                raw: u32_at(bytes, at + 20)?,
                flags: u32_at(bytes, at + 36)?,
            };
            ensure!(
                !s.name().is_empty() && names.insert(s.name().to_owned()),
                "Invalid or duplicate PE section name"
            );
            ensure!(
                s.size > 0
                    && s.rva >= headers_size
                    && s.rva
                        .checked_add(s.size)
                        .is_some_and(|end| end <= image_size),
                "Invalid mapped section range"
            );
            slice(bytes, s.raw as usize, s.raw_size as usize)?;
            if s.raw_size > 0 {
                ensure!(s.raw >= headers_size, "Section overlaps PE headers");
            }
            if s.name() == ".rsrc" {
                ensure!(
                    s.flags == 0x40000040,
                    "Resource section must be read-only non-executable data"
                );
            }
            sections.push(s);
        }
        sections.sort_by_key(|s| s.rva);
        for pair in sections.windows(2) {
            ensure!(pair[0].end() <= pair[1].rva, "Overlapping mapped sections");
        }
        let mut ranges: Vec<_> = sections.iter().filter(|s| s.raw_size > 0).collect();
        ranges.sort_by_key(|s| s.raw);
        for pair in ranges.windows(2) {
            ensure!(
                (pair[0].raw as u64 + pair[0].raw_size as u64) <= pair[1].raw as u64,
                "Overlapping file sections"
            );
        }
        let directories = (0..16)
            .map(|i| {
                Ok((
                    u32_at(bytes, opt + 112 + i * 8)?,
                    u32_at(bytes, opt + 116 + i * 8)?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut result = Self {
            bytes,
            #[cfg(test)]
            pe,
            #[cfg(test)]
            opt,
            base: u64_at(bytes, opt + 24)?,
            sections,
            directories,
            relocations: Vec::new(),
        };
        let (resource, size) = result.directories[2];
        if size > 0 {
            ensure!(
                result.sections.iter().any(|s| s.name() == ".rsrc"
                    && resource >= s.rva
                    && resource.checked_add(size).is_some_and(|end| end <= s.end())),
                "Resource directory escapes .rsrc"
            );
        }
        let (reloc, len) = result.directories[5];
        let mut at = reloc;
        let end = reloc
            .checked_add(len)
            .context("Relocation directory overflow")?;
        while at < end {
            let header = result.rva_bytes(at, 8)?;
            let page = u32_at(header, 0)?;
            let size = u32_at(header, 4)?;
            ensure!(
                size >= 8 && size % 2 == 0 && at.checked_add(size).is_some_and(|v| v <= end),
                "Malformed relocation block"
            );
            let body = result.rva_bytes(at, size as usize)?;
            for offset in (8..size as usize).step_by(2) {
                let entry = u16_at(body, offset)?;
                if entry >> 12 == 0 {
                    continue;
                }
                ensure!(entry >> 12 == 10, "Unsupported relocation type");
                let target = page
                    .checked_add((entry & 4095) as u32)
                    .context("Relocation overflow")?;
                result.rva_bytes(target, 8)?;
                result.relocations.push(target);
            }
            at += size;
        }
        result.relocations.sort();
        for pair in result.relocations.windows(2) {
            ensure!(
                pair[0].checked_add(8).is_some_and(|end| end <= pair[1]),
                "Overlapping relocations"
            );
        }
        Ok(result)
    }
    #[cfg(test)]
    fn contract(&self) -> Result<String> {
        let mut h = Sha256::new();
        h.update(b"vojo-contract-v1\0");
        h.update(slice(self.bytes, self.pe + 4, 2)?);
        h.update(slice(self.bytes, self.opt, 2)?);
        for (offset, len) in [
            (16, 4),
            (32, 4),
            (68, 2),
            (70, 2),
            (72, 8),
            (80, 8),
            (88, 8),
            (96, 8),
        ] {
            h.update(slice(self.bytes, self.opt + offset, len)?);
        }
        for (i, (rva, size)) in self.directories.iter().enumerate() {
            if i == 2 || i == 4 {
                continue;
            }
            h.update((i as u32).to_le_bytes());
            h.update(rva.to_le_bytes());
            h.update(size.to_le_bytes());
        }
        for s in &self.sections {
            if s.name() == ".rsrc" {
                continue;
            }
            h.update(&s.name);
            h.update(s.rva.to_le_bytes());
            h.update(s.size.to_le_bytes());
            h.update(s.flags.to_le_bytes());
            let body = slice(self.bytes, s.raw as usize, s.size.min(s.raw_size) as usize)?;
            let mut cursor = 0;
            for address in self
                .relocations
                .iter()
                .copied()
                .filter(|r| *r >= s.rva && *r < s.end())
            {
                let offset = (address - s.rva) as usize;
                h.update(slice(body, cursor, offset - cursor)?);
                h.update(u64_at(body, offset)?.wrapping_sub(self.base).to_le_bytes());
                cursor = offset + 8;
            }
            h.update(&body[cursor..]);
            let mut zeroes = s.size as usize - body.len();
            let block = [0u8; 4096];
            while zeroes > 0 {
                let size = zeroes.min(block.len());
                h.update(&block[..size]);
                zeroes -= size;
            }
        }
        Ok(format!("{:x}", h.finalize()))
    }
}

#[cfg(test)]
fn pattern(target: &Target) -> Result<(Vec<u8>, Vec<bool>)> {
    ensure!(
        target.pattern.len().is_multiple_of(2) && (64..=512).contains(&target.pattern.len()),
        "Invalid embedded signature"
    );
    let bytes = (0..target.pattern.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&target.pattern[i..i + 2], 16).map_err(Into::into))
        .collect::<Result<Vec<_>>>()?;
    let mut fixed = vec![true; bytes.len()];
    for reloc in &target.relocations {
        let end = reloc
            .offset
            .checked_add(8)
            .context("Signature relocation overflow")?;
        ensure!(end <= fixed.len(), "Invalid signature relocation");
        for flag in &mut fixed[reloc.offset..end] {
            ensure!(*flag, "Overlapping signature masks");
            *flag = false;
        }
    }
    Ok((bytes, fixed))
}
#[cfg(test)]
fn discover(pe: &Pe, profile: &Profile) -> Result<BTreeMap<String, Binding>> {
    let mut found = BTreeMap::new();
    let mut addresses = BTreeSet::new();
    for target in &profile.targets {
        let (pattern, fixed) = pattern(target)?;
        let section = pe
            .sections
            .iter()
            .find(|s| s.name() == target.section)
            .with_context(|| format!("Missing section for {}", target.name))?;
        let body = pe.rva_bytes(section.rva, section.size.min(section.raw_size) as usize)?;
        let mut longest = (0, 0);
        let mut start = 0;
        for i in 0..=fixed.len() {
            if i == fixed.len() || !fixed[i] {
                if i - start > longest.1 {
                    longest = (start, i - start);
                }
                start = i + 1;
            }
        }
        ensure!(longest.1 >= 16, "Signature has insufficient fixed bytes");
        let anchor = &pattern[longest.0..longest.0 + longest.1];
        let mut matches = Vec::new();
        let finder = memchr::memmem::Finder::new(anchor);
        let mut cursor = 0;
        // Overlapping matches also count as ambiguous.
        let candidates = std::iter::from_fn(|| {
            let index = finder.find(&body[cursor..])? + cursor;
            cursor = index + 1;
            Some(index)
        });
        for index in candidates {
            let Some(offset) = index.checked_sub(longest.0) else {
                continue;
            };
            let Some(candidate) = body.get(offset..offset + pattern.len()) else {
                continue;
            };
            if !candidate
                .iter()
                .zip(&pattern)
                .zip(&fixed)
                .all(|((a, b), fixed)| !fixed || a == b)
            {
                continue;
            }
            let rva = section.rva + offset as u32;
            if !target.relocations.iter().all(|r| {
                pe.relocations
                    .binary_search(&(rva + r.offset as u32))
                    .is_ok()
                    && u64_at(candidate, r.offset)
                        .is_ok_and(|value| value.wrapping_sub(pe.base) == r.target_rva)
            }) {
                continue;
            }
            matches.push(rva);
            if matches.len() > 1 {
                break;
            }
        }
        ensure!(
            matches.len() == 1,
            "{}: expected one signature match, found {}; connection refused",
            target.name,
            matches.len()
        );
        let rva = matches[0];
        ensure!(
            addresses.insert(rva) && !found.contains_key(&target.name),
            "Duplicate native binding"
        );
        found.insert(
            target.name.clone(),
            Binding {
                rva,
                pattern,
                relocations: target.relocations.clone(),
                executable: section.flags & 0x20000000 != 0,
            },
        );
    }
    Ok(found)
}
#[cfg(test)]
fn verify_profile(bytes: &[u8], profile: &Profile) -> Result<Verified> {
    ensure!(
        profile.schema == 1 && !profile.targets.is_empty(),
        "Unsupported compatibility profile"
    );
    let pe = Pe::parse(bytes)?;
    let bindings = discover(&pe, profile)?;
    let contract = pe.contract()?;
    if contract != profile.contract_sha256 {
        bail!(
            "Found {} native bindings, but Studio's code/data contract is unverified; connection refused (contract {contract})",
            bindings.len()
        );
    }
    Ok(Verified {
        abi: profile.abi.clone(),
        file_sha256: crate::native::hash(bytes),
        contract_sha256: contract,
        bindings,
        locators: BTreeMap::new(),
        expected_registry: None,
    })
}
pub(crate) fn read_image(path: &Path) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    ensure!(
        file.metadata()?.len() <= LIMIT as u64,
        "Studio executable exceeds 512 MiB"
    );
    use std::io::Read;
    let mut bytes = Vec::new();
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT, "Studio executable exceeds 512 MiB");
    Ok(bytes)
}
pub fn verify(path: &Path) -> Result<Verified> {
    let bytes = read_image(path)?;
    let artifact = cache::load(&crate::native::hash(&bytes))?;
    #[cfg(target_os = "macos")]
    {
        let reference = macho::preflight(&bytes)?;
        ensure!(
            artifact.bindings == reference.bindings && artifact.locators == reference.locators,
            "Cached bindings differ from the verified arm64 executable"
        );
    }
    Ok(artifact)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put16(b: &mut [u8], at: usize, n: u16) {
        b[at..at + 2].copy_from_slice(&n.to_le_bytes());
    }
    fn put32(b: &mut [u8], at: usize, n: u32) {
        b[at..at + 4].copy_from_slice(&n.to_le_bytes());
    }
    fn put64(b: &mut [u8], at: usize, n: u64) {
        b[at..at + 8].copy_from_slice(&n.to_le_bytes());
    }
    pub(super) fn fixture() -> (Vec<u8>, Profile) {
        let mut b = vec![0; 0x800];
        b[..2].copy_from_slice(b"MZ");
        put32(&mut b, 0x3c, 0x80);
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        put16(&mut b, 0x84, 0x8664);
        put16(&mut b, 0x86, 3);
        put16(&mut b, 0x94, 240);
        let opt = 0x98;
        put16(&mut b, opt, 0x20b);
        put32(&mut b, opt + 16, 0x1080);
        put64(&mut b, opt + 24, 0x140000000);
        put32(&mut b, opt + 32, 0x1000);
        put32(&mut b, opt + 36, 0x200);
        put32(&mut b, opt + 56, 0x4000);
        put32(&mut b, opt + 60, 0x200);
        put32(&mut b, opt + 108, 16);
        put32(&mut b, opt + 112 + 2 * 8, 0x2000);
        put32(&mut b, opt + 116 + 2 * 8, 0x200);
        put32(&mut b, opt + 112 + 5 * 8, 0x3000);
        put32(&mut b, opt + 116 + 5 * 8, 12);
        for (i, (name, flags)) in [
            (b".text\0\0\0", 0x60000020),
            (b".rsrc\0\0\0", 0x40000040),
            (b".reloc\0\0", 0x42000040),
        ]
        .into_iter()
        .enumerate()
        {
            let at = 0x188 + i * 40;
            b[at..at + 8].copy_from_slice(name);
            put32(&mut b, at + 8, 0x200);
            put32(&mut b, at + 12, (i as u32 + 1) * 0x1000);
            put32(&mut b, at + 16, 0x200);
            put32(&mut b, at + 20, (i as u32 + 1) * 0x200);
            put32(&mut b, at + 36, flags);
        }
        for i in 0..64 {
            b[0x280 + i] = i as u8 + 1;
        }
        put64(&mut b, 0x288, 0x140001040);
        put32(&mut b, 0x600, 0x1000);
        put32(&mut b, 0x604, 12);
        put16(&mut b, 0x608, 0xa088);
        let mut signature = b[0x280..0x2c0].to_vec();
        signature[8..16].fill(0);
        let p = Profile {
            schema: 1,
            abi: "test".into(),
            reference_sha256: String::new(),
            helpers: Vec::new(),
            tables: Vec::new(),
            contract_sha256: Pe::parse(&b).unwrap().contract().unwrap(),
            targets: vec![Target {
                name: "entry".into(),
                section: ".text".into(),
                pattern: signature.iter().map(|v| format!("{v:02x}")).collect(),
                relocations: vec![Relocation {
                    offset: 8,
                    target_rva: 0x1040,
                }],
            }],
        };
        (b, p)
    }
    #[test]
    fn discovers_addresses_and_normalizes_rebasing() {
        let (mut b, p) = fixture();
        assert_eq!(
            verify_profile(&b, &p).unwrap().bindings["entry"].rva,
            0x1080
        );
        put64(&mut b, 0x98 + 24, 0x180000000);
        put64(&mut b, 0x288, 0x180001040);
        assert!(verify_profile(&b, &p).is_ok());
        put64(&mut b, 0x288, 0x180001041);
        assert!(verify_profile(&b, &p).is_err());
    }
    #[test]
    fn packaging_changes_do_not_require_a_new_profile() {
        let (mut b, p) = fixture();
        let original = crate::native::hash(&b);
        put32(&mut b, 0x88, 1234);
        b[0x410] = 0x99;
        // Move raw sections without changing their mapped content or RVA.
        b.splice(0x200..0x200, vec![0; 512]);
        for i in 0..3 {
            put32(&mut b, 0x188 + i * 40 + 20, (i as u32 + 2) * 0x200);
        }
        assert_ne!(crate::native::hash(&b), original);
        assert!(verify_profile(&b, &p).is_ok());
    }
    #[test]
    fn code_changes_outside_signatures_are_rejected() {
        let (mut b, p) = fixture();
        b[0x210] = 0x90;
        assert!(discover(&Pe::parse(&b).unwrap(), &p).is_ok());
        assert!(
            verify_profile(&b, &p)
                .err()
                .unwrap()
                .to_string()
                .contains("contract is unverified")
        );
    }
    #[test]
    fn discovery_follows_moved_functions_but_does_not_approve_an_unknown_abi() {
        let (mut b, p) = fixture();
        b.copy_within(0x280..0x2c0, 0x300);
        b[0x280..0x2c0].fill(0);
        put16(&mut b, 0x608, 0xa108);
        assert_eq!(
            discover(&Pe::parse(&b).unwrap(), &p).unwrap()["entry"].rva,
            0x1100
        );
        assert!(verify_profile(&b, &p).is_err());
    }
    #[test]
    fn missing_and_ambiguous_signatures_are_rejected() {
        let (mut b, p) = fixture();
        b[0x280] ^= 1;
        assert!(
            verify_profile(&b, &p)
                .err()
                .unwrap()
                .to_string()
                .contains("found 0")
        );
        let (mut b, p) = fixture();
        b.copy_within(0x280..0x2c0, 0x380);
        put16(&mut b, 0x60a, 0xa188);
        assert!(
            verify_profile(&b, &p)
                .err()
                .unwrap()
                .to_string()
                .contains("found 2")
        );
    }
    #[test]
    fn overlapping_signatures_are_ambiguous() {
        let (mut b, mut p) = fixture();
        b[0x220..0x241].fill(0x90);
        p.targets[0].pattern = "90".repeat(32);
        p.targets[0].relocations.clear();
        assert!(
            verify_profile(&b, &p)
                .err()
                .unwrap()
                .to_string()
                .contains("found 2")
        );
    }
    #[test]
    fn malformed_images_and_unsafe_resources_are_rejected() {
        let (b, p) = fixture();
        for len in [0, 64, 128, 256, 512, 1024] {
            assert!(verify_profile(&b[..len], &p).is_err());
        }
        for (at, value) in [
            (0x188 + 40 + 36, 0x60000040),
            (0x188 + 40 + 12, 0x1000),
            (0x604, 0xfffffff0),
            (0x188 + 8, 0xffffffff),
        ] {
            let mut broken = b.clone();
            put32(&mut broken, at, value);
            assert!(verify_profile(&broken, &p).is_err());
        }
    }

    /// Offline proof against a real Studio binary. Never executes or attaches to
    /// the altered copy. Run with VOJO_PROOF_STUDIO pointing to the reference exe.
    #[test]
    #[ignore = "requires a locally installed, verified Studio executable"]
    fn real_studio_signatures_follow_moved_bytes() {
        let path = std::env::var_os("VOJO_PROOF_STUDIO").expect("Set VOJO_PROOF_STUDIO");
        let original = std::fs::read(path).unwrap();
        let profile: Profile =
            serde_json::from_str(include_str!("../compatibility/vortex-0.11.1.json")).unwrap();
        let baseline = verify_profile(&original, &profile).unwrap();
        let pe = Pe::parse(&original).unwrap();
        let section = pe.sections.iter().find(|s| s.name() == ".text").unwrap();
        // Choose destinations at runtime; they are never passed to discover().
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let start = section.size.min(section.raw_size) - 0x20000 + (seed % 128) * 256;
        let mut changed = original.clone();
        let mut expected = BTreeMap::new();
        for (i, (name, binding)) in baseline
            .bindings
            .iter()
            .filter(|(_, b)| b.executable)
            .enumerate()
        {
            assert!(binding.relocations.is_empty());
            let destination = start + i as u32 * 256;
            let new_rva = section.rva + destination;
            for other in baseline.bindings.values() {
                assert!(new_rva + 128 <= other.rva || new_rva >= other.rva + 128);
            }
            let old_raw = (section.raw + binding.rva - section.rva) as usize;
            let new_raw = (section.raw + destination) as usize;
            changed[new_raw..new_raw + 128].copy_from_slice(&original[old_raw..old_raw + 128]);
            changed[old_raw..old_raw + 128].fill(0xcc);
            expected.insert(name.clone(), new_rva);
        }
        assert_eq!(expected.len(), 16);
        let temp = tempfile::tempdir().unwrap();
        let copy = temp.path().join("DO-NOT-RUN-moved-Studio.exe");
        std::fs::write(&copy, &changed).unwrap();
        let from_disk = std::fs::read(&copy).unwrap();
        // The production scanner receives only the file and unchanged profile.
        let found = discover(&Pe::parse(&from_disk).unwrap(), &profile).unwrap();
        assert_eq!(found.len(), 17);
        println!("binding | original RVA | discovered RVA");
        for (name, wanted) in &expected {
            assert_eq!(found[name].rva, *wanted, "{name}");
            assert_ne!(found[name].rva, baseline.bindings[name].rva);
            println!(
                "{name} | 0x{:x} | 0x{:x}",
                baseline.bindings[name].rva, found[name].rva
            );
        }
        assert_eq!(
            found["empty_collapsed_set"].rva,
            baseline.bindings["empty_collapsed_set"].rva
        );
        let error = verify_profile(&from_disk, &profile)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("contract is unverified"));
        println!(
            "PASS: all 16 moved function signatures found; data binding unchanged; 17/17 resolved."
        );
        println!("PASS: compatibility gate refused the altered executable: {error}");

        let name = "read_source";
        let moved_raw = (section.raw + expected[name] - section.rva) as usize;
        let duplicate_raw = (section.raw + start + 16 * 256) as usize;
        changed.copy_within(moved_raw..moved_raw + 128, duplicate_raw);
        let error = discover(&Pe::parse(&changed).unwrap(), &profile)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("read_source: expected one signature match, found 2"));
        println!("PASS: duplicate signature rejected: {error}");
        changed[duplicate_raw..duplicate_raw + 128].fill(0xcc);
        changed[moved_raw..moved_raw + 128].fill(0xcc);
        let error = discover(&Pe::parse(&changed).unwrap(), &profile)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("read_source: expected one signature match, found 0"));
        println!("PASS: missing signature rejected: {error}");
    }
}
