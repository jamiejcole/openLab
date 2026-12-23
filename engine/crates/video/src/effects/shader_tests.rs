// SPDX-License-Identifier: GPL-3.0-or-later

//! The WGSL source validated, held against the Rust numbers and layouts, and the generated
//! Metal and Direct3D texts kept current. `OPENLAB_WRITE_SHADERS=1` writes them.

use naga::back::{hlsl, msl};
use naga::valid::{Capabilities, ValidationFlags, Validator};
use naga::{Module, ResourceBinding};

use std::mem::offset_of;

use super::blend::GREY;
use super::chain::{AFFINE, KEY, POWER, SHUTTER};
use super::{BlendMode, ChainBytes, HLSL, MAX_EFFECTS, METAL, OpBytes};

const SOURCE: &str = include_str!("../../shaders/effects.wgsl");

/// The first lines of a generated text.
const HEADER: &str = "// SPDX-License-Identifier: GPL-3.0-or-later\n\
// Generated from shaders/effects.wgsl by naga; do not edit.\n\n";

/// The registers (and buffer and texture slots) of the source's four bindings: two constant
/// buffers, then two textures.
const SLOTS: [(u32, u8); 4] = [(0, 0), (1, 1), (2, 0), (3, 1)];

fn module() -> (Module, naga::valid::ModuleInfo) {
    let module = naga::front::wgsl::parse_str(SOURCE).expect("the WGSL parses");
    let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .expect("the WGSL is valid");
    (module, info)
}

fn metal(module: &Module, info: &naga::valid::ModuleInfo) -> String {
    let mut resources = msl::EntryPointResources::default();
    for (binding, slot) in SLOTS {
        let mut target = msl::BindTarget::default();
        if binding < 2 {
            target.buffer = Some(slot);
        } else {
            target.texture = Some(slot);
        }
        let at = ResourceBinding { group: 0, binding };
        resources.resources.insert(at, target);
    }
    let options = msl::Options {
        // macOS 12 has 2.4.
        lang_version: (2, 0),
        fake_missing_bindings: false,
        per_entry_point_map: (module.entry_points.iter())
            .map(|e| (e.name.clone(), resources.clone()))
            .collect(),
        ..msl::Options::default()
    };
    let (text, _) = msl::write_string(module, info, &options, &msl::PipelineOptions::default())
        .expect("the Metal text");
    text
}

fn direct3d(module: &Module, info: &naga::valid::ModuleInfo) -> String {
    let mut options = hlsl::Options {
        shader_model: hlsl::ShaderModel::V5_0,
        fake_missing_bindings: false,
        ..hlsl::Options::default()
    };
    for (binding, register) in SLOTS {
        let target = hlsl::BindTarget {
            register: register.into(),
            ..hlsl::BindTarget::default()
        };
        let at = ResourceBinding { group: 0, binding };
        options.binding_map.insert(at, target);
    }
    let mut text = String::new();
    let pipeline = hlsl::PipelineOptions::default();
    let reflection = hlsl::Writer::new(&mut text, &options, &pipeline)
        .write(module, info, None)
        .expect("the Direct3D text");
    // The entry points keep their names.
    let names: Vec<String> = (reflection.entry_point_names.into_iter())
        .map(|n| n.expect("an entry point"))
        .collect();
    assert_eq!(names, ["effects_vertex", "effects_fragment"]);
    text
}

#[test]
fn the_generated_texts_are_current() {
    let (module, info) = module();
    for (name, checked_in, made) in [
        ("effects.metal", METAL, metal(&module, &info)),
        ("effects.hlsl", HLSL, direct3d(&module, &info)),
    ] {
        let made = format!("{HEADER}{made}");
        if std::env::var_os("OPENLAB_WRITE_SHADERS").is_some() {
            let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/shaders/generated/");
            std::fs::write(format!("{dir}{name}"), made).expect("written");
        } else {
            // Line by line: a checkout may have changed the line ends.
            assert!(
                checked_in.lines().eq(made.lines()),
                "shaders/generated/{name} is out of date: run this test with OPENLAB_WRITE_SHADERS=1"
            );
        }
    }
}

/// The value of the source's integer constant `name`.
fn constant(module: &Module, name: &str) -> i64 {
    let (_, c) = (module.constants.iter())
        .find(|(_, c)| c.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no constant {name}"));
    match module.global_expressions[c.init] {
        naga::Expression::Literal(naga::Literal::I32(v)) => v.into(),
        naga::Expression::Literal(naga::Literal::U32(v)) => v.into(),
        ref other => panic!("{name} is {other:?}"),
    }
}

#[test]
fn the_shader_numbers_its_modes_and_lays_its_bytes_out_as_rust_does() {
    let (module, _) = module();
    for mode in BlendMode::ALL {
        // `ColorBurn` is `MODE_COLOR_BURN`.
        let mut name = String::from("MODE");
        for c in format!("{mode:?}").chars() {
            if c.is_ascii_uppercase() {
                name.push('_');
            }
            name.push(c.to_ascii_uppercase());
        }
        assert_eq!(constant(&module, &name), mode as i64, "{name}");
    }
    assert_eq!(constant(&module, "MAX_OPS"), MAX_EFFECTS as i64);
    let grey = (module.constants.iter())
        .find(|(_, c)| c.name.as_deref() == Some("GREY"))
        .map(|(_, c)| &module.global_expressions[c.init]);
    assert!(matches!(
        grey,
        Some(naga::Expression::Literal(naga::Literal::F32(v))) if *v == GREY
    ));
    for (name, code) in [
        ("OP_AFFINE", AFFINE),
        ("OP_POWER", POWER),
        ("OP_KEY", KEY),
        ("OP_SHUTTER", SHUTTER),
    ] {
        assert_eq!(constant(&module, name) as f32, code, "{name}");
    }
    // A struct's size and its members' offsets: two members of one type swapped keep the size.
    let layout = |name: &str| {
        let (_, ty) = (module.types.iter())
            .find(|(_, t)| t.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("no struct {name}"));
        match &ty.inner {
            naga::TypeInner::Struct { span, members } => {
                let members: Vec<(&str, usize)> = (members.iter())
                    .map(|m| (m.name.as_deref().unwrap_or(""), m.offset as usize))
                    .collect();
                (*span as usize, members)
            }
            _ => panic!("{name} is no struct"),
        }
    };
    assert_eq!(
        layout("Op"),
        (
            size_of::<OpBytes>(),
            vec![
                ("head", offset_of!(OpBytes, head)),
                ("a", offset_of!(OpBytes, a)),
                ("b", offset_of!(OpBytes, b)),
                ("c", offset_of!(OpBytes, c)),
            ]
        )
    );
    assert_eq!(
        layout("Effects"),
        (
            size_of::<ChainBytes>(),
            vec![
                ("count", offset_of!(ChainBytes, count)),
                ("mode", offset_of!(ChainBytes, mode)),
                ("origin", offset_of!(ChainBytes, origin)),
                ("ops", offset_of!(ChainBytes, ops)),
            ]
        )
    );
    // The plain draw's quad (112 bytes), then `covers` and `edge`.
    assert_eq!(
        layout("Quad"),
        (
            128,
            vec![
                ("pos", 0),
                ("uv", 64),
                ("opacity", 96),
                ("smoothed", 100),
                ("colour", 104),
                ("pad", 108),
                ("covers", 112),
                ("edge", 120),
            ]
        )
    );
}
