//! Just enough of Valve's KeyValues text format to find which textures and
//! materials a `.vmt` refers to.

/// What a material refers to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MaterialRefs {
    /// (parameter, texture path relative to `materials/`, no extension).
    pub textures: Vec<(String, String)>,
    /// A `patch` material's `include`, relative to `materials/`, no extension.
    pub include: Option<String>,
    /// Every value in the file that could name a texture or material,
    /// normalized like the paths above. Used to tell whether a file is used
    /// at all: a texture can be named by a proxy variable (`"$mytex" "a/b"`
    /// copied into `$basetexture`), a war paint's `texture` or
    /// `groups`, or a parameter no list here knows about.
    pub mentions: Vec<String>,
    /// The shader, lowercase, like `vertexlitgeneric`.
    pub shader: String,
    /// Whether it's drawn `$additive`, adding its colour to what's behind.
    pub additive: bool,
}

/// One change to a texture a material names: the parameter is taken out,
/// or set to another texture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextureEdit {
    /// Lowercase, without a condition (`$bumpmap`, not `ldr?$bumpmap`).
    pub param: String,
    /// The texture it names now, normalized like [`MaterialRefs::textures`].
    pub texture: String,
    /// `None` takes the parameter out; `Some` sets it to that texture.
    pub to: Option<String>,
}

/// Why a `.vmt` couldn't be read.
#[derive(Debug, PartialEq, Eq)]
pub enum VmtError {
    NotText,
    NoShader,
    Unbalanced,
}

impl std::fmt::Display for VmtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            VmtError::NotText => "isn't a text file",
            VmtError::NoShader => "doesn't start with a shader name and {",
            VmtError::Unbalanced => "has unmatched { or }",
        })
    }
}

/// Parameters whose value is a texture, besides any parameter ending in "texture".
const TEXTURE_PARAMS: &[&str] = &[
    "$bumpmap",
    "$bumpmap2",
    "$normalmap",
    "$normalmap2",
    "$detail",
    "$detail1",
    "$detail2",
    "$envmap",
    "$envmapmask",
    "$envmapmask2",
    "$iris",
    "$dudvmap",
    "$flowmap",
    "$sheenmap",
    "$sheenmapmask",
    "$parallaxmap",
    "$basetexture2",
    "$texture2",
    "$selfillummask",
    "$bumpmask",
    // Wrinkle maps on player faces.
    "$compress",
    "$stretch",
    "$bumpcompress",
    "$bumpstretch",
    "$bumpwrinkle",
    // Pyrovision.
    "$colorbar",
    "$canvas",
    "$vignette_tile",
    // Rarer shaders.
    "$brightness",
    "$texture1",
    "$texture3",
    "$basetexture3",
    "$basetexture4",
    "$glassenvmap",
];

/// A parameter without its condition, which TF2 checks before using it:
/// `srgb?$basetexture`, `ldr?$envmap`, `gpu>=2?$detail` and so on.
fn strip_condition(key: &str) -> &str {
    key.rsplit_once('?').map_or(key, |(_, key)| key)
}

/// Whether a value could be a file path, as opposed to a number, a vector
/// like `[1 1 1]`, a shader name or a `$variable`.
fn could_be_path(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('$')
        && !value.starts_with('[')
        && !value.starts_with('{')
        && value.bytes().any(|b| b.is_ascii_alphabetic())
        && value.parse::<f64>().is_err()
}

/// Whether a (lowercase) VMT parameter holds a texture path.
pub(crate) fn is_texture_param(key: &str) -> bool {
    key.starts_with('$') && (key.ends_with("texture") || TEXTURE_PARAMS.contains(&key))
}

/// Texture values that are engine built-ins rather than files.
fn is_builtin(value: &str) -> bool {
    value.is_empty()
        || value == "env_cubemap"
        || value.starts_with("_rt_")
        || value.contains("/_rt_")
        || value.parse::<f64>().is_ok()
}

/// Normalizes a path value the way TF2 reads it: lowercase, `/`
/// separators, no leading slash, no `materials/` prefix and no extension.
///
/// TF2 drops whatever extension the path has, not just the expected one,
/// so `"$basetexture" "models/items/blue.vmt"` loads `blue.vtf`.
pub fn normalize_ref(value: &str) -> String {
    let mut v = value.trim().replace('\\', "/").to_ascii_lowercase();
    while v.starts_with('/') {
        v.remove(0);
    }
    if let Some(rest) = v.strip_prefix("materials/") {
        v = rest.to_owned();
    }
    if let Some(dot) = v.rfind('.')
        && !v[dot..].contains('/')
    {
        v.truncate(dot);
    }
    v
}

/// Reads a material the way TF2 does, which is more forgiving than strict
/// KeyValues: TF2 reads bytes, so text in another encoding (Valve's own demo
/// parrots have Windows-1251 Russian comments) is fine, and blocks still
/// open at the end of the file count as closed.
pub fn parse(bytes: &[u8]) -> Result<MaterialRefs, VmtError> {
    // Some tools write a UTF-8 byte order mark.
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    // UTF-16 isn't something TF2 reads as a material.
    if bytes.starts_with(b"\xFF\xFE") || bytes.starts_with(b"\xFE\xFF") {
        return Err(VmtError::NotText);
    }
    // Braces, quotes and the ASCII names TF2 looks for read the same in any
    // encoding, so other bytes only need to survive as something.
    let text = String::from_utf8_lossy(bytes);
    let tokens = tokenize(&text);

    // A shader name, then the opening brace.
    match tokens.as_slice() {
        [Token::Word(_), Token::Open, ..] => {}
        _ => return Err(VmtError::NoShader),
    }

    let mut refs = MaterialRefs::default();
    if let Token::Word(shader) = &tokens[0] {
        refs.shader = shader.to_ascii_lowercase();
    }
    let mut depth = 0i32;
    let mut i = 1;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Open => depth += 1,
            Token::Close => {
                depth -= 1;
                if depth < 0 {
                    return Err(VmtError::Unbalanced);
                }
            }
            Token::Word(key) => {
                if let Some(Token::Word(value)) = tokens.get(i + 1) {
                    let key = key.to_ascii_lowercase();
                    let key = strip_condition(&key).to_owned();
                    if could_be_path(value.trim()) {
                        refs.mentions.push(normalize_ref(value));
                    }
                    if is_texture_param(&key) {
                        let path = normalize_ref(value);
                        if !is_builtin(&path) {
                            refs.textures.push((key, path));
                        }
                    } else if key == "include" {
                        refs.include = Some(normalize_ref(value));
                    } else if key == "$additive" {
                        refs.additive = value.trim() != "0";
                    }
                    i += 1;
                }
            }
        }
        i += 1;
    }
    // A block left open at the end (`depth > 0`) is fine: TF2 keeps what it
    // read. Only a `}` with nothing to close is a problem.
    Ok(refs)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Token {
    Word(String),
    Open,
    Close,
}

pub(crate) fn tokenize(text: &str) -> Vec<Token> {
    tokenize_spans(text).into_iter().map(|(t, _)| t).collect()
}

/// Like [`tokenize`], with where each token is in `text` (quotes included).
fn tokenize_spans(text: &str) -> Vec<(Token, std::ops::Range<usize>)> {
    let mut tokens = Vec::new();
    let mut i = 0;
    while let Some(c) = text[i..].chars().next() {
        let start = i;
        match c {
            c if c.is_whitespace() => i += c.len_utf8(),
            '{' => {
                i += 1;
                tokens.push((Token::Open, start..i));
            }
            '}' => {
                i += 1;
                tokens.push((Token::Close, start..i));
            }
            '/' if text[i + 1..].starts_with('/') => {
                i = text[i..].find('\n').map_or(text.len(), |n| i + n + 1);
            }
            '"' => {
                let close = text[i + 1..].find('"').map_or(text.len(), |n| i + 1 + n);
                i = (close + 1).min(text.len());
                tokens.push((Token::Word(text[start + 1..close].to_owned()), start..i));
            }
            _ => {
                i = text[i..]
                    .find(|c: char| c.is_whitespace() || matches!(c, '{' | '}' | '"'))
                    .map_or(text.len(), |n| i + n);
                tokens.push((Token::Word(text[start..i].to_owned()), start..i));
            }
        }
    }
    tokens
}

/// Applies `edits` to a material's text and leaves the rest as it was. A
/// parameter taken out takes its line with it when nothing else but a
/// comment is on it.
/// Returns `None` when no parameter matched.
pub fn edit_textures(text: &str, edits: &[TextureEdit]) -> Option<String> {
    let tokens = tokenize_spans(text);
    // (range to replace, replacement), in order.
    let mut changes: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let mut i = 1;
    while i < tokens.len() {
        if let (Token::Word(key), Some((Token::Word(value), value_span))) =
            (&tokens[i].0, tokens.get(i + 1))
        {
            let key = key.to_ascii_lowercase();
            let key = strip_condition(&key);
            let texture = normalize_ref(value);
            if let Some(edit) = edits
                .iter()
                .find(|e| e.param == key && e.texture == texture)
            {
                match &edit.to {
                    Some(to) => changes.push((value_span.clone(), format!("\"{to}\""))),
                    None => {
                        let mut range = tokens[i].1.start..value_span.end;
                        let line_start = text[..range.start].rfind('\n').map_or(0, |n| n + 1);
                        let line_end = text[range.end..]
                            .find('\n')
                            .map_or(text.len(), |n| range.end + n + 1);
                        // A comment after it goes too.
                        let rest = text[range.end..line_end].trim();
                        if text[line_start..range.start].trim().is_empty()
                            && (rest.is_empty() || rest.starts_with("//"))
                        {
                            range = line_start..line_end;
                        }
                        changes.push((range, String::new()));
                    }
                }
            }
            i += 1;
        }
        i += 1;
    }
    if changes.is_empty() {
        return None;
    }
    let mut out = text.to_owned();
    for (range, with) in changes.iter().rev() {
        out.replace_range(range.clone(), with);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_take_out_or_swap_textures_and_leave_the_rest() {
        let text = "\"UnlitGeneric\"\r\n{\r\n\t\"$basetexture\"\t\"Effects/hexagon_1\"\r\n\t\"$bumpmap\" \"a/missing.vtf\" // gone\r\n\t\"$additive\"\t1\r\n\t$detail detail/keep\r\n}\r\n";
        let refs = parse(text.as_bytes()).unwrap();
        assert_eq!(refs.shader, "unlitgeneric");
        assert!(refs.additive);

        let swap = TextureEdit {
            param: "$basetexture".into(),
            texture: "effects/hexagon_1".into(),
            to: Some("cable/black".into()),
        };
        let drop = TextureEdit {
            param: "$bumpmap".into(),
            texture: "a/missing".into(),
            to: None,
        };
        let out = edit_textures(text, &[swap, drop]).unwrap();
        assert_eq!(
            out,
            "\"UnlitGeneric\"\r\n{\r\n\t\"$basetexture\"\t\"cable/black\"\r\n\t\"$additive\"\t1\r\n\t$detail detail/keep\r\n}\r\n"
        );
        let refs = parse(out.as_bytes()).unwrap();
        assert_eq!(
            refs.textures,
            [
                ("$basetexture".to_owned(), "cable/black".to_owned()),
                ("$detail".to_owned(), "detail/keep".to_owned())
            ]
        );

        // Nothing to change.
        let other = TextureEdit {
            param: "$detail".into(),
            texture: "detail/other".into(),
            to: None,
        };
        assert_eq!(edit_textures(text, &[other]), None);

        // Something else on the line stays.
        let inline = "\"VertexLitGeneric\" { \"$basetexture\" \"x/y\" \"$bumpmap\" \"x/n\" }";
        let drop = TextureEdit {
            param: "$bumpmap".into(),
            texture: "x/n".into(),
            to: None,
        };
        assert_eq!(
            edit_textures(inline, &[drop]).unwrap(),
            "\"VertexLitGeneric\" { \"$basetexture\" \"x/y\"  }"
        );
    }

    #[test]
    fn any_extension_is_dropped_like_tf2_does() {
        let vmt = br#""VertexlitGeneric" { "$basetexture" "models/items/blue.vmt" "$detail" "detail/noise.VTF" "$bumpmap" "models/v1.2/normal" }"#;
        let refs = parse(vmt).unwrap();
        let textures: Vec<_> = refs.textures.iter().map(|(_, t)| t.as_str()).collect();
        // A dot in a folder name isn't an extension.
        assert_eq!(
            textures,
            ["models/items/blue", "detail/noise", "models/v1.2/normal"]
        );
    }

    #[test]
    fn finds_texture_parameters() {
        let vmt = br#"
            "VertexLitGeneric"
            {
                "$basetexture" "models\player\items\Scout\hat.vtf" // a comment
                $bumpmap models/player/items/scout/hat_normal
                "$phongexponenttexture" "models/shared/exp"
                "$envmap" "env_cubemap"
                "$color2" "[1 0 0]"
                "$detail" "_rt_FullFrameFB"
                "Proxies" { "AnimatedTexture" { "animatedtextureframenumvar" "$frame" } }
                "<dx90" { "$selfillummask" "/materials/models/mask" }
            }"#;
        let refs = parse(vmt).unwrap();
        let textures: Vec<_> = refs.textures.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(
            textures,
            [
                "models/player/items/scout/hat",
                "models/player/items/scout/hat_normal",
                "models/shared/exp",
                "models/mask",
            ]
        );
        assert_eq!(refs.include, None);
    }

    #[test]
    fn finds_patch_includes() {
        let vmt =
            b"patch { include \"materials/models/base.vmt\" replace { $color2 \"[1 1 1]\" } }";
        assert_eq!(parse(vmt).unwrap().include.as_deref(), Some("models/base"));
    }

    #[test]
    fn conditions_and_face_maps_count_as_textures() {
        let vmt = br#""VertexLitGeneric" {
            "srgb?$basetexture" "models/hat"
            "ldr?$envmap" "cubemaps/shiny"
            "$compress" "models/player/head_compress"
            "$stretch" "models/player/head_stretch"
        }"#;
        let refs = parse(vmt).unwrap();
        let textures: Vec<_> = refs.textures.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(
            textures,
            [
                "models/hat",
                "cubemaps/shiny",
                "models/player/head_compress",
                "models/player/head_stretch"
            ]
        );
    }

    #[test]
    fn every_path_like_value_is_a_mention() {
        // A proxy copies $mytex into $basetexture, and a war paint names
        // its textures in blocks without a $.
        let vmt = br#""VertexLitGeneric" {
            "$mytex" "Models\Custom\Glow.vtf"
            "$color2" "[1 0.5 0.5]"
            "$alpha" "0.5"
            "Proxies" { "Equals" { "srcVar1" "$mytex" "resultVar" "$basetexture" } }
            "paint" { "texture" "patterns/dirt" "groups" "models/weapons/groups" }
            "$fallbackmaterial" "models/custom/fallback"
        }"#;
        let refs = parse(vmt).unwrap();
        for wanted in [
            "models/custom/glow",
            "patterns/dirt",
            "models/weapons/groups",
            "models/custom/fallback",
        ] {
            assert!(
                refs.mentions.iter().any(|m| m == wanted),
                "{wanted}: {:?}",
                refs.mentions
            );
        }
        assert!(
            !refs
                .mentions
                .iter()
                .any(|m| m.starts_with('$') || m.starts_with('['))
        );
        // Only known texture parameters count when looking for missing files.
        assert!(refs.textures.is_empty(), "{:?}", refs.textures);
    }

    #[test]
    fn rejects_broken_files() {
        assert_eq!(parse(b"\xFF\xFE garbage"), Err(VmtError::NotText));
        assert_eq!(parse(b"{ $basetexture x }"), Err(VmtError::NoShader));
        assert_eq!(
            parse(b"LightmappedGeneric { $basetexture x } }"),
            Err(VmtError::Unbalanced)
        );
        assert!(
            parse(b"\xEF\xBB\xBFUnlitGeneric { }").is_ok(),
            "BOM is fine"
        );
    }

    /// Valve ships materials both of these, and TF2 reads them fine.
    #[test]
    fn reads_what_tf2_reads() {
        // Windows-1251 Russian comments, like the demo parrots'.
        let cp1251 = b"\"VertexlitGeneric\"\r\n{\r\n\t\"$baseTexture\" \"models/parrot\"\r\n//\"$color2\" \"{231 181 59}\"  // \xc7\xee\xeb\xee\xf2\xee\xe9\r\n}";
        let refs = parse(cp1251).unwrap();
        assert_eq!(refs.textures, [("$basetexture".to_owned(), "models/parrot".to_owned())]);

        // The root block never closed, like props_badlands/beam.vmt.
        let open = b"\"VertexLitGeneric\" { \"$basetexture\" \"models/beam\" \"Proxies\" { \"Sine\" { } }";
        let refs = parse(open).unwrap();
        assert_eq!(refs.textures, [("$basetexture".to_owned(), "models/beam".to_owned())]);
    }
}
