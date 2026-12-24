//! Translate Roblox geometry into an importable Vortex Studio selection.
use crate::vrtx::{self, Row, Value};
use anyhow::{Context, Result, bail, ensure};
use rbx_dom_weak::{
    Instance, WeakDom,
    types::{CFrame, Color3, Matrix3, Variant, Vector3},
    ustr,
};
use rbx_reflection_database::get_bundled;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
};

#[derive(clap::Args, Default, PartialEq)]
pub struct Options {
    /// Output selection (defaults to INPUT with .vrtx extension)
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Only convert a unique instance name or full path, e.g. Workspace/Garage/Door
    #[arg(long, value_name = "NAME_OR_PATH")]
    select: Option<String>,
    /// Approximate meshes and solid operations with oriented boxes
    #[arg(long)]
    bounds: bool,
    /// Replace an existing output selection
    #[arg(long)]
    force: bool,
}

fn load(path: &Path) -> Result<WeakDom> {
    let mut input = BufReader::new(File::open(path)?);
    let db = get_bundled();
    if input.fill_buf()?.starts_with(b"<roblox!") {
        Ok(rbx_binary::Deserializer::new()
            .reflection_database(db)
            .deserialize(input)?)
    } else {
        // Some older places contain non-UTF-8 bytes in script CDATA. Those
        // scripts are never exported. Report replacement rather than failing the whole map.
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        let xml = String::from_utf8_lossy(&bytes);
        if matches!(xml, std::borrow::Cow::Owned(_)) {
            eprintln!("Replaced invalid UTF-8 in the XML input. Check imported names.");
        }
        Ok(rbx_xml::from_reader(
            xml.as_bytes(),
            rbx_xml::DecodeOptions::new()
                .reflection_database(db)
                .property_behavior(rbx_xml::DecodePropertyBehavior::ReadUnknown),
        )?)
    }
}

fn choose<'a>(dom: &'a WeakDom, path: Option<&str>) -> Result<Vec<&'a Instance>> {
    let roots = dom
        .root()
        .children()
        .iter()
        .filter_map(|r| dom.get_by_ref(*r));
    let Some(path) = path else {
        return Ok(match roots.clone().find(|r| r.class == "Workspace") {
            Some(workspace) => vec![workspace],
            None => roots.collect(),
        });
    };
    let path = path.trim_matches('/');
    ensure!(!path.is_empty(), "Empty --select path");
    let matches: Vec<_> = if path.contains('/') {
        let mut parents = vec![dom.root()];
        for name in path.split('/') {
            parents = parents
                .into_iter()
                .flat_map(|p| p.children())
                .filter_map(|r| dom.get_by_ref(*r))
                .filter(|p| p.name == name)
                .collect();
        }
        parents
    } else {
        dom.descendants()
            .filter(|p| p.name == path && p.referent() != dom.root_ref())
            .collect()
    };
    ensure!(
        !matches.is_empty(),
        "No instance named {path:?}. Use a name or a path starting at Workspace."
    );
    ensure!(
        matches.len() == 1,
        "Ambiguous selection {path:?} ({} matches). Specify the full path or export the model separately.",
        matches.len()
    );
    Ok(matches)
}

// The XML and binary readers canonicalize properties such as size and Color3uint8.
fn property<'a>(item: &'a Instance, key: &str) -> Option<&'a Variant> {
    item.properties.get(&ustr(key)).or_else(|| {
        let db = get_bundled();
        db.find_default_property(db.classes.get(item.class.as_str())?, key)
    })
}

fn token(item: &Instance, key: &str) -> Option<u32> {
    match property(item, key)? {
        Variant::Enum(e) => Some(e.to_u32()),
        Variant::Int32(v) => Some(*v as u32),
        _ => None,
    }
}

fn transform(item: &Instance) -> CFrame {
    if let Some(Variant::CFrame(cf)) = item.properties.get(&ustr("CFrame")) {
        return *cf;
    }
    // Minimal XML exports can provide Position and Orientation separately.
    let mut cf = CFrame::identity();
    if let Some(Variant::Vector3(p)) = item.properties.get(&ustr("Position")) {
        cf.position = *p;
    }
    if let Some(Variant::Vector3(r)) = item.properties.get(&ustr("Orientation")) {
        // Roblox Orientation uses Y-X-Z Euler angles in degrees.
        let (sx, cx) = r.x.to_radians().sin_cos();
        let (sy, cy) = r.y.to_radians().sin_cos();
        let (sz, cz) = r.z.to_radians().sin_cos();
        cf.orientation = Matrix3::new(
            Vector3::new(cy * cz + sy * sx * sz, sy * sx * cz - cy * sz, sy * cx),
            Vector3::new(cx * sz, cx * cz, -sx),
            Vector3::new(cy * sx * sz - sy * cz, sy * sz + cy * sx * cz, cy * cx),
        );
    }
    cf
}

// Roblox stores matrix rows. VRTX stores the quaternion as x, y, z, w.
// Choose the largest diagonal term to stay stable at half turns.
fn frame(cf: CFrame) -> Result<Value<'static>> {
    let p = cf.position;
    let pos = [p.x, p.y, p.z];
    let m = cf.orientation;
    if m == Matrix3::identity() {
        return Ok(Value::Frame(pos, None));
    }
    let (a, b, c) = (m.x, m.y, m.z);
    let candidates = [
        [1. + a.x - b.y - c.z, a.y + b.x, a.z + c.x, c.y - b.z],
        [a.y + b.x, 1. - a.x + b.y - c.z, b.z + c.y, a.z - c.x],
        [a.z + c.x, b.z + c.y, 1. - a.x - b.y + c.z, b.x - a.y],
        [c.y - b.z, a.z - c.x, b.x - a.y, 1. + a.x + b.y + c.z],
    ];
    let i = (0..4)
        .max_by(|&i, &j| candidates[i][i].total_cmp(&candidates[j][j]))
        .unwrap();
    let q = candidates[i];
    let len = q.iter().map(|n| n * n).sum::<f32>().sqrt();
    let det = a.x * (b.y * c.z - b.z * c.y) - a.y * (b.x * c.z - b.z * c.x)
        + a.z * (b.x * c.y - b.y * c.x);
    ensure!(
        len.is_finite() && len > 0. && (det - 1.).abs() < 0.01,
        "Invalid rotation matrix"
    );
    Ok(Value::Frame(pos, Some(q.map(|n| n / len))))
}

fn color(c: Color3) -> Value<'static> {
    Value::Color([c.r, c.g, c.b])
}
fn vector(v: Vector3) -> Value<'static> {
    Value::Vector([v.x, v.y, v.z])
}

fn value(v: &Variant) -> Result<Option<Value<'_>>> {
    Ok(Some(match v {
        Variant::Bool(b) => Value::Bool(*b),
        Variant::Float32(n) => Value::Number((*n).into()),
        Variant::Float64(n) => Value::Number(*n),
        Variant::Int32(n) => Value::Number((*n).into()),
        Variant::String(s) => Value::Text(s),
        Variant::Color3(c) => color(*c),
        Variant::Color3uint8(c) => color((*c).into()),
        Variant::BrickColor(c) => color(c.to_color3uint8().into()),
        Variant::Vector3(v) => vector(*v),
        Variant::CFrame(cf) => frame(*cf)?,
        _ => return Ok(None),
    }))
}

#[derive(Default)]
struct Selection<'a> {
    rows: Vec<Row<'a>>,
    warnings: BTreeMap<String, usize>,
    parts: usize,
    bounds: bool,
}

impl<'a> Selection<'a> {
    fn warn(&mut self, message: String) {
        *self.warnings.entry(message).or_default() += 1;
    }

    fn material(&mut self, id: u32) -> &'static str {
        let name = get_bundled().enums["Material"]
            .items
            .iter()
            .find_map(|(name, &v)| (v == id).then_some(*name))
            .unwrap_or("Unknown");
        let mapped = match name {
            "Plastic" | "Neon" | "Wood" | "Concrete" | "Brick" | "DiamondPlate" | "Metal"
            | "Grass" | "Sand" | "Ice" | "Glass" | "ForceField" | "Water" | "Carpet" => {
                return name;
            }
            "SmoothPlastic" => return "Smooth",
            "WoodPlanks" | "Cardboard" => "Wood",
            "CorrodedMetal" | "Foil" => "Metal",
            "LeafyGrass" => "Grass",
            "Fabric" => "Carpet",
            "Sandstone" | "Ground" | "Mud" => "Sand",
            "Glacier" => "Ice",
            "Asphalt" | "Slate" | "Rock" | "Pavement" | "Cobblestone" | "Granite" | "Limestone"
            | "Basalt" | "Pebble" => "Concrete",
            "Marble" | "CeramicTiles" => "Smooth",
            _ => "Plastic",
        };
        self.warn(format!("material {name} ({id}) -> {mapped}"));
        mapped
    }

    fn part(&mut self, item: &'a Instance, row: &mut Row<'a>) -> Result<()> {
        let shape = match item.class.as_str() {
            "WedgePart" => "Wedge",
            "CornerWedgePart" => "CornerWedge",
            "Part" => match token(item, "Shape").unwrap_or(1) {
                0 => "Ball",
                1 => "Block",
                2 => "Cylinder",
                3 => "Wedge",
                4 => "CornerWedge",
                n => bail!("Unsupported Part.Shape {n}"),
            },
            _ => "Block",
        };
        let material = self.material(token(item, "Material").unwrap_or(256));
        row.props.push(("Shape", Value::Enum("PartType", shape)));
        row.props
            .push(("Material", Value::Enum("Material", material)));
        let Some(Variant::Vector3(size)) = property(item, "Size") else {
            bail!("Missing Size")
        };
        ensure!(size.x > 0. && size.y > 0. && size.z > 0., "Invalid Size");
        row.props.push(("Size", vector(*size)));
        row.props.push(("CFrame", frame(transform(item))?));
        for key in [
            "Color",
            "Anchored",
            "CanCollide",
            "CanTouch",
            "CanQuery",
            "CastShadow",
            "Locked",
            "Massless",
            "Transparency",
        ] {
            if let Some(v) = property(item, key)
                && let Some(v) = value(v)?
            {
                row.props.push((key, v));
            }
        }
        for key in [
            "TopSurface",
            "BottomSurface",
            "FrontSurface",
            "BackSurface",
            "LeftSurface",
            "RightSurface",
        ] {
            let surface = match token(item, key).unwrap_or(0) {
                3 => "Studs",
                4 => "Inlet",
                0 | 10 => "Smooth",
                id => {
                    self.warn(format!("surface {id} -> Smooth"));
                    "Smooth"
                }
            };
            row.props.push((key, Value::Enum("SurfaceType", surface)));
        }
        self.parts += 1;
        Ok(())
    }

    fn visit(
        &mut self,
        dom: &'a WeakDom,
        item: &'a Instance,
        parent: usize,
        depth: usize,
    ) -> Result<()> {
        ensure!(depth <= 256, "Roblox hierarchy too deep");
        let class = item.class.as_str();
        let next = match class {
            "Workspace" => None,
            "Model" | "Folder" => Some(class),
            "Part" | "WedgePart" | "CornerWedgePart" => Some("Part"),
            "SpawnLocation" => Some("SpawnLocation"),
            "Seat" | "VehicleSeat" | "TrussPart" => {
                self.warn(format!("{class} -> plain Part"));
                Some("Part")
            }
            "MeshPart" | "UnionOperation" | "PartOperation" | "IntersectOperation"
                if self.bounds =>
            {
                self.warn(format!("{class} -> bounding box"));
                Some("Part")
            }
            "PointLight" | "SpotLight"
                if matches!(self.rows[parent].class, "Part" | "SpawnLocation") =>
            {
                Some(class)
            }
            _ => {
                self.warn(format!("skipped {class}"));
                None
            }
        };
        let before = self.parts;
        let index = self.rows.len();
        if let Some(target) = next {
            ensure!(
                index < 100_000,
                "Selection exceeds 100,000 instances. Use --select."
            );
            let mut row = Row {
                class: target,
                parent,
                ..Default::default()
            };
            row.props.push(("Name", Value::Text(&item.name)));
            if matches!(target, "Part" | "SpawnLocation") {
                self.part(item, &mut row)
                    .with_context(|| format!("Cannot convert {class} {:?}", item.name))?;
            } else if matches!(target, "PointLight" | "SpotLight") {
                for key in [
                    "Color",
                    "Enabled",
                    "Brightness",
                    "Range",
                    "Shadows",
                    "Angle",
                ] {
                    if let Some(v) = property(item, key)
                        && let Some(v) = value(v)?
                    {
                        row.props.push((key, v));
                    }
                }
                if target == "SpotLight"
                    && let Some(id) = token(item, "Face")
                    && let Some(&face) =
                        ["Right", "Top", "Back", "Left", "Bottom", "Front"].get(id as usize)
                {
                    row.props.push(("Face", Value::Enum("NormalId", face)));
                }
            }
            if let Some(Variant::Attributes(attrs)) = item.properties.get(&ustr("Attributes")) {
                for (name, v) in attrs.iter() {
                    if let Some(v) = value(v)? {
                        row.attrs.push((name, v));
                    } else {
                        self.warn("skipped unsupported attribute".into());
                    }
                }
            }
            self.rows.push(row);
        }
        let owner = if next.is_some() { index } else { parent };
        for child in item.children() {
            self.visit(
                dom,
                dom.get_by_ref(*child).context("Invalid child")?,
                owner,
                depth + 1,
            )?;
        }
        if before == self.parts && matches!(class, "Model" | "Folder") {
            self.rows.truncate(index);
        }
        Ok(())
    }
}

fn collect<'a>(dom: &'a WeakDom, opts: &Options) -> Result<Selection<'a>> {
    let mut selection = Selection {
        bounds: opts.bounds,
        ..Default::default()
    };
    selection.rows.push(Row {
        class: "Workspace",
        ..Default::default()
    });
    for item in choose(dom, opts.select.as_deref())? {
        selection.visit(dom, item, 0, 0)?;
    }
    Ok(selection)
}

pub fn convert(input: &Path, opts: Options, release: bool) -> Result<()> {
    let ext = |p: &Path| {
        p.extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    ensure!(
        matches!(ext(input).as_str(), "rbxlx" | "rbxmx" | "rbxl" | "rbxm"),
        "Expected a Roblox place (.rbxlx/.rbxl) or model (.rbxmx/.rbxm)"
    );
    let output = opts
        .output
        .clone()
        .unwrap_or_else(|| input.with_extension("vrtx"));
    ensure!(
        matches!(ext(&output).as_str(), "vrtx" | "rblx"),
        "Choose a .vrtx output for Vortex Studio"
    );
    if ext(&output) == "rblx" {
        eprintln!("Writing VRTX data. Use a .vrtx filename for Vortex Studio import.");
    }
    ensure!(
        opts.force || !output.try_exists()?,
        "{} exists. Choose another -o path or pass --force.",
        output.display()
    );
    let dom = load(input).with_context(|| format!("Cannot decode {}", input.display()))?;
    let selection = collect(&dom, &opts)?;
    if !selection.warnings.is_empty() {
        let summary = selection
            .warnings
            .iter()
            .map(|(msg, n)| format!("{n}x {msg}"))
            .collect::<Vec<_>>();
        eprintln!("Conversion notes: {}", summary.join(", "));
    }
    ensure!(
        selection.parts > 0,
        "No convertible parts. For mesh or union placeholders, pass --bounds."
    );
    let bytes = vrtx::selection(&selection.rows, release)?;
    let dir = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&bytes)?;
    if opts.force {
        file.persist(&output)?;
    } else {
        file.persist_noclobber(&output)?;
    }
    println!(
        "{} part{}, {} bytes -> {}",
        selection.parts,
        if selection.parts == 1 { "" } else { "s" },
        bytes.len(),
        output.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn field<'a>(row: &'a Row<'a>, name: &str) -> &'a Value<'a> {
        &row.props.iter().find(|(k, _)| *k == name).unwrap().1
    }

    #[test]
    fn model_round_trips_through_binary_and_xml() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Garage.rbxmx");
        fs::write(&path, include_bytes!("../tests/Garage.rbxmx")).unwrap();
        let xml = load(&path).unwrap();
        let binary = path.with_extension("rbxm");
        rbx_binary::to_writer(File::create(&binary).unwrap(), &xml, xml.root().children()).unwrap();
        for dom in [xml, load(&binary).unwrap()] {
            let selection = collect(&dom, &Options::default()).unwrap();
            assert_eq!(selection.parts, 2);
            let rows = &selection.rows;
            assert_eq!(
                rows.iter().map(|r| (r.class, r.parent)).collect::<Vec<_>>(),
                [
                    ("Workspace", 0),
                    ("Model", 0),
                    ("Part", 1),
                    ("PointLight", 2),
                    ("Part", 1)
                ]
            );
            let door = &rows[2];
            assert!(matches!(field(door, "Name"), Value::Text("Door")));
            assert!(matches!(
                field(door, "Material"),
                Value::Enum("Material", "Metal")
            ));
            assert!(matches!(field(door, "Size"), Value::Vector([6., 10., 1.])));
            assert!(matches!(field(door, "Anchored"), Value::Bool(true)));
            assert!(matches!(field(door, "CanCollide"), Value::Bool(false)));
            let Value::Frame(pos, Some(q)) = field(door, "CFrame") else {
                panic!()
            };
            assert_eq!(*pos, [4., 5., -7.]);
            assert!((q[1] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5 && q[1] == q[3]);
            assert!(matches!(
                field(&rows[4], "Shape"),
                Value::Enum("PartType", "Wedge")
            ));
            assert!(
                matches!(field(&rows[4],"Color"),Value::Color([r,_,_]) if (*r-196./255.).abs()<1e-5)
            );
        }
    }

    #[test]
    fn half_turns_and_orientation_fallback() {
        let xml = r#"<roblox version="4"><Item class="Part"><Properties>
        <Vector3 name="Position"><X>-1</X><Y>2</Y><Z>3</Z></Vector3>
        <Vector3 name="Orientation"><X>0</X><Y>180</Y><Z>0</Z></Vector3>
        </Properties></Item></roblox>"#;
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("test.rbxmx");
        fs::write(&input, xml).unwrap();
        let dom = load(&input).unwrap();
        let sel = collect(&dom, &Options::default()).unwrap();
        let Value::Frame(pos, Some(q)) = field(&sel.rows[1], "CFrame") else {
            panic!()
        };
        assert_eq!(*pos, [-1., 2., 3.]);
        assert!((q[1].abs() - 1.).abs() < 1e-5);
    }
}
