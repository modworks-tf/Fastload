use super::*;
use crate::check::{is_animation_only, mdl};

/// Valve's studiomdl output (TF2, December 2026) for:
///
/// ```text
/// $modelname "fastload/test_preload.mdl"
/// $includemodel "player/scout_animations.mdl"
/// $includemodel "weapons/c_models/c_scout_animations.mdl"
/// ```
const TWO_INCLUDES: &[u8] = include_bytes!("testdata/two_includes.mdl");

/// The same, for a name too long for the header's 64-byte field:
///
/// ```text
/// $modelname "fastload/a_really_long_folder_name_for_testing/and_an_even_longer_model_name_here.mdl"
/// $includemodel "player/scout_animations.mdl"
/// ```
const LONG_NAME: &[u8] = include_bytes!("testdata/long_name.mdl");

/// Compares two models, skipping the checksum (Valve's is its own hash).
fn assert_same_model(ours: &[u8], studiomdl: &[u8]) {
    assert_eq!(ours.len(), studiomdl.len(), "length");
    for (at, (a, b)) in ours.iter().zip(studiomdl).enumerate() {
        if !(OFF_CHECKSUM..OFF_CHECKSUM + 4).contains(&at) {
            assert_eq!(a, b, "byte {at} differs");
        }
    }
}

#[test]
fn matches_studiomdl() {
    let ours = include_model(
        "fastload/test_preload.mdl",
        &[
            "player/scout_animations.mdl",
            "weapons/c_models/c_scout_animations.mdl",
        ],
    )
    .unwrap();
    assert_same_model(&ours, TWO_INCLUDES);
}

#[test]
fn matches_studiomdl_with_a_long_name() {
    let ours = include_model(
        "fastload/a_really_long_folder_name_for_testing/and_an_even_longer_model_name_here.mdl",
        &["player/scout_animations.mdl"],
    )
    .unwrap();
    assert_same_model(&ours, LONG_NAME);
}

#[test]
fn fastloads_own_reader_accepts_it() {
    let model = include_model("fastload/preload", &["player/heavy_animations"]).unwrap();
    assert!(is_animation_only(&model));
    let refs = mdl::parse(&model).unwrap();
    assert!(!refs.has_meshes);
    assert!(refs.materials.is_empty());
    assert_eq!(refs.search_dirs, ["models/fastload/preload/"]);
}

#[test]
fn header_fields_are_consistent() {
    let includes = ["a.mdl", "b.mdl", "c.mdl"];
    let model = include_model("x/y.mdl", &includes).unwrap();
    let int = |at: usize| i32::from_le_bytes(model[at..at + 4].try_into().unwrap());
    let string = |at: usize| {
        let len = model[at..].iter().position(|&b| b == 0).unwrap();
        std::str::from_utf8(&model[at..at + len]).unwrap()
    };

    assert_eq!(&model[..4], b"IDST");
    assert_eq!(int(OFF_VERSION), 48);
    assert_eq!(int(OFF_LENGTH) as usize, model.len());
    assert_eq!(model.len() % 4, 0);
    assert_eq!(string(OFF_NAME), "x/y.mdl");
    assert_eq!(
        string(HEADER_LEN + int(HEADER_LEN + OFF2_NAME_INDEX) as usize),
        "x/y.mdl"
    );

    assert_eq!(int(OFF_NUM_INCLUDE_MODELS), 3);
    let table = int(OFF_INCLUDE_MODEL_INDEX) as usize;
    for (i, path) in includes.iter().enumerate() {
        let entry = table + i * INCLUDE_LEN;
        assert_eq!(string(entry + int(entry) as usize), "");
        assert_eq!(
            string(entry + int(entry + 4) as usize),
            format!("models/{path}")
        );
    }

    // The checksum is stable and covers the rest of the file.
    let mut zeroed = model.clone();
    zeroed[OFF_CHECKSUM..OFF_CHECKSUM + 4].fill(0);
    assert_eq!(int(OFF_CHECKSUM) as u32, crc32fast::hash(&zeroed));
    assert_eq!(model, include_model("x/y.mdl", &includes).unwrap());
}

#[test]
fn tidies_paths_like_a_qc() {
    let tidy = include_model(
        "fastload/test_preload.mdl",
        &["player/scout_animations.mdl"],
    );
    let messy = include_model(" fastload\\test_preload ", &["player\\scout_animations"]);
    assert_eq!(tidy.unwrap(), messy.unwrap());
}

#[test]
fn refuses_what_tf2_cant_load() {
    let err =
        |name: &str, includes: &[&str]| include_model(name, includes).unwrap_err().to_string();
    assert!(err("", &["a.mdl"]).contains("model name is empty"));
    assert!(err("x.mdl", &[]).contains("at least one model"));
    assert!(err("x.mdl", &[" "]).contains("included model is empty"));
    assert!(err("models/x.mdl", &["a.mdl"]).contains("inside the models folder"));
    assert!(err("x.mdl", &["Models\\a.mdl"]).contains("inside the models folder"));
    assert!(err("x.mdl", &["/a.mdl"]).contains("inside the models folder"));
    assert!(err("x\0.mdl", &["a.mdl"]).contains("characters"));
    assert!(err("x.mdl", &["hüt.mdl"]).contains("characters"));
}
