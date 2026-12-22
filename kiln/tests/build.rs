use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
};

fn write(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}
fn build(root: &Path, success: bool) {
    let out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .arg(root)
        .arg("--release")
        .output()
        .unwrap();
    assert_eq!(
        out.status.success(),
        success,
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
fn project() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "kiln.toml", "name='Demo'");
    write(
        d.path(),
        "src/ReplicatedStorage/Nested/init.luau",
        "return {}",
    );
    write(
        d.path(),
        "src/ReplicatedStorage/Nested/Child.lua",
        "return 42",
    );
    d
}

#[test]
fn deterministic_vrtx_and_failures_leave_last_output_intact() {
    let d = project();
    let root = d.path();
    build(root, true);
    let output = root.join("dist/Demo.vrtx");
    let original = fs::read(&output).unwrap();
    assert_eq!(&original[..5], b"VRTX\x0a");
    let data = zstd::bulk::decompress(&original[5..], 1024).unwrap();
    assert!(data.windows(9).any(|w| w == b"return 42"));
    build(root, true);
    assert_eq!(fs::read(&output).unwrap(), original);
    write(root, "src/ReplicatedStorage/Nested.luau", "return false");
    build(root, false);
    write(root, "kiln.toml", "name='../outside'");
    build(root, false);
    assert_eq!(fs::read(output).unwrap(), original);
}

#[test]
fn package_cache_and_error_recovery() {
    let d = project();
    let root = d.path();
    write(
        root,
        "kiln.toml",
        r#"
name='Demo'
[bundle]
directory='deps'
target='ReplicatedStorage/Lib'
[bundle.entries]
Widget='@pkg/widget'
"#,
    );
    write(root, "deps/widget/package.json", r#"{"main":"./init.lua"}"#);
    write(
        root,
        "deps/widget/init.lua",
        r#"-- require("missing")
local s = 'require("missing")'
return require(script.Parent["Other"])"#,
    );
    write(root, "deps/widget/Other.luau", "return 1");
    write(root, "deps/widget/Unused.luau", "return require(dynamic)");
    let mut child = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .arg("--vojo")
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut request = || -> Value {
        writeln!(child.stdin.as_mut().unwrap(), "snapshot").unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let first = request();
    assert_eq!(first[0]["path"], "ReplicatedStorage/Lib");
    let chunk = first[1]["source"].as_str().unwrap();
    assert!(chunk.contains(r#"require("widget/Other.luau")"#) && chunk.contains("return 1"));
    assert!(chunk.contains(r#"'require("missing")'"#));
    assert!(!chunk.contains("Unused"));
    assert!(request().is_null());
    write(
        root,
        "deps/widget/Other.luau",
        "return require('../../../outside')",
    );
    assert!(request()["error"].as_str().unwrap().contains("escaped"));
    write(root, "deps/widget/Other.luau", "return 1234");
    let next = request();
    assert!(next[0].is_null());
    assert!(next[1]["source"].as_str().unwrap().contains("return 1234"));
    assert!(next[2].is_null());
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
}

#[test]
fn map_matches_editor_paths_and_script_classes() {
    let d = project();
    let root = d.path();
    write(root, "kiln.toml", "name='Demo'\nsourcemap=true");
    write(
        root,
        "luaux.toml",
        "[build]\nin='src'\nout='.compiled'\nexclude=['Ignored.luaux']",
    );
    write(
        root,
        "src/StarterPlayerScripts/Main.client.luaux",
        "local React = require(script.Parent.React)\nreturn <Frame />",
    );
    write(
        root,
        "src/StarterPlayerScripts/Ignored.luaux",
        "return <Frame>",
    );
    build(root, true);
    let map = fs::read_to_string(root.join("sourcemap.json")).unwrap();
    assert!(map.contains(".compiled/StarterPlayerScripts/Main.client.luau"));
    assert!(map.contains("LocalScript") && map.contains("src/ReplicatedStorage/Nested/init.luau"));
    assert!(!map.contains("Ignored"));
}

#[test]
fn arrows_compile_in_jsx_and_recover_in_vojo() {
    let d = project();
    let root = d.path();
    let file = "src/ReplicatedStorage/App.luaux";
    let source = r#"local React = require(script.Parent.React)
const Button = (p: {name: string}) => (
    <TextButton Text={p.name} Activated={() => {
        const { name: title } = p
        let [label, id] = getLabel(title)
        print(label)
    }} />
)
local render = item => <Button name={item.name} />
return render"#;
    write(root, file, source);
    write(root, "src/ReplicatedStorage/Plain.luau", "return '() => 2'");
    build(root, true);
    let mut child = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .arg(root)
        .arg("--vojo")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut snapshot = || -> Value {
        writeln!(child.stdin.as_mut().unwrap(), "snapshot").unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let all = snapshot();
    let app = all[0]["source"].as_str().unwrap();
    assert!(app.contains("function(p: {name: string})"));
    assert!(app.contains("[React.Event.Activated] = function()"));
    assert!(app.contains("React.createElement(Button,"));
    assert!(app.contains("local title = __kiln0.name"));
    assert!(!app.contains("=>"));
    assert!(app.contains("local Button") && app.contains("local label, id = getLabel(title)"));
    assert_eq!(app.lines().count(), source.lines().count());
    assert_eq!(all[3]["source"], "return '() => 2'");
    write(
        root,
        file,
        "local React = require(script.Parent.React)\nreturn <TextButton Activated={() => } />",
    );
    let bad = snapshot();
    assert!(
        bad["error"]
            .as_str()
            .unwrap()
            .contains("App.luaux:2:34: expected an expression"),
        "{bad}"
    );
    write(root, file, "const n = 0\nreturn () => { n += 1 }");
    let err = snapshot();
    assert!(
        err["error"]
            .as_str()
            .unwrap()
            .contains("App.luaux:2:16: cannot reassign const 'n'"),
        "{err}"
    );
    write(root, file, "const [n, setN] = hook()\nsetN = nil");
    let err = snapshot();
    assert!(
        err["error"]
            .as_str()
            .unwrap()
            .contains("App.luaux:2:1: cannot reassign const 'setN'"),
        "{err}"
    );
    write(
        root,
        file,
        "let [n, setN] = hook()\nreturn (value: number) => value * 2",
    );
    assert!(
        snapshot()[0]["source"]
            .as_str()
            .unwrap()
            .contains("value * 2 end")
    );
    assert!(snapshot().is_null());
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
}
