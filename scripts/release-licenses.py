"""Collect notices for both binaries, once per crate version on this platform."""
import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

# License texts missing from the archive or not detected by cargo-bundle-licenses.
TEXTS = {
    ("blake3", "1.8.9"): ("CC0-1.0", "blake3-CC0.txt"),
    ("profiling", "1.0.18"): ("MIT", "profiling-MIT.txt"),
    ("profiling-procmacros", "1.0.18"): ("MIT", "profiling-MIT.txt"),
    ("rbx_binary", "3.1.0"): ("MIT", "rbx-dom-MIT.txt"),
    ("rbx_dom_weak", "4.3.0"): ("MIT", "rbx-dom-MIT.txt"),
    ("rbx_reflection", "7.0.1"): ("MIT", "rbx-dom-MIT.txt"),
    ("rbx_reflection_database", "3.0.2+roblox-751"): ("MIT", "rbx-dom-MIT.txt"),
    ("rbx_types", "3.2.0"): ("MIT", "rbx-dom-MIT.txt"),
    ("rbx_xml", "3.1.0"): ("MIT", "rbx-dom-MIT.txt"),
    ("xml-rs", "1.0.0"): ("MIT", "xml-rs-MIT.txt"),
    ("iced-x86", "1.21.0"): ("MIT", "iced-x86-MIT.txt"),
    ("yaxpeax-arm", "0.5.0"): ("0BSD", "yaxpeax-arm-0BSD.txt"),
    ("objc2-core-foundation", "0.3.2"): ("MIT", "objc2-MIT.txt"),
    ("objc2-io-kit", "0.3.2"): ("MIT", "objc2-MIT.txt"),
    ("full_moon", "2.2.0"): ("MPL-2.0", "full-moon-MPL-2.0.txt"),
    ("full_moon_derive", "0.11.0"): ("MPL-2.0", "full-moon-MPL-2.0.txt"),
    ("luaux", "0.2.0"): ("MIT", "luaux-MIT.txt"),
}


def dependencies(root, target):
    graph = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--filter-platform", target, "--format-version", "1"],
        cwd=root,
    ))
    nodes = {n["id"]: n for n in graph["resolve"]["nodes"]}
    seen = set()
    pending = [graph["resolve"]["root"]]
    while pending:
        node = pending.pop()
        if node in seen:
            continue
        seen.add(node)
        for dep in nodes[node]["deps"]:
            if any(k["kind"] is None for k in dep["dep_kinds"]):
                pending.append(dep["pkg"])
    return {(p["name"], p["version"]) for p in graph["packages"]
            if p["id"] in seen and p["id"] != graph["resolve"]["root"]}


def bundle(target, output):
    libraries = {}
    with tempfile.TemporaryDirectory() as temp:
        for root in (ROOT, ROOT / "kiln"):
            included = dependencies(root, target)
            path = Path(temp) / (root.name + ".json")
            subprocess.run(["cargo", "bundle-licenses", "--format", "json", "--output", path],
                           cwd=root, check=True)
            for dep in json.loads(path.read_bytes())["third_party_libraries"]:
                key = dep["package_name"], dep["package_version"]
                if key not in included or key in libraries:
                    continue
                if key in TEXTS:
                    license_id, filename = TEXTS[key]
                    text = (ROOT / "licenses" / filename).read_text(encoding="utf-8")
                    dep["licenses"] = [{"license": license_id, "text": text}]
                if not any(entry.get("text") and "NOT FOUND" not in entry["text"]
                           for entry in dep["licenses"]):
                    sys.exit(f"Missing license text for {key}")
                libraries[key] = dep
            missing = included - libraries.keys()
            if missing or not included:
                sys.exit(f"Incomplete dependency notices for {root}: {sorted(missing)}")
    output.write_text(json.dumps({
        "root_name": "vojo and kiln",
        "third_party_libraries": [libraries[key] for key in sorted(libraries)],
    }, indent=2), encoding="utf-8")


if __name__ == "__main__":
    bundle(sys.argv[1], Path(sys.argv[2]))
