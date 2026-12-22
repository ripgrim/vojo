//! Static arm64 image inspection. All addresses exposed here are RVAs from
//! __TEXT. The build identity is the SHA-256 of the entire on-disk executable.
use super::{Image, Section, slice, u16_at, u32_at};
use anyhow::{Context, Result, bail, ensure};
use gimli::{BaseAddresses, CieOrFde, EhFrame, UnwindSection};
use object::{
    Architecture, FileKind, LittleEndian as LE, Object, ObjectKind, ObjectSection, ObjectSegment,
    ObjectSymbol, macho,
    read::macho::{FatArch, MachOFatFile32, MachOFatFile64, MachOFile64},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAX_FUNCTIONS: usize = 2_000_000;
type Ranges = BTreeMap<u32, u32>;

fn select<'a>(bytes: &'a [u8], arches: &[impl FatArch]) -> Result<&'a [u8]> {
    ensure!(
        (1..=64).contains(&arches.len()),
        "Invalid universal slice count"
    );
    let mut selected = None;
    let mut ranges = Vec::new();
    let table_end = 8 + std::mem::size_of_val(arches);
    for arch in arches {
        let (at, len) = arch.file_range();
        ensure!(
            at >= table_end as u64
                && len > 0
                && arch.align() < 32
                && at.is_multiple_of(1 << arch.align()),
            "Invalid universal slice"
        );
        let data = arch.data(bytes)?;
        ranges.push((at, at + len));
        if arch.architecture() == Architecture::Aarch64 {
            ensure!(selected.replace(data).is_none(), "Ambiguous arm64 slice");
        }
    }
    ranges.sort_unstable();
    ensure!(
        ranges.windows(2).all(|r| r[0].1 <= r[1].0),
        "Overlapping universal slices"
    );
    selected.context("Missing arm64 slice")
}

fn arm64_slice(bytes: &[u8]) -> Result<&[u8]> {
    ensure!(bytes.len() <= super::LIMIT, "Executable exceeds size limit");
    match FileKind::parse(bytes)? {
        FileKind::MachOFat32 => select(bytes, MachOFatFile32::parse(bytes)?.arches()),
        FileKind::MachOFat64 => select(bytes, MachOFatFile64::parse(bytes)?.arches()),
        FileKind::MachO64 => Ok(bytes),
        _ => bail!("Expected an arm64 Mach-O or Windows x64 PE executable"),
    }
}

fn starts(mut data: &[u8], text: &Section) -> Result<Vec<u32>> {
    let mut at = 0u32;
    let mut starts = Vec::new();
    loop {
        let mut delta = 0u32;
        for shift in (0..=28).step_by(7) {
            let byte = *data.first().context("Unterminated LC_FUNCTION_STARTS")?;
            data = &data[1..];
            ensure!(shift < 28 || byte < 16, "Function delta overflow");
            delta |= u32::from(byte & 127) << shift;
            if byte < 128 {
                ensure!(shift == 0 || byte != 0, "Noncanonical function delta");
                break;
            }
        }
        if delta == 0 {
            ensure!(
                !starts.is_empty() && data.iter().all(|&b| b == 0),
                "Invalid function table terminator"
            );
            return Ok(starts);
        }
        at = at.checked_add(delta).context("Function address overflow")?;
        ensure!(
            starts.len() < MAX_FUNCTIONS
                && at.is_multiple_of(4)
                && (text.rva..text.end()).contains(&at),
            "Function outside arm64 code"
        );
        starts.push(at);
    }
}

// The last first-level entry is a sentinel. Regular pages contain absolute
// RVAs, compressed pages store a 24-bit delta from the page's first RVA.
fn compact(data: &[u8], text: &Section) -> Result<Ranges> {
    ensure!(u32_at(data, 0)? == 1, "Unsupported compact unwind version");
    let count = u32_at(data, 24)? as usize;
    ensure!((2..=65536).contains(&count), "Invalid unwind index size");
    let index = slice(data, u32_at(data, 20)? as usize, count * 12)?;
    let mut bounds = Ranges::new();
    for i in 0..count - 1 {
        let first = u32_at(index, i * 12)?;
        let end = u32_at(index, (i + 1) * 12)?;
        ensure!(
            first >= text.rva && first < end && end <= text.end() && end.is_multiple_of(4),
            "Invalid unwind page range"
        );
        let page = data
            .get(u32_at(index, i * 12 + 4)? as usize..)
            .context("Invalid unwind page")?;
        let stride = match u32_at(page, 0)? {
            2 => 8,
            3 => 4,
            kind => bail!("Invalid unwind page kind {kind}"),
        };
        let offset = u16_at(page, 4)? as usize;
        let len = u16_at(page, 6)? as usize;
        ensure!(
            len > 0
                && bounds.len() + len <= MAX_FUNCTIONS
                && offset >= if stride == 8 { 8 } else { 12 },
            "Invalid unwind entries"
        );
        let entries = slice(page, offset, len * stride)?;
        let mut next = end;
        for (j, entry) in entries.chunks_exact(stride).enumerate().rev() {
            let value = u32_at(entry, 0)?;
            let at = if stride == 8 {
                value
            } else {
                first
                    .checked_add(value & 0xffffff)
                    .context("Unwind address overflow")?
            };
            ensure!(
                (first..next).contains(&at) && at.is_multiple_of(4) && (j != 0 || at == first),
                "Overlapping or unsorted unwind entries"
            );
            bounds.insert(at, next);
            next = at;
        }
    }
    Ok(bounds)
}

fn dwarf(data: &[u8], address: u64, base: u64, text: &Section) -> Result<Ranges> {
    let mut section = EhFrame::new(data, gimli::LittleEndian);
    section.set_address_size(8);
    let bases = BaseAddresses::default()
        .set_eh_frame(address)
        .set_text(base + u64::from(text.rva));
    let mut entries = section.entries(&bases);
    let mut bounds = Ranges::new();
    while let Some(entry) = entries.next()? {
        if let CieOrFde::Fde(partial) = entry {
            let fde = partial.parse(EhFrame::cie_from_offset)?;
            let at = u32::try_from(
                fde.initial_address()
                    .checked_sub(base)
                    .context("FDE below image")?,
            )?;
            let end = at
                .checked_add(u32::try_from(fde.len())?)
                .context("FDE overflow")?;
            ensure!(
                bounds.len() < MAX_FUNCTIONS
                    && at >= text.rva
                    && at < end
                    && end <= text.end()
                    && at.is_multiple_of(4)
                    && end.is_multiple_of(4),
                "Invalid arm64 FDE"
            );
            ensure!(bounds.insert(at, end).is_none(), "Duplicate FDE");
        }
    }
    ensure!(
        bounds
            .iter()
            .zip(bounds.iter().skip(1))
            .all(|((_, end), (next, _))| end <= next),
        "Overlapping FDEs"
    );
    Ok(bounds)
}

struct MachO<'a> {
    bytes: &'a [u8],
    base: u64,
    sections: Vec<Section>,
    symbols: Vec<(&'a str, Option<u32>)>,
    starts: Vec<u32>,
    unwind: Ranges,
    frames: Ranges,
}

impl<'a> MachO<'a> {
    fn parse(file: &'a [u8]) -> Result<Self> {
        let bytes = arm64_slice(file)?;
        let obj = MachOFile64::<LE>::parse(bytes)?;
        ensure!(
            obj.architecture() == Architecture::Aarch64 && obj.kind() == ObjectKind::Executable,
            "Expected arm64 Mach-O executable"
        );
        let mut commands = obj.macho_load_commands()?;
        let mut deltas = None;
        let mut symtab = false;
        while let Some(cmd) = commands.next()? {
            match cmd.cmd() {
                macho::LC_FUNCTION_STARTS => {
                    let entry = cmd.data::<macho::LinkeditDataCommand<LE>>()?;
                    let data = slice(
                        bytes,
                        entry.dataoff.get(LE) as usize,
                        entry.datasize.get(LE) as usize,
                    )?;
                    ensure!(
                        deltas.replace(data).is_none(),
                        "Duplicate LC_FUNCTION_STARTS"
                    );
                }
                macho::LC_SYMTAB => {
                    ensure!(
                        !symtab && obj.macho_symbol_table().len() <= MAX_FUNCTIONS,
                        "Invalid symbol table"
                    );
                    symtab = true;
                }
                _ => {}
            }
        }
        let mut segments = BTreeMap::new();
        for seg in obj.segments() {
            let name = seg.name()?.context("Unnamed segment")?.to_owned();
            let (raw, len) = seg.file_range();
            let end = seg
                .address()
                .checked_add(seg.size())
                .context("Segment overflow")?;
            ensure!(
                len <= seg.size()
                    && raw
                        .checked_add(len)
                        .is_some_and(|e| e <= bytes.len() as u64),
                "Invalid segment range"
            );
            let record = (
                seg.address(),
                end,
                raw,
                len,
                seg.macho_segment().initprot.get(LE),
            );
            ensure!(segments.insert(name, record).is_none(), "Duplicate segment");
        }
        let &(base, _, 0, _, _) = segments.get("__TEXT").context("Missing __TEXT")? else {
            bail!("Invalid __TEXT offset")
        };
        let mut sections = Vec::new();
        for s in obj.sections() {
            let seg = s.segment_name()?.context("Unnamed section segment")?;
            let &(vm, end, fileoff, filesize, prot) =
                segments.get(seg).context("Missing section segment")?;
            let addr = s.address();
            ensure!(
                addr >= vm && addr.checked_add(s.size()).is_some_and(|e| e <= end),
                "Section outside segment"
            );
            let rva = u32::try_from(addr.checked_sub(base).context("Section below base")?)?;
            let size = u32::try_from(s.size())?;
            ensure!(
                rva.checked_add(size).is_some() && sections.len() < 4096,
                "Invalid section layout"
            );
            let (raw, raw_size) = if let Some((offset, len)) = s.file_range() {
                ensure!(
                    offset == fileoff + (addr - vm) && offset + len <= fileoff + filesize,
                    "Section escapes file-backed segment"
                );
                (u32::try_from(offset)?, u32::try_from(len)?)
            } else {
                (0, 0)
            };
            // Normalize segment access bits to the same positions as PE.
            let flags = ((prot & 3) << 30) | ((prot & 4) << 27);
            sections.push(Section {
                name: s.name_bytes()?.to_vec(),
                rva,
                size,
                raw,
                raw_size,
                flags,
            });
        }
        sections.sort_by_key(|s| s.rva);
        ensure!(
            sections.windows(2).all(|p| p[0].end() <= p[1].rva),
            "Overlapping Mach-O sections"
        );
        let mut symbols = Vec::new();
        for symbol in obj.symbols() {
            let address = if symbol.is_undefined() {
                None
            } else {
                symbol
                    .address()
                    .checked_sub(base)
                    .and_then(|n| u32::try_from(n).ok())
            };
            symbols.push((symbol.name()?, address));
        }
        let mut image = Self {
            bytes,
            base,
            sections,
            symbols,
            starts: vec![],
            unwind: Ranges::new(),
            frames: Ranges::new(),
        };
        let text = image.text()?.clone();
        ensure!(
            text.executable()
                && text.readable()
                && text.size == text.raw_size
                && text.size.is_multiple_of(4),
            "Invalid arm64 code section"
        );
        if let Some(data) = deltas {
            image.starts = starts(data, &text)?;
        }
        if let Some(s) = image.section("__unwind_info")? {
            image.unwind = compact(image.rva_bytes(s.rva, s.size as usize)?, &text)?;
        }
        if let Some(s) = image.section("__eh_frame")? {
            image.frames = dwarf(
                image.rva_bytes(s.rva, s.size as usize)?,
                base + u64::from(s.rva),
                base,
                &text,
            )?;
        }
        Ok(image)
    }
    fn section(&self, name: &str) -> Result<Option<&Section>> {
        let mut matches = self.sections.iter().filter(|s| s.name() == name);
        let result = matches.next();
        ensure!(matches.next().is_none(), "Ambiguous section {name}");
        Ok(result)
    }
    fn text(&self) -> Result<&Section> {
        self.section("__text")?.context("Missing __text")
    }
}

impl<'a> Image<'a> for MachO<'a> {
    fn bytes(&self) -> &'a [u8] {
        self.bytes
    }
    fn sections(&self) -> &[Section] {
        &self.sections
    }
    fn ranges(&self) -> Result<Ranges> {
        // A single compact encoding can span several adjacent functions.
        // Prefer explicit starts. Never extend past the next known boundary.
        let end = self.text()?.end();
        let mut starts = self.starts.clone();
        if starts.is_empty() {
            starts.extend(self.unwind.keys().chain(self.frames.keys()).copied());
            starts.sort_unstable();
            starts.dedup();
        }
        ensure!(!starts.is_empty(), "No function boundaries");
        let mut ranges = Ranges::new();
        let mut limit = end;
        for &start in starts.iter().rev() {
            let bound = self
                .frames
                .get(&start)
                .or_else(|| self.unwind.get(&start))
                .copied()
                .unwrap_or(limit);
            ranges.insert(start, limit.min(bound));
            limit = start;
        }
        Ok(ranges)
    }
}

pub(super) fn preflight(bytes: &[u8]) -> Result<super::Verified> {
    let image = MachO::parse(bytes)?;
    super::arm64_profile::candidate(
        &image,
        image.base,
        &image.ranges()?,
        crate::native::hash(bytes),
    )
}

pub(super) fn inspect(bytes: &[u8]) -> Result<Value> {
    let image = MachO::parse(bytes).context("Mach-O inspection failed")?;
    let text = image.text()?;
    let ranges = image.ranges()?;
    let mut anchors = BTreeMap::new();
    for name in [
        "ReplicatedStorage",
        "ServerScriptService",
        "StarterPlayerScripts",
        "StarterCharacterScripts",
        "ModuleScript",
        "RemoteEvent",
        "RemoteFunction",
        "VRTX",
        "Vortex Studio - v0.11.1",
        "Instance.new expects a class and optional parent",
        "__INSTANCE_OWN_PROPERTIES__",
        "script_editor_scroll",
        "instance ids are exhausted",
    ] {
        anchors.insert(name, image.string_rvas(name.as_bytes())?);
    }
    let discovery = super::arm64::discover(&image, &ranges, &anchors)?;
    let hash = crate::native::hash(bytes);
    let mut report = super::arm64_profile::inspect(&image, image.base, &ranges, &hash)?;
    let metadata = json!({
        "discovery":discovery,
        "verified":false, "stage":"instruction_discovery", "format":"mach-o", "architecture":"arm64",
        "file_sha256":hash, "base":image.base,
        "text":{"offset":text.raw, "size":text.size, "rva":text.rva},
        "function_starts":image.starts.len(),"function_ranges":ranges.len(),
        "compact_unwind":image.unwind.len(), "eh_frame":image.frames.len(),
        "symbols":image.symbols.len(), "anchors":anchors,
        "required_checks":["arm64 binding contracts","isolated behavior and recovery verification"]
    });
    report
        .as_object_mut()
        .unwrap()
        .extend(metadata.as_object().unwrap().clone());
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put(data: &mut [u8], at: usize, value: u32) {
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn thin() -> Vec<u8> {
        let mut b = vec![0; 268];
        put(&mut b, 0, macho::MH_MAGIC_64);
        put(&mut b, 4, macho::CPU_TYPE_ARM64);
        put(&mut b, 12, macho::MH_EXECUTE);
        put(&mut b, 16, 2);
        put(&mut b, 20, 168);
        put(&mut b, 32, macho::LC_SEGMENT_64);
        put(&mut b, 36, 152);
        b[40..46].copy_from_slice(b"__TEXT");
        put(&mut b, 60, 1);
        put(&mut b, 64, 268);
        put(&mut b, 80, 268);
        put(&mut b, 88, 5);
        put(&mut b, 92, 5);
        put(&mut b, 96, 1);
        b[104..110].copy_from_slice(b"__text");
        b[120..126].copy_from_slice(b"__TEXT");
        put(&mut b, 136, 256);
        put(&mut b, 140, 1);
        put(&mut b, 144, 8);
        put(&mut b, 152, 256);
        put(&mut b, 184, macho::LC_FUNCTION_STARTS);
        put(&mut b, 188, 16);
        put(&mut b, 192, 264);
        put(&mut b, 196, 4);
        b[256..260].copy_from_slice(&0xd65f03c0u32.to_le_bytes());
        b[264..].copy_from_slice(&[0x80, 2, 4, 0]);
        b
    }
    fn fat() -> Vec<u8> {
        let mut b = vec![0; 64];
        for (i, word) in [
            macho::FAT_MAGIC,
            2,
            macho::CPU_TYPE_X86_64,
            3,
            48,
            16,
            4,
            macho::CPU_TYPE_ARM64,
            0,
            64,
            268,
            4,
        ]
        .into_iter()
        .enumerate()
        {
            b[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        b.extend(thin());
        b
    }
    #[test]
    fn selects_arm64_and_reads_slice_relative_code() {
        for file in [thin(), fat()] {
            let image = MachO::parse(&file).unwrap();
            assert_eq!(image.base, 0x100000000);
            assert_eq!(
                image.ranges().unwrap(),
                Ranges::from([(256, 260), (260, 264)])
            );
            assert_eq!(
                image.rva_bytes(256, 4).unwrap(),
                0xd65f03c0u32.to_le_bytes()
            );
            assert!(image.rva_bytes(260, 5).is_err());
            assert_eq!(inspect(&file).unwrap()["verified"], false);
        }
    }
    #[test]
    fn malformed_images_and_function_deltas_are_refused() {
        let bytes = fat();
        for len in 0..bytes.len() {
            assert!(MachO::parse(&bytes[..len]).is_err(), "length {len}");
        }
        for (at, v) in [
            (8, macho::CPU_TYPE_ARM64),
            (36, 48),
            (40, u32::MAX),
            (28, macho::CPU_TYPE_X86_64),
        ] {
            let mut bad = bytes.clone();
            bad[at..at + 4].copy_from_slice(&v.to_be_bytes());
            assert!(MachO::parse(&bad).is_err());
        }
        for (at, v) in [
            (4, macho::CPU_TYPE_X86_64),
            (92, 1),
            (144, 100),
            (152, 240),
            (192, u32::MAX),
        ] {
            let mut bad = thin();
            put(&mut bad, at, v);
            assert!(MachO::parse(&bad).is_err());
        }
        let data = thin();
        let image = MachO::parse(&data).unwrap();
        for bad in [
            &[0x80][..],
            &[0x80, 2, 0, 1],
            &[0x80, 2, 1, 0],
            &[0x80, 2, 8, 0],
            &[0xff, 0xff, 0xff, 0xff, 16, 0],
            &[0x80, 0x82, 0, 0],
        ] {
            assert!(starts(bad, image.text().unwrap()).is_err());
        }
    }
    #[test]
    fn regular_and_compressed_pages_require_ordered_boundaries() {
        let file = thin();
        let image = MachO::parse(&file).unwrap();
        for kind in [2, 3] {
            let mut b = vec![0; 80];
            for (at, v) in [
                (0, 1),
                (20, 28),
                (24, 2),
                (28, 256),
                (32, 52),
                (40, 264),
                (52, kind),
                (56, 12 | (2 << 16)),
            ] {
                put(&mut b, at, v);
            }
            if kind == 2 {
                put(&mut b, 64, 256);
                put(&mut b, 72, 260);
            } else {
                put(&mut b, 68, 0x34000004);
            }
            assert_eq!(
                compact(&b, image.text().unwrap()).unwrap(),
                image.ranges().unwrap()
            );
            put(&mut b, if kind == 2 { 72 } else { 68 }, 0);
            assert!(compact(&b, image.text().unwrap()).is_err());
        }
    }
    #[test]
    #[ignore = "requires the pinned Vortex Studio 0.11.1 universal executable"]
    fn installed_studio() {
        let bytes = super::super::read_image(std::path::Path::new(
            "/Applications/Vortex Studio.app/Contents/MacOS/VortexStudio",
        ))
        .unwrap();
        let pin: Value =
            serde_json::from_str(include_str!("../../native-build-macos-arm64.json")).unwrap();
        let report = inspect(&bytes).unwrap();
        assert_eq!(report["file_sha256"], pin["studio_sha256"]);
        assert_eq!(report["text"]["offset"], 3968);
        assert_eq!(report["text"]["size"], 109_183_080);
        assert_eq!(report["function_starts"], 389532);
        assert_eq!(report["function_ranges"], report["function_starts"]);
        assert!(
            report["anchors"]
                .as_object()
                .unwrap()
                .values()
                .all(|a| !a.as_array().unwrap().is_empty())
        );
        assert!(report["compact_unwind"].as_u64().unwrap() > 0);
        assert!(report["eh_frame"].as_u64().unwrap() > 0);
        assert_eq!(report["static_match"], true);
        assert_eq!(report["verified"], false);
        assert_eq!(report["functions"].as_array().unwrap().len(), 43);
        assert_eq!(report["reflection"]["classes"], 143);
        let artifact = preflight(&bytes).unwrap();
        assert_eq!(
            artifact.contract_sha256,
            pin["compatibility_contract_sha256"]
        );
        assert!(artifact.bindings.len() > 3000);
        assert!(artifact.expected_registry.is_none());
        println!(
            "{} guards, {}",
            artifact.bindings.len(),
            report["reflection"]
        );
    }
}
