//! Reads the material names from a Source `.mdl` header. Every offset is
//! bounds-checked, so a damaged model is reported instead of crashing.

/// Header field offsets in `studiohdr_t` (MDL versions 44 to 49).
const ID: &[u8; 4] = b"IDST";
const VERSION: usize = 4;
const NUM_BODYPARTS: usize = 232;
const NUM_TEXTURES: usize = 204;
const TEXTURE_INDEX: usize = 208;
const NUM_CDTEXTURES: usize = 212;
const CDTEXTURE_INDEX: usize = 216;
const HEADER_LEN: usize = 240;
/// The `$includemodel` table, further into the header.
const NUM_INCLUDE_MODELS: usize = 336;
const INCLUDE_MODEL_INDEX: usize = 340;
/// Size of one `mstudiomodelgroup_t`: a label offset, then a name offset.
const INCLUDE_STRIDE: usize = 8;
/// Size of one `mstudiotexture_t`.
const TEXTURE_STRIDE: usize = 64;
/// More than any real model has; guards against garbage counts.
const MAX_ENTRIES: usize = 4096;

/// What a model needs.
#[derive(Debug, PartialEq, Eq)]
pub struct ModelRefs {
    /// Material names, relative to one of `search_dirs`.
    pub materials: Vec<String>,
    /// `$cdmaterials` folders, relative to `materials/`, each ending in `/`
    /// (or empty for the root).
    pub search_dirs: Vec<String>,
    /// Whether the model has meshes (and so needs `.vvd`/`.vtx` files).
    /// Animation-only models have none.
    pub has_meshes: bool,
    /// Models this one loads with `$includemodel`, as `models/….mdl`.
    pub includes: Vec<String>,
}

impl ModelRefs {
    /// Every `materials/…vmt` path the engine would try for `material`.
    pub fn candidates<'a>(&'a self, material: &'a str) -> impl Iterator<Item = String> + 'a {
        self.search_dirs.iter().map(move |dir| {
            format!(
                "materials/{}.vmt",
                resolve_dots(&format!("{dir}{material}"))
            )
        })
    }
}

pub fn parse(bytes: &[u8]) -> Result<ModelRefs, String> {
    if bytes.len() < HEADER_LEN || &bytes[..4] != ID {
        return Err("isn't a Source model file".into());
    }
    let version = read_i32(bytes, VERSION)?;
    if !(44..=49).contains(&version) {
        return Err(format!(
            "uses model version {version}, which TF2 can't load"
        ));
    }

    let count = |at: usize| -> Result<usize, String> {
        let n = read_i32(bytes, at)?;
        usize::try_from(n)
            .ok()
            .filter(|&n| n <= MAX_ENTRIES)
            .ok_or_else(|| "has a damaged header".to_owned())
    };
    let offset = |at: usize| -> Result<usize, String> {
        usize::try_from(read_i32(bytes, at)?).map_err(|_| "has a damaged header".to_owned())
    };

    let mut materials = Vec::new();
    let textures_at = offset(TEXTURE_INDEX)?;
    for i in 0..count(NUM_TEXTURES)? {
        let entry = textures_at + i * TEXTURE_STRIDE;
        let name_offset = read_i32(bytes, entry)?;
        let name_at = entry
            .checked_add_signed(name_offset as isize)
            .ok_or("has a damaged texture table")?;
        materials.push(normalize(&read_cstr(bytes, name_at)?));
    }

    let mut search_dirs = Vec::new();
    let dirs_at = offset(CDTEXTURE_INDEX)?;
    for i in 0..count(NUM_CDTEXTURES)? {
        let at = offset(dirs_at + i * 4)?;
        let mut dir = normalize(&read_cstr(bytes, at)?);
        if !dir.is_empty() && !dir.ends_with('/') {
            dir.push('/');
        }
        search_dirs.push(dir);
    }
    if search_dirs.is_empty() {
        search_dirs.push(String::new());
    }

    // Older or cut-down headers end before the include table.
    let mut includes = Vec::new();
    if bytes.len() >= INCLUDE_MODEL_INDEX + 4 {
        let includes_at = offset(INCLUDE_MODEL_INDEX)?;
        for i in 0..count(NUM_INCLUDE_MODELS)? {
            let entry = includes_at + i * INCLUDE_STRIDE;
            let name_offset = read_i32(bytes, entry + 4)?;
            let name_at = entry
                .checked_add_signed(name_offset as isize)
                .ok_or("has a damaged include table")?;
            includes.push(model_path(&read_cstr(bytes, name_at)?));
        }
    }

    Ok(ModelRefs {
        has_meshes: count(NUM_BODYPARTS)? > 0 && !materials.is_empty(),
        materials,
        search_dirs,
        includes,
    })
}

/// Applies `..` and `.` segments, as the engine does when it opens the file.
fn resolve_dots(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

/// Whether a model header (its first 240 bytes are enough) describes a model
/// with no meshes, like TF2's animation files. False for anything that isn't
/// a valid model header.
pub fn is_animation_only(header: &[u8]) -> bool {
    if header.len() < HEADER_LEN || &header[..4] != ID {
        return false;
    }
    let bodyparts = read_i32(header, NUM_BODYPARTS).unwrap_or(0);
    let textures = read_i32(header, NUM_TEXTURES).unwrap_or(0);
    bodyparts == 0 || textures == 0
}

/// A model path as the engine finds it: `models/….mdl`, lowercase. Valve's
/// compiler stores `models/` in front; `.qc` files often leave it out.
pub fn model_path(name: &str) -> String {
    let name = normalize(name);
    if name.starts_with("models/") {
        name
    } else {
        format!("models/{name}")
    }
}

fn normalize(s: &str) -> String {
    let s = s.replace('\\', "/").to_ascii_lowercase();
    s.trim_start_matches('/').to_owned()
}

fn read_i32(bytes: &[u8], at: usize) -> Result<i32, String> {
    bytes
        .get(at..at + 4)
        .map(|b| i32::from_le_bytes(b.try_into().unwrap()))
        .ok_or_else(|| "ends early".to_owned())
}

fn read_cstr(bytes: &[u8], at: usize) -> Result<String, String> {
    let rest = bytes.get(at..).ok_or("has a name outside the file")?;
    let len = rest
        .iter()
        .position(|&b| b == 0)
        .ok_or("has an unterminated name")?;
    Ok(String::from_utf8_lossy(&rest[..len]).into_owned())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A minimal model header with the given materials and folders.
    pub fn fake_mdl(materials: &[&str], dirs: &[&str], bodyparts: i32) -> Vec<u8> {
        fake_mdl_including(materials, dirs, bodyparts, &[])
    }

    /// The same, also including other models with `$includemodel`.
    pub fn fake_mdl_including(
        materials: &[&str],
        dirs: &[&str],
        bodyparts: i32,
        includes: &[&str],
    ) -> Vec<u8> {
        // The whole v48 header, so the include table is in it.
        let mut b = vec![0u8; 408];
        b[..4].copy_from_slice(ID);
        let put =
            |b: &mut Vec<u8>, at: usize, v: i32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(&mut b, VERSION, 48);
        put(&mut b, NUM_BODYPARTS, bodyparts);

        let textures_at = b.len();
        b.resize(textures_at + materials.len() * TEXTURE_STRIDE, 0);
        let dirs_at = b.len();
        b.resize(dirs_at + dirs.len() * 4, 0);
        for (i, name) in materials.iter().enumerate() {
            let entry = textures_at + i * TEXTURE_STRIDE;
            let name_at = b.len();
            b.extend_from_slice(name.as_bytes());
            b.push(0);
            put(&mut b, entry, (name_at - entry) as i32);
        }
        for (i, dir) in dirs.iter().enumerate() {
            let at = b.len();
            b.extend_from_slice(dir.as_bytes());
            b.push(0);
            put(&mut b, dirs_at + i * 4, at as i32);
        }
        put(&mut b, NUM_TEXTURES, materials.len() as i32);
        put(&mut b, TEXTURE_INDEX, textures_at as i32);
        put(&mut b, NUM_CDTEXTURES, dirs.len() as i32);
        put(&mut b, CDTEXTURE_INDEX, dirs_at as i32);

        let includes_at = b.len();
        b.resize(includes_at + includes.len() * INCLUDE_STRIDE, 0);
        for (i, name) in includes.iter().enumerate() {
            let entry = includes_at + i * INCLUDE_STRIDE;
            let name_at = b.len();
            b.extend_from_slice(name.as_bytes());
            b.push(0);
            put(&mut b, entry + 4, (name_at - entry) as i32);
        }
        put(&mut b, NUM_INCLUDE_MODELS, includes.len() as i32);
        put(&mut b, INCLUDE_MODEL_INDEX, includes_at as i32);
        b
    }

    #[test]
    fn reads_included_models() {
        let mdl = fake_mdl_including(
            &[],
            &[],
            0,
            &[
                "models/weapons/c_models/Animations/sniper/huntsman.mdl",
                r"player\pose.mdl",
            ],
        );
        assert_eq!(
            parse(&mdl).unwrap().includes,
            [
                "models/weapons/c_models/animations/sniper/huntsman.mdl",
                "models/player/pose.mdl"
            ]
        );
    }

    /// Fastload's own include models, checked against studiomdl's output.
    #[test]
    fn reads_the_includes_fastload_writes() {
        let mdl =
            crate::mdl::include_model("fastload/x.mdl", &["player/scout_animations.mdl"]).unwrap();
        assert_eq!(
            parse(&mdl).unwrap().includes,
            ["models/player/scout_animations.mdl"]
        );
    }

    #[test]
    fn reads_materials_and_folders() {
        let mdl = fake_mdl(
            &["Hat", "hat_band"],
            &["models\\player\\items\\scout\\", "models/shared"],
            1,
        );
        let refs = parse(&mdl).unwrap();
        assert_eq!(refs.materials, ["hat", "hat_band"]);
        assert_eq!(
            refs.search_dirs,
            ["models/player/items/scout/", "models/shared/"]
        );
        assert!(refs.has_meshes);
        assert_eq!(
            refs.candidates("hat").collect::<Vec<_>>(),
            [
                "materials/models/player/items/scout/hat.vmt",
                "materials/models/shared/hat.vmt"
            ]
        );
    }

    #[test]
    fn animation_only_models_have_no_meshes() {
        let refs = parse(&fake_mdl(&[], &[], 0)).unwrap();
        assert!(!refs.has_meshes);
        assert_eq!(refs.search_dirs, [""]);
    }

    #[test]
    fn reports_damage_instead_of_crashing() {
        assert!(parse(b"not a model").is_err());
        let mut wrong_version = fake_mdl(&["a"], &["x/"], 1);
        wrong_version[VERSION..VERSION + 4].copy_from_slice(&53i32.to_le_bytes());
        assert!(parse(&wrong_version).unwrap_err().contains("version 53"));

        let mut huge_count = fake_mdl(&["a"], &["x/"], 1);
        huge_count[NUM_TEXTURES..NUM_TEXTURES + 4].copy_from_slice(&i32::MAX.to_le_bytes());
        assert!(parse(&huge_count).is_err());

        let mut bad_offset = fake_mdl(&["a"], &["x/"], 1);
        bad_offset[TEXTURE_INDEX..TEXTURE_INDEX + 4].copy_from_slice(&1_000_000i32.to_le_bytes());
        assert!(parse(&bad_offset).is_err());

        let truncated = &fake_mdl(&["a"], &["x/"], 1)[..HEADER_LEN + 10];
        assert!(parse(truncated).is_err());
    }
}
