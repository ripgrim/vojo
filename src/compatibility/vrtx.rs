//! Independent, bounded VRTX v10 reader for disposable verification artifacts.
//! It does not call Studio or reuse the native bridge's readers.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io::Read};

const LIMIT: usize = 8 * 1024 * 1024;
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).context("VRTX length overflow")?;
        let bytes = self.bytes.get(self.pos..end).context("Truncated VRTX")?;
        self.pos = end;
        Ok(bytes)
    }
    fn varint(&mut self) -> Result<u64> {
        let mut value = 0u64;
        for shift in (0..70).step_by(7) {
            let byte = self.take(1)?[0];
            ensure!(shift < 63 || byte <= 1, "VRTX integer overflow");
            value |= ((byte & 127) as u64) << shift;
            if byte < 128 {
                return Ok(value);
            }
        }
        bail!("VRTX integer overflow")
    }
    fn count(&mut self) -> Result<usize> {
        let n = self.varint()?;
        ensure!(n <= 100_000, "VRTX collection exceeds limit");
        Ok(n as usize)
    }
    fn text(&mut self) -> Result<String> {
        let n = self.varint()?;
        ensure!(n <= LIMIT as u64, "VRTX string exceeds limit");
        Ok(std::str::from_utf8(self.take(n as usize)?)?.to_owned())
    }
    fn intern(&mut self, strings: &[String]) -> Result<String> {
        let n = self.varint()?;
        Ok(strings
            .get(usize::try_from(n)?)
            .context("Invalid VRTX string reference")?
            .clone())
    }
    fn float(&mut self) -> Result<Value> {
        let value = f32::from_le_bytes(self.take(4)?.try_into()?);
        ensure!(value.is_finite(), "Non-finite VRTX number");
        Ok(json!(value as f64))
    }
    fn signed(&mut self) -> Result<i64> {
        let v = self.varint()?;
        Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
    }
    fn properties(&mut self, strings: &[String]) -> Result<BTreeMap<String, Value>> {
        let mut values = BTreeMap::new();
        for _ in 0..self.count()? {
            let name = self.intern(strings)?;
            let tag = self.take(1)?[0];
            let value = match tag {
                0 => json!(false),
                1 => json!(true),
                2 => json!(self.signed()?),
                3 => {
                    let n = f64::from_le_bytes(self.take(8)?.try_into()?);
                    ensure!(n.is_finite(), "Non-finite VRTX number");
                    json!(n)
                }
                4 => json!(self.text()?),
                5 => json!(self.intern(strings)?),
                6..=10 => {
                    let n = match tag {
                        7 => 2,
                        8 => 7,
                        _ => 3,
                    };
                    let v = (0..n).map(|_| self.float()).collect::<Result<Vec<_>>>()?;
                    json!(v)
                }
                11 | 12 => {
                    let mut v = Vec::new();
                    for _ in 0..if tag == 11 { 1 } else { 2 } {
                        v.push(self.float()?);
                        v.push(json!(self.signed()?));
                    }
                    json!(v)
                }
                14 => json!([self.intern(strings)?, self.intern(strings)?]),
                _ => bail!("Unsupported VRTX tag {tag}"),
            };
            ensure!(
                values.insert(name.clone(), value.clone()).is_none(),
                "Duplicate VRTX property"
            );
            // Compact CFrame tag 9 is a translation with identity rotation.
            if name == "CFrame" && tag == 9 {
                ensure!(
                    values.insert("Position".into(), value).is_none(),
                    "Duplicate transform"
                );
            }
        }
        Ok(values)
    }
}

#[derive(Debug)]
pub(super) struct Row {
    pub class: String,
    pub properties: BTreeMap<String, Value>,
}

pub(super) fn decode(blob: &[u8]) -> Result<BTreeMap<String, Row>> {
    ensure!(
        blob.len() <= LIMIT && blob.get(..5) == Some(b"VRTX\x0a"),
        "Expected bounded VRTX v10 file"
    );
    let mut decoder = zstd::stream::read::Decoder::new(&blob[5..])?;
    decoder.window_log_max(23)?;
    let mut payload = Vec::new();
    decoder.take(LIMIT as u64 + 1).read_to_end(&mut payload)?;
    ensure!(payload.len() <= LIMIT, "Decompressed VRTX exceeds limit");
    parse(&payload)
}

fn parse(payload: &[u8]) -> Result<BTreeMap<String, Row>> {
    let mut r = Reader {
        bytes: payload,
        pos: 0,
    };
    let count = r.count()?;
    let strings = (0..count).map(|_| r.text()).collect::<Result<Vec<_>>>()?;
    let count = r.count()?;
    let mut paths: Vec<String> = Vec::new();
    let mut rows = BTreeMap::new();
    for i in 0..count {
        let class = r.intern(&strings)?;
        let delta = r.varint()?;
        ensure!(delta <= i as u64, "Invalid VRTX parent");
        let properties = r.properties(&strings)?;
        let _attributes = r.properties(&strings)?;
        let name = properties
            .get("Name")
            .and_then(Value::as_str)
            .unwrap_or(&class);
        ensure!(
            !name.is_empty() && !name.contains('/'),
            "Ambiguous VRTX path"
        );
        let path = if delta == 0 {
            name.to_owned()
        } else {
            format!("{}/{}", paths[i - delta as usize], name)
        };
        ensure!(path.len() <= 16384, "VRTX hierarchy exceeds limit");
        paths.push(path.clone());
        ensure!(
            rows.insert(path, Row { class, properties }).is_none(),
            "Duplicate VRTX path"
        );
    }
    ensure!(r.pos == payload.len(), "Trailing VRTX data");
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_lengths_parents_and_payloads_fail_closed() {
        for bytes in [
            vec![],
            vec![0xff; 11],
            vec![1, 2, b'A'],
            vec![1, 1, b'A', 1, 0, 1, 0, 0],
            vec![0, 0, 1],
        ] {
            assert!(parse(&bytes).is_err());
        }
        assert!(decode(b"VRTX\x0afoo").is_err());
    }
    #[test]
    fn independently_reads_the_seed_fixture() {
        let rows = decode(include_bytes!("../../tests/fixtures/compatibility.vrtx")).unwrap();
        assert_eq!(
            rows.values()
                .filter(|r| ["Script", "LocalScript", "ModuleScript"].contains(&r.class.as_str()))
                .count(),
            8
        );
        assert!(
            rows["ReplicatedStorage/RootProbe"].properties["Source"]
                .as_str()
                .unwrap()
                .contains("INITIAL")
        );
    }
}
