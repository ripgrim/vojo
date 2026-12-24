use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kiln"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn place_selection_is_scoped_and_non_destructive() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut xml = br#"<roblox version="4"><Item class="Workspace"><Properties><string name="Name">Workspace</string></Properties>
    <Item class="Part"><Properties><string name="Name">Door</string></Properties></Item>
    <Item class="Model"><Properties><string name="Name">Shop</string></Properties>
    <Item class="Part"><Properties><string name="Name">Door</string></Properties>
    <Item class="Script"><Properties><ProtectedString name="Source"><![CDATA[SECRET]]></ProtectedString></Properties></Item>
    </Item></Item></Item></roblox>"#.to_vec();
    // Older exports can have non-UTF-8 bytes in script source.
    let offset = xml.windows(6).position(|s| s == b"SECRET").unwrap();
    xml.insert(offset, 0xff);
    fs::write(root.join("Place.rbxlx"), &xml).unwrap();
    let convert = |args: &[&str]| run(root, &[&["Place.rbxlx"][..], args].concat());
    for name in ["Door", "Missing"] {
        assert!(!convert(&["--select", name]).status.success());
        assert!(!root.join("Place.vrtx").exists());
    }
    let args = ["--select", "Workspace/Shop/Door"];
    let out = convert(&args);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let path = root.join("Place.vrtx");
    let bytes = fs::read(&path).unwrap();
    assert_eq!(&bytes[..5], b"VRTX\x0a");
    let payload = zstd::decode_all(&bytes[5..]).unwrap();
    let text = String::from_utf8_lossy(&payload);
    assert!(text.contains("Door") && text.contains("Workspace"));
    assert!(!text.contains("Shop") && !text.contains("Script") && !text.contains("SECRET"));
    assert!(!convert(&[]).status.success());
    assert!(
        !convert(&["--force", "--select", "Missing"])
            .status
            .success()
    );
    assert_eq!(bytes, fs::read(&path).unwrap());
    assert!(convert(&["--force"]).status.success());
    assert_ne!(bytes, fs::read(&path).unwrap());
    assert_eq!(xml, fs::read(root.join("Place.rbxlx")).unwrap());
}

#[test]
fn mesh_boxes_are_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("Mesh.rbxmx"),r#"<roblox version="4"><Item class="MeshPart"><Properties><string name="Name">Box</string></Properties></Item></roblox>"#).unwrap();
    assert!(!run(root, &["Mesh.rbxmx"]).status.success());
    assert!(!root.join("Mesh.vrtx").exists());
    assert!(
        run(root, &["Mesh.rbxmx", "--bounds", "-o", "Box.rblx"])
            .status
            .success()
    );
    assert!(
        fs::read(root.join("Box.rblx"))
            .unwrap()
            .starts_with(b"VRTX\x0a")
    );
}
