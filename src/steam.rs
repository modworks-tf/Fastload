//! TF2's Steam launch options: reading them, and adding Fastload's.
//!
//! Steam keeps each account's launch options in
//! `userdata/<account>/config/localconfig.vdf`, under
//! `UserLocalConfigStore > Software > Valve > Steam > apps > 440 > LaunchOptions`.
//! Steam rewrites that file when it exits, so it has to be closed while the
//! file is changed, or it puts the old value back.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

/// TF2's Steam app id.
const APP_ID: &str = "440";
/// How long to wait for Steam to close after asking it to.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(60);

/// Whether TF2's launch options include `option`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchState {
    Set,
    /// Missing; holds the launch options that are there now.
    Missing(String),
    /// Steam or its settings couldn't be found or read.
    Unknown(String),
}

/// Steam's install folder. The `FASTLOAD_STEAM` environment variable
/// overrides it, for testing against a fake `userdata` folder.
pub fn steam_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("FASTLOAD_STEAM") {
        return Some(PathBuf::from(dir));
    }
    steamlocate::SteamDir::locate()
        .ok()
        .map(|dir| dir.path().to_path_buf())
}

/// The `localconfig.vdf` of the account that used Steam last (the most
/// recently saved one).
pub fn local_config(steam: &Path) -> Option<PathBuf> {
    fs::read_dir(steam.join("userdata"))
        .ok()?
        .flatten()
        .map(|account| account.path().join("config").join("localconfig.vdf"))
        .filter_map(|path| Some((fs::metadata(&path).ok()?.modified().ok()?, path)))
        .max()
        .map(|(_, path)| path)
}

/// Checks this machine's Steam for `option` in TF2's launch options.
pub fn check(option: &str) -> LaunchState {
    let Some(steam) = steam_dir() else {
        return LaunchState::Unknown("Couldn't find Steam".into());
    };
    let Some(config) = local_config(&steam) else {
        return LaunchState::Unknown("Couldn't find Steam's settings for your account".into());
    };
    match fs::read_to_string(&config) {
        Ok(text) => state_of(&text, option),
        Err(e) => LaunchState::Unknown(format!("Couldn't read {}: {e}", config.display())),
    }
}

fn state_of(text: &str, option: &str) -> LaunchState {
    match launch_options(text) {
        Ok(current) if has_option(&current, option) => LaunchState::Set,
        Ok(current) => LaunchState::Missing(current),
        Err(e) => LaunchState::Unknown(format!("Couldn't read Steam's settings: {e:#}")),
    }
}

/// Whether the launch options `current` contain `option` (as whole words).
fn has_option(current: &str, option: &str) -> bool {
    let want: Vec<&str> = option.split_whitespace().collect();
    let have: Vec<String> = current
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    have.windows(want.len()).any(|w| {
        w.iter()
            .zip(&want)
            .all(|(a, b)| a.trim_end_matches(".cfg") == b.to_ascii_lowercase().trim_end_matches(".cfg"))
    })
}

/// TF2's launch options in a `localconfig.vdf` ("" when none are set).
pub fn launch_options(text: &str) -> Result<String> {
    let root = parse(text)?;
    let Some(app) = find(&root, &app_path()) else {
        return Ok(String::new());
    };
    Ok(match app.child("LaunchOptions") {
        Some(Node { value: Value::Str(span), .. }) => unescape(&text[span.0..span.1]),
        _ => String::new(),
    })
}

/// `text` with `option` added in front of TF2's launch options. Returns
/// `None` when they already contain it.
pub fn with_option(text: &str, option: &str) -> Result<Option<String>> {
    let root = parse(text)?;
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let path = app_path();

    if let Some(app) = find(&root, &path) {
        if let Some(Node { value: Value::Str(span), .. }) = app.child("LaunchOptions") {
            let current = &text[span.0..span.1];
            if has_option(&unescape(current), option) {
                return Ok(None);
            }
            let value = if current.trim().is_empty() {
                option.to_owned()
            } else {
                format!("{option} {current}")
            };
            return Ok(Some(splice(text, *span, &value)));
        }
        let Value::Obj { close, .. } = app.value else { bail!("TF2's settings aren't a block") };
        let line = format!("\"LaunchOptions\"\t\t\"{}\"", escape(option));
        return Ok(Some(insert_before_close(text, close, &[line], newline)));
    }

    // TF2 has no settings yet: add its block to "apps".
    let apps = find(&root, &path[..path.len() - 1])
        .context("Steam's settings have no apps section")?;
    let Value::Obj { close, .. } = apps.value else { bail!("Steam's apps aren't a block") };
    let lines = [
        format!("\"{APP_ID}\""),
        "{".to_owned(),
        format!("\t\"LaunchOptions\"\t\t\"{}\"", escape(option)),
        "}".to_owned(),
    ];
    Ok(Some(insert_before_close(text, close, &lines, newline)))
}

/// What "Do it for me" did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    /// Steam was running, so it was closed and started again.
    pub restarted_steam: bool,
}

/// Adds `option` to TF2's launch options, closing Steam first if it's
/// running and starting it again afterwards. The old `localconfig.vdf` is
/// copied into `backup_dir` first. Blocks for as long as Steam takes to
/// close, so call it off the UI thread.
pub fn add_option(option: &str, backup_dir: &Path) -> Result<Added> {
    let steam = steam_dir().context("couldn't find Steam")?;
    let config = local_config(&steam).context("couldn't find Steam's settings for your account")?;
    if crate::tf2::is_running() {
        bail!("close TF2 first");
    }

    // A fake Steam folder (for testing) never closes the real Steam.
    let was_running = std::env::var_os("FASTLOAD_STEAM").is_none() && is_running();
    if was_running {
        log::info!("closing Steam to change TF2's launch options");
        let started = Instant::now();
        Command::new(steam_exe(&steam))
            .arg("-shutdown")
            .spawn()
            .context("couldn't ask Steam to close")?;
        while is_running() {
            if started.elapsed() > SHUTDOWN_TIMEOUT {
                bail!("Steam didn't close within a minute. Close it yourself and try again");
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        // Steam saves its settings as it exits; give the write a moment.
        std::thread::sleep(Duration::from_secs(1));
        log::debug!("Steam closed after {:.1?}", started.elapsed());
    }

    let edited = edit_config(&config, option, backup_dir);

    // Start Steam again even if the edit failed: Fastload closed it.
    if was_running {
        let started = Command::new(steam_exe(&steam)).spawn();
        match (&edited, started) {
            (_, Ok(_)) => {}
            (Ok(()), Err(e)) => {
                return Err(e)
                    .context("changed the launch options, but couldn't start Steam again");
            }
            (Err(_), Err(e)) => log::error!("couldn't start Steam again: {e}"),
        }
    }
    edited?;
    Ok(Added {
        restarted_steam: was_running,
    })
}

/// Adds `option` to the launch options in `config`, keeping a copy of the
/// old file in `backup_dir`. Steam must be closed.
fn edit_config(config: &Path, option: &str, backup_dir: &Path) -> Result<()> {
    let text = fs::read_to_string(config)
        .with_context(|| format!("couldn't read {}", config.display()))?;
    let Some(updated) = with_option(&text, option)? else {
        return Ok(());
    };
    fs::create_dir_all(backup_dir)?;
    let backup = backup_dir.join("localconfig.vdf");
    fs::write(&backup, &text)
        .with_context(|| format!("couldn't back up Steam's settings to {}", backup.display()))?;
    let temp = config.with_extension("vdf.fastload-tmp");
    fs::write(&temp, updated).with_context(|| format!("couldn't write {}", temp.display()))?;
    fs::rename(&temp, config).with_context(|| format!("couldn't replace {}", config.display()))?;
    log::info!("added {option} to TF2's launch options in {}", config.display());
    Ok(())
}

/// Whether the Steam client is running.
pub fn is_running() -> bool {
    crate::tf2::running_processes()
        .iter()
        .any(|name| name == "steam.exe" || name == "steam")
}

fn steam_exe(steam: &Path) -> PathBuf {
    if cfg!(windows) {
        steam.join("steam.exe")
    } else {
        PathBuf::from("steam")
    }
}

fn app_path() -> [&'static str; 6] {
    ["UserLocalConfigStore", "Software", "Valve", "Steam", "apps", APP_ID]
}

// ---- A minimal VDF reader that keeps byte positions ----------------------

#[derive(Debug)]
struct Node {
    key: String,
    value: Value,
}

#[derive(Debug)]
enum Value {
    /// Byte range of the string's contents, between its quotes.
    Str((usize, usize)),
    /// Children, and the position of the closing `}`.
    Obj { children: Vec<Node>, close: usize },
}

impl Node {
    fn child(&self, key: &str) -> Option<&Node> {
        match &self.value {
            // The last one wins, as in Steam.
            Value::Obj { children, .. } => children
                .iter()
                .rev()
                .find(|c| c.key.eq_ignore_ascii_case(key)),
            Value::Str(_) => None,
        }
    }
}

fn find<'a>(root: &'a [Node], path: &[&str]) -> Option<&'a Node> {
    let (first, rest) = path.split_first()?;
    let mut node = root.iter().find(|n| n.key.eq_ignore_ascii_case(first))?;
    for key in rest {
        node = node.child(key)?;
    }
    Some(node)
}

#[derive(Debug, PartialEq)]
enum Token {
    Str(usize, usize),
    Open,
    Close(usize),
}

struct Lexer<'a> {
    text: &'a [u8],
    pos: usize,
}

impl Lexer<'_> {
    fn next(&mut self) -> Result<Option<Token>> {
        loop {
            let Some(&b) = self.text.get(self.pos) else { return Ok(None) };
            match b {
                b if b.is_ascii_whitespace() => self.pos += 1,
                b'/' if self.text.get(self.pos + 1) == Some(&b'/') => {
                    while self.text.get(self.pos).is_some_and(|&c| c != b'\n') {
                        self.pos += 1;
                    }
                }
                // Platform conditionals like [$WIN32] after a value.
                b'[' => {
                    while self.text.get(self.pos).is_some_and(|&c| c != b']') {
                        self.pos += 1;
                    }
                    self.pos += 1;
                }
                b'{' => {
                    self.pos += 1;
                    return Ok(Some(Token::Open));
                }
                b'}' => {
                    self.pos += 1;
                    return Ok(Some(Token::Close(self.pos - 1)));
                }
                b'"' => {
                    let start = self.pos + 1;
                    let mut i = start;
                    loop {
                        match self.text.get(i) {
                            None => bail!("a quoted string never ends"),
                            Some(b'\\') => i += 2,
                            Some(b'"') => break,
                            Some(_) => i += 1,
                        }
                    }
                    self.pos = i + 1;
                    return Ok(Some(Token::Str(start, i)));
                }
                _ => {
                    let start = self.pos;
                    while self.text.get(self.pos).is_some_and(|&c| {
                        !c.is_ascii_whitespace() && !matches!(c, b'{' | b'}' | b'"')
                    }) {
                        self.pos += 1;
                    }
                    return Ok(Some(Token::Str(start, self.pos)));
                }
            }
        }
    }
}

fn parse(text: &str) -> Result<Vec<Node>> {
    let mut lexer = Lexer {
        text: text.as_bytes(),
        pos: 0,
    };
    let (nodes, end) = parse_block(text, &mut lexer, 0)?;
    if end.is_some() {
        bail!("there's a stray closing brace");
    }
    Ok(nodes)
}

/// Reads key/value pairs up to a closing brace (returned) or the end.
fn parse_block(text: &str, lexer: &mut Lexer, depth: usize) -> Result<(Vec<Node>, Option<usize>)> {
    if depth > 64 {
        bail!("the settings are nested too deeply");
    }
    let mut nodes = Vec::new();
    loop {
        let key = match lexer.next()? {
            None => return Ok((nodes, None)),
            Some(Token::Close(at)) => return Ok((nodes, Some(at))),
            Some(Token::Open) => bail!("a block has no name"),
            Some(Token::Str(start, end)) => unescape(&text[start..end]),
        };
        let value = match lexer.next()? {
            Some(Token::Str(start, end)) => Value::Str((start, end)),
            Some(Token::Open) => {
                let (children, close) = parse_block(text, lexer, depth + 1)?;
                let close = close.with_context(|| format!("\"{key}\" never ends"))?;
                Value::Obj { children, close }
            }
            _ => bail!("\"{key}\" has no value"),
        };
        nodes.push(Node { key, value });
    }
}

fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn splice(text: &str, (start, end): (usize, usize), raw: &str) -> String {
    format!("{}{raw}{}", &text[..start], &text[end..])
}

/// Inserts `lines` just before the `}` at `close`, indented one level
/// deeper than it.
fn insert_before_close(text: &str, close: usize, lines: &[String], newline: &str) -> String {
    let line_start = text[..close].rfind('\n').map_or(0, |i| i + 1);
    let before = &text[line_start..close];
    let indent: String = before.chars().take_while(|c| *c == '\t' || *c == ' ').collect();
    let mut block = String::new();
    for line in lines {
        block.push_str(&indent);
        block.push('\t');
        block.push_str(line);
        block.push_str(newline);
    }
    if before.trim().is_empty() {
        // The brace is on its own line: put the lines above it.
        format!("{}{block}{}", &text[..line_start], &text[line_start..])
    } else {
        format!("{}{newline}{block}{indent}{}", &text[..close], &text[close..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPTION: &str = "+exec fastload_preload.cfg";

    fn config(app: &str) -> String {
        format!(
            "\"UserLocalConfigStore\"\n{{\n\t\"Software\"\n\t{{\n\t\t\"Valve\"\n\t\t{{\n\t\t\t\"Steam\"\n\
             \t\t\t{{\n\t\t\t\t\"apps\"\n\t\t\t\t{{\n\t\t\t\t\t\"7\"\n\t\t\t\t\t{{\n\
             \t\t\t\t\t\t\"cloud\"\t\t\"x\"\n\t\t\t\t\t}}\n{app}\t\t\t\t}}\n\t\t\t}}\n\t\t}}\n\t}}\n}}\n"
        )
    }

    fn app(body: &str) -> String {
        format!("\t\t\t\t\t\"440\"\n\t\t\t\t\t{{\n{body}\t\t\t\t\t}}\n")
    }

    #[test]
    fn reads_launch_options() {
        let text = config(&app("\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-novid \\\"x\\\"\"\n"));
        assert_eq!(launch_options(&text).unwrap(), "-novid \"x\"");
        assert_eq!(launch_options(&config("")).unwrap(), "");
    }

    #[test]
    fn recognises_the_option() {
        assert!(has_option("-novid +exec fastload_preload.cfg -console", OPTION));
        assert!(has_option("+EXEC fastload_preload", OPTION));
        assert!(!has_option("+exec autoexec.cfg", OPTION));
        assert!(!has_option("", OPTION));
    }

    #[test]
    fn adds_in_front_of_existing_options() {
        let text = config(&app("\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-novid\"\n"));
        let updated = with_option(&text, OPTION).unwrap().unwrap();
        assert_eq!(launch_options(&updated).unwrap(), "+exec fastload_preload.cfg -novid");
        assert_eq!(with_option(&updated, OPTION).unwrap(), None);
        // Only the value changed.
        assert_eq!(updated.replace("+exec fastload_preload.cfg ", ""), text);
    }

    #[test]
    fn adds_the_key_when_tf2_has_none() {
        let text = config(&app("\t\t\t\t\t\t\"Playtime\"\t\t\"5\"\n"));
        let updated = with_option(&text, OPTION).unwrap().unwrap();
        assert_eq!(launch_options(&updated).unwrap(), OPTION);
        assert!(updated.contains("\t\t\t\t\t\t\"LaunchOptions\"\t\t\"+exec fastload_preload.cfg\"\n\t\t\t\t\t}"));
        parse(&updated).unwrap();
    }

    #[test]
    fn adds_tf2_when_steam_has_never_seen_it() {
        let text = config("");
        let updated = with_option(&text, OPTION).unwrap().unwrap();
        assert_eq!(launch_options(&updated).unwrap(), OPTION);
        // The other app is untouched.
        let root = parse(&updated).unwrap();
        assert!(find(&root, &["UserLocalConfigStore", "Software", "Valve", "Steam", "apps", "7"]).is_some());
    }

    #[test]
    fn crlf_files_stay_crlf() {
        let text = config(&app("\t\t\t\t\t\t\"Playtime\"\t\t\"5\"\n")).replace('\n', "\r\n");
        let updated = with_option(&text, OPTION).unwrap().unwrap();
        assert!(!updated.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn refuses_broken_files() {
        assert!(launch_options("\"a\"\n{\n\t\"b\"\t\"c\"\n").is_err());
        assert!(with_option("\"a\" }", OPTION).is_err());
    }

    /// Reads this machine's real Steam settings without changing them.
    #[test]
    #[ignore = "uses this machine's Steam install"]
    fn reads_this_machines_steam() {
        let steam = steam_dir().expect("Steam installed");
        let config = local_config(&steam).expect("an account");
        let text = fs::read_to_string(config).unwrap();
        println!("launch options: {:?}", launch_options(&text).unwrap());
        // Round trip: adding to the real file only touches the 440 block.
        if let Some(updated) = with_option(&text, "+fastload_test").unwrap() {
            assert!(has_option(&launch_options(&updated).unwrap(), "+fastload_test"));
            parse(&updated).unwrap();
        }
    }
}
