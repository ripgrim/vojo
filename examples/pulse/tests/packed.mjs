import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { zstdDecompressSync } from "node:zlib";

// Read only the script tree Kiln emits. Fail if the wire format changes.
export function readPlace(file) {
  const bytes = readFileSync(file);
  assert.equal(bytes.toString("ascii", 0, 5), "VRTX\n");
  const data = zstdDecompressSync(bytes.subarray(5), { maxOutputLength: 8 << 20 });
  let cursor = 0;
  function number() {
    let value = 0;
    for (let shift = 0; shift < 32; shift += 7) {
      const b = data.readUInt8(cursor++);
      value += (b & 127) * 2 ** shift;
      if (b < 128) return value;
    }
    throw new Error("Invalid VRTX integer");
  }
  function text() {
    const length = number();
    const start = cursor;
    cursor += length;
    assert.ok(cursor <= data.length);
    return data.toString("utf8", start, cursor);
  }
  const strings = Array.from({ length: number() }, text);
  const rows = [];
  for (let count = number(); count > 0; count--) {
    const cls = strings[number()];
    const delta = number();
    const parent = delta ? rows[rows.length - delta].path : "";
    const props = {};
    for (let n = number(); n > 0; n--) {
      const key = strings[number()];
      assert.ok(key === "Name" || key === "Source");
      assert.equal(number(), 4);
      props[key] = text();
    }
    assert.equal(number(), 0);
    const name = props.Name ?? cls;
    const path = parent ? parent + "/" + name : name;
    rows.push({ path, parent, cls, name, source: props.Source });
  }
  assert.equal(cursor, data.length);
  return rows;
}

export function play(rows) {
  const fixture = name => readFileSync(join(import.meta.dirname, name), "utf8");
  const chunks = [fixture("host.luau")];
  for (const { path, parent, cls, name, source } of rows) {
    const args = [path, parent, cls, name].map(s => JSON.stringify(s)).join(", ");
    chunks.push("add(" + args + ", function(script, require)", source ?? "", "end)");
  }
  chunks.push(fixture("play.luau"));
  withScript(chunks.join("\n"), file => execFileSync("luau", [file], { stdio: "inherit" }));
}

export function withScript(source, run) {
  const dir = mkdtempSync(join(tmpdir(), "pulse-test-"));
  const file = join(dir, "integration.luau");
  try {
    writeFileSync(file, source);
    return run(file);
  } finally {
    rmSync(file, { force: true });
    rmdirSync(dir);
  }
}

if (import.meta.main) play(readPlace(new URL("../dist/Pulse.vrtx", import.meta.url)));
