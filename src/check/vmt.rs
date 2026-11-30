//! Just enough of Valve's KeyValues text format to find which textures and
//! materials a `.vmt` refers to.

/// What a material refers to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MaterialRefs {
    /// (parameter, texture path relative to `materials/`, no extension).
    pub textures: Vec<(String, String)>,
    /// A `patch` material's `include`, relative to `materials/`, no extension.
    pub include: Option<String>,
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
];

/// Texture values that are engine built-ins rather than files.
fn is_builtin(value: &str) -> bool {
    value.is_empty()
        || value == "env_cubemap"
        || value.starts_with("_rt_")
        || value.contains("/_rt_")
        || value.parse::<f64>().is_ok()
}

/// Normalizes a path value: lowercase, `/` separators, no leading slash,
/// no `materials/` prefix and no extension.
pub fn normalize_ref(value: &str, extension: &str) -> String {
    let mut v = value.trim().replace('\\', "/").to_ascii_lowercase();
    while v.starts_with('/') {
        v.remove(0);
    }
    if let Some(rest) = v.strip_prefix("materials/") {
        v = rest.to_owned();
    }
    if let Some(rest) = v.strip_suffix(extension) {
        v = rest.to_owned();
    }
    v
}

pub fn parse(bytes: &[u8]) -> Result<MaterialRefs, VmtError> {
    // Some tools write a UTF-8 byte order mark.
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let text = std::str::from_utf8(bytes).map_err(|_| VmtError::NotText)?;
    let tokens = tokenize(text);

    // A shader name, then the opening brace.
    match tokens.as_slice() {
        [Token::Word(_), Token::Open, ..] => {}
        _ => return Err(VmtError::NoShader),
    }

    let mut refs = MaterialRefs::default();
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
                    let is_texture = key.starts_with('$')
                        && (key.ends_with("texture") || TEXTURE_PARAMS.contains(&key.as_str()));
                    if is_texture {
                        let path = normalize_ref(value, ".vtf");
                        if !is_builtin(&path) {
                            refs.textures.push((key, path));
                        }
                    } else if key == "include" {
                        refs.include = Some(normalize_ref(value, ".vmt"));
                    }
                    i += 1;
                }
            }
        }
        i += 1;
    }
    if depth != 0 {
        return Err(VmtError::Unbalanced);
    }
    Ok(refs)
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    Open,
    Close,
}

fn tokenize(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&c) = chars.peek() {
        match c {
            c if c.is_whitespace() => {
                chars.next();
            }
            '{' => {
                chars.next();
                tokens.push(Token::Open);
            }
            '}' => {
                chars.next();
                tokens.push(Token::Close);
            }
            '/' if text_starts_comment(&mut chars) => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                chars.next();
                let mut word = String::new();
                for c in chars.by_ref() {
                    if c == '"' {
                        break;
                    }
                    word.push(c);
                }
                tokens.push(Token::Word(word));
            }
            _ => {
                let mut word = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_whitespace() || c == '{' || c == '}' || c == '"' {
                        break;
                    }
                    word.push(c);
                    chars.next();
                }
                tokens.push(Token::Word(word));
            }
        }
    }
    tokens
}

/// True (and consumes the first `/`) when the next two characters are `//`.
fn text_starts_comment(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> bool {
    let mut ahead = chars.clone();
    ahead.next();
    if ahead.peek() == Some(&'/') {
        chars.next();
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn rejects_broken_files() {
        assert_eq!(parse(b"\xFF\xFE garbage"), Err(VmtError::NotText));
        assert_eq!(parse(b"{ $basetexture x }"), Err(VmtError::NoShader));
        assert_eq!(
            parse(b"LightmappedGeneric { $basetexture x"),
            Err(VmtError::Unbalanced)
        );
        assert!(
            parse(b"\xEF\xBB\xBFUnlitGeneric { }").is_ok(),
            "BOM is fine"
        );
    }
}
