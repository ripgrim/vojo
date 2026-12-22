//! Approval covers the representations exchanged by Vojo and Studio, not
//! equivalence of Studio's renderer, scheduler, or other native-owned internals.
//! Each producer/consumer below is matched as a complete decoded function;
//! field offsets, sizes, discriminants and calling sequences remain invariant.
use super::Verified;
use anyhow::{Result, ensure};
use serde_json::{Value, json};

struct Contract {
    name: &'static str,
    layout: &'static str,
    ownership: &'static str,
    guards: &'static [&'static str],
}
const CONTRACTS: &[Contract] = &[
    Contract {
        name: "string24",
        layout: "cap@0,pointer@8,byte_length@16;24 bytes",
        ownership: "cap=0 borrowed; cloned before retention; transferred buffers use Studio heap and native drop",
        guards: &[
            "allocate",
            "drop_string",
            "abi_source_write",
            "abi_source_read",
            "abi_value_clone",
            "abi_value_drop",
        ],
    },
    Contract {
        name: "property_value48",
        layout: "48 bytes aligned16; tags0,1,2,3,4,6,7,8; Parent saved tag255 converts to native Rc tag15",
        ownership: "borrowed inputs cloned; returned owned strings and Rc values dropped by native functions",
        guards: &[
            "abi_saved_value",
            "abi_value_clone",
            "abi_value_drop",
            "get_property",
            "set_property",
            "drop_property",
            "abi_getter_dispatch",
            "abi_setter_dispatch",
        ],
    },
    Contract {
        name: "creation",
        layout: "closure40; property entry80; class String24; parent u64",
        ownership: "Studio consumes the transferred property vector; class and parent remain borrowed",
        guards: &[
            "create_instance",
            "abi_create_inner",
            "abi_class_lookup",
            "abi_construct",
            "abi_construct_context",
            "abi_construct_dispatch",
            "abi_factory_dispatch",
            "drop_result",
        ],
    },
    Contract {
        name: "property_result64",
        layout: "closure24; result64; success discriminator0; Value@16; error@8",
        ownership: "native drop on both success and rejection; result scratch remains Vojo-owned",
        guards: &[
            "get_property",
            "set_property",
            "drop_property",
            "abi_property_set",
            "abi_parent_wrapper",
            "abi_parent",
        ],
    },
    Contract {
        name: "source_resolution_result56",
        layout: "result56; success tag-1; unavailable tag-2; String or Rc pair@8",
        ownership: "borrowed source bytes copied before return; Rc pair scoped to the temporary native context",
        guards: &[
            "read_source",
            "write_source",
            "resolve_instance",
            "drop_resolved",
            "drop_result",
            "abi_resolve_inner",
            "abi_rc_release",
            "abi_rc_drop_body",
            "abi_source_set",
            "abi_source_dispatch",
        ],
    },
    Contract {
        name: "hierarchy",
        layout: "closure24; private HashSet32; row56 with String@0,id@24,class pointer@32,length@40,depth@48",
        ownership: "per-row owned names and vector released; class names borrowed; context never retained",
        guards: &[
            "read_tree",
            "tree_inner",
            "abi_tree_walk",
            "abi_tree_row",
            "abi_tree_name",
            "drop_string",
            "empty_collapsed_set",
            "data/empty_controls",
        ],
    },
    Contract {
        name: "output",
        layout: "history cap@0,pointer@8,head@16,len@24,revision@32; row112,String@24,severity@104",
        ownership: "String24 consumed by append; growth and eviction use native ownership paths",
        guards: &[
            "append_output",
            "abi_output_reserve",
            "abi_output_evict",
            "abi_output_grow",
            "allocate",
            "drop_string",
        ],
    },
    Contract {
        name: "scoped_hooks",
        layout: "editor entry args6/7 yield handle/dirty; dirty byte@24,revision@8; Output R9 fields0,16,24,36",
        ownership: "use only during native callback on its thread; factory argument7 remains zero on guarded construction path",
        guards: &[
            "editor_frame",
            "output_frame",
            "tree_inner",
            "abi_construct_dispatch",
            "abi_factory_dispatch",
        ],
    },
];

pub(super) fn approve(
    verified: &Verified,
    failures: &Value,
    output: &Value,
    image_reads: usize,
    registry: &Value,
) -> Result<Value> {
    for contract in CONTRACTS {
        for name in contract.guards {
            ensure!(
                verified
                    .bindings
                    .get(*name)
                    .is_some_and(|b| !b.pattern.is_empty()),
                "Unverified {} boundary: {name}",
                contract.name
            );
        }
    }
    let mac = cfg!(target_os = "macos");
    if mac {
        super::arm64_profile::validate_registry(verified, registry)?;
        for key in [
            "data/string_vtable",
            "metadata/ImageButton/property/Image",
            "source/Script",
            "source/LocalScript",
            "source/ModuleScript",
        ] {
            ensure!(
                verified.bindings.contains_key(key),
                "Missing Mac selector: {key}"
            );
        }
    } else {
        // The other result and Image getter branches are now direct code,
        // checked by the complete function and reflected callback guards.
        for name in ["abi_saved_value", "abi_value_drop"] {
            ensure!(
                verified.bindings.contains_key(&format!("table/{name}")),
                "Missing boundary dispatch selector: {name}"
            );
        }
    }
    for name in [
        "resolution_rejected",
        "property_read_rejected",
        "property_write_rejected",
        "creation_rejected",
        "canaries_intact",
    ] {
        ensure!(
            failures[name] == true,
            "Native error/ownership proof failed: {name}"
        );
    }
    ensure!(
        output["appends"] == 2003
            && output["history_count"] == 2000
            && output["oldest_verified"] == true,
        "Output ownership proof incomplete"
    );
    ensure!(image_reads == 2, "Image return-value proof incomplete");
    let reference: Value =
        serde_json::from_str(include_str!("../../compatibility/reflection-family.json"))?;
    let classes = registry["classes"]
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("Missing class registry proof"))?;
    ensure!(
        mac || reference["registry"]["classes"]
            .as_object()
            .is_some_and(|r| r.keys().eq(classes.keys())),
        "Hierarchy class coverage changed"
    );
    for (class, descriptor) in classes {
        for property in descriptor["properties"]
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("Missing hierarchy selectors"))?
            .keys()
        {
            ensure!(
                verified
                    .bindings
                    .contains_key(&format!("metadata/{class}/property/{property}")),
                "Unverified hierarchy selector: {class}.{property}"
            );
        }
    }
    Ok(
        json!({"approved":true,"scope":"vojo_native_abi_boundary","platform":if mac {"macos_arm64"}else{"windows_x86_64"},
        "contracts":CONTRACTS.iter().map(|c|json!({"name":c.name,"layout":if mac{c.layout.replace("Output R9","Output x3")}else{c.layout.to_string()},"ownership":c.ownership,"guards":c.guards})).collect::<Vec<_>>(),
        "dynamic_selectors":["registry Name/Truss","descriptor ancestry and destruction hooks","property getter/setter","script source cast and TypeId","instance destructor and layout"],
        "engine_internal_equivalence_claimed":false}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn evidence_cannot_approve_without_the_boundary_guards() {
        let empty = Verified {
            abi: String::new(),
            file_sha256: String::new(),
            contract_sha256: String::new(),
            bindings: Default::default(),
            locators: Default::default(),
            expected_registry: None,
        };
        assert!(approve(&empty, &json!({}), &json!({}), 2, &json!({})).is_err());
    }
}
