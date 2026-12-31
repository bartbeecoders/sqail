//! Every user action as a named command, with default shortcuts that
//! `keybindings.toml` can override. Menus, the command palette and keyboard
//! handling all go through here.

use std::collections::BTreeMap;

use egui::{Key, KeyboardShortcut, Modifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Command {
    RunCurrent,
    RunScript,
    Cancel,
    Explain,
    ExplainAnalyze,
    Commit,
    Rollback,
    ToggleAutocommit,
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    OpenFile,
    Save,
    SaveAs,
    Find,
    FindNext,
    FindPrevious,
    Format,
    SaveSnippet,
    CommandPalette,
    QuickOpen,
    FontBigger,
    FontSmaller,
    ToggleTheme,
    ShowConnections,
    ShowHistory,
    ShowSnippets,
    ToggleSidebar,
    ToggleAssistant,
    NewConnection,
    NewTable,
    RefreshConnections,
    ConnectService,
    OpenSettings,
    TogglePinTab,
    RenameTab,
}

impl Command {
    pub const ALL: [Command; 37] = [
        Command::RunCurrent,
        Command::RunScript,
        Command::Cancel,
        Command::Explain,
        Command::ExplainAnalyze,
        Command::Commit,
        Command::Rollback,
        Command::ToggleAutocommit,
        Command::NewTab,
        Command::CloseTab,
        Command::NextTab,
        Command::PrevTab,
        Command::OpenFile,
        Command::Save,
        Command::SaveAs,
        Command::Find,
        Command::FindNext,
        Command::FindPrevious,
        Command::Format,
        Command::SaveSnippet,
        Command::CommandPalette,
        Command::QuickOpen,
        Command::FontBigger,
        Command::FontSmaller,
        Command::ToggleTheme,
        Command::ShowConnections,
        Command::ShowHistory,
        Command::ShowSnippets,
        Command::ToggleSidebar,
        Command::ToggleAssistant,
        Command::NewConnection,
        Command::NewTable,
        Command::RefreshConnections,
        Command::ConnectService,
        Command::OpenSettings,
        Command::TogglePinTab,
        Command::RenameTab,
    ];

    /// Stable id used in `keybindings.toml`.
    pub fn id(self) -> &'static str {
        match self {
            Command::RunCurrent => "query.run",
            Command::RunScript => "query.run_script",
            Command::Cancel => "query.cancel",
            Command::Explain => "query.explain",
            Command::ExplainAnalyze => "query.explain_analyze",
            Command::Commit => "transaction.commit",
            Command::Rollback => "transaction.rollback",
            Command::ToggleAutocommit => "transaction.toggle_autocommit",
            Command::NewTab => "tab.new",
            Command::CloseTab => "tab.close",
            Command::NextTab => "tab.next",
            Command::PrevTab => "tab.previous",
            Command::OpenFile => "file.open",
            Command::Save => "file.save",
            Command::SaveAs => "file.save_as",
            Command::Find => "edit.find",
            Command::FindNext => "edit.find_next",
            Command::FindPrevious => "edit.find_previous",
            Command::Format => "edit.format",
            Command::SaveSnippet => "edit.save_snippet",
            Command::CommandPalette => "view.command_palette",
            Command::QuickOpen => "view.quick_open",
            Command::FontBigger => "view.font_bigger",
            Command::FontSmaller => "view.font_smaller",
            Command::ToggleTheme => "view.toggle_theme",
            Command::ShowConnections => "view.connections",
            Command::ShowHistory => "view.history",
            Command::ShowSnippets => "view.snippets",
            Command::ToggleSidebar => "view.sidebar",
            Command::ToggleAssistant => "view.assistant",
            Command::NewConnection => "connection.new",
            Command::NewTable => "table.new",
            Command::RefreshConnections => "connection.refresh",
            Command::ConnectService => "service.connect",
            Command::OpenSettings => "app.settings",
            Command::TogglePinTab => "tab.pin",
            Command::RenameTab => "tab.rename",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Command::RunCurrent => "Run selection or statement",
            Command::RunScript => "Run script",
            Command::Cancel => "Cancel query",
            Command::Explain => "Explain query plan",
            Command::ExplainAnalyze => "Explain analyze (runs the statement, rolled back)",
            Command::Commit => "Commit transaction",
            Command::Rollback => "Roll back transaction",
            Command::ToggleAutocommit => "Toggle auto-commit",
            Command::NewTab => "New tab",
            Command::CloseTab => "Close tab",
            Command::NextTab => "Next tab",
            Command::PrevTab => "Previous tab",
            Command::OpenFile => "Open file…",
            Command::Save => "Save",
            Command::SaveAs => "Save as…",
            Command::Find => "Find / replace",
            Command::FindNext => "Find next",
            Command::FindPrevious => "Find previous",
            Command::Format => "Format SQL",
            Command::SaveSnippet => "Save as snippet…",
            Command::CommandPalette => "Command palette",
            Command::QuickOpen => "Open table or snippet…",
            Command::FontBigger => "Larger editor font",
            Command::FontSmaller => "Smaller editor font",
            Command::ToggleTheme => "Toggle light / dark theme",
            Command::ShowConnections => "Show connections",
            Command::ShowHistory => "Show query history",
            Command::ShowSnippets => "Show snippets",
            Command::ToggleSidebar => "Expand / collapse the object browser",
            Command::ToggleAssistant => "Expand / collapse the AI assistant",
            Command::NewConnection => "New connection…",
            Command::NewTable => "New table…",
            Command::RefreshConnections => "Refresh connections",
            Command::ConnectService => "Connect to a service…",
            Command::OpenSettings => "Settings…",
            Command::TogglePinTab => "Pin / unpin tab",
            Command::RenameTab => "Rename tab",
        }
    }

    /// Works wherever the keyboard focus is. Every other command acts on
    /// the editor and only fires when the SQL editor, or nothing editable,
    /// has the focus (not while typing in a filter, the find bar, a grid
    /// cell, a designer window or the assistant).
    pub fn is_global(self) -> bool {
        matches!(
            self,
            Command::CommandPalette
                | Command::ToggleAssistant
                | Command::ToggleSidebar
                | Command::OpenSettings
        )
    }

    fn default_shortcuts(self) -> &'static [&'static str] {
        match self {
            Command::RunCurrent => &["F5"],
            Command::RunScript => &["Ctrl+Enter", "Ctrl+Shift+Enter"],
            Command::Cancel => &["Escape"],
            Command::Explain => &["Ctrl+E"],
            Command::NewTab => &["Ctrl+N", "Ctrl+T"],
            Command::CloseTab => &["Ctrl+W"],
            Command::NextTab => &["Ctrl+PageDown"],
            Command::PrevTab => &["Ctrl+PageUp"],
            Command::OpenFile => &["Ctrl+O"],
            Command::Save => &["Ctrl+S"],
            Command::SaveAs => &["Ctrl+Shift+S"],
            Command::Find => &["Ctrl+F", "Ctrl+H"],
            Command::FindNext => &["F3"],
            Command::FindPrevious => &["Shift+F3"],
            Command::Format => &["Ctrl+Shift+F"],
            Command::CommandPalette => &["Ctrl+Shift+P"],
            Command::QuickOpen => &["Ctrl+P"],
            Command::FontBigger => &["Ctrl+Equals", "Ctrl+Plus"],
            Command::FontSmaller => &["Ctrl+Minus"],
            Command::ToggleSidebar => &["Ctrl+Shift+B"],
            Command::ToggleAssistant => &["Ctrl+Shift+A"],
            Command::OpenSettings => &["Ctrl+Comma"],
            _ => &[],
        }
    }
}

/// Whether `pressed` modifiers fire `shortcut`. Unlike egui's
/// `consume_shortcut`, an extra Alt never matches: AltGr arrives as Ctrl+Alt
/// on Windows, and AltGr+E must type € rather than run Ctrl+E. An extra
/// Shift only matches for punctuation keys, which some layouts need Shift
/// for (Ctrl++ is Ctrl+Shift+= on a US keyboard).
pub fn modifiers_match(pressed: Modifiers, shortcut: &KeyboardShortcut) -> bool {
    let wanted = shortcut.modifiers;
    if pressed.alt != wanted.alt || (wanted.shift && !pressed.shift) {
        return false;
    }
    if pressed.shift && !wanted.shift && !is_punctuation(shortcut.logical_key) {
        return false;
    }
    pressed.matches_logically(wanted)
}

fn is_punctuation(key: Key) -> bool {
    use Key::*;
    matches!(
        key,
        Colon
            | Comma
            | Backslash
            | Slash
            | Pipe
            | Questionmark
            | Exclamationmark
            | OpenBracket
            | CloseBracket
            | OpenCurlyBracket
            | CloseCurlyBracket
            | Backtick
            | Minus
            | Period
            | Plus
            | Equals
            | Semicolon
            | Quote
    )
}

/// Consume a press of `shortcut` with [`modifiers_match`] modifiers.
pub fn consume_exact(input: &mut egui::InputState, shortcut: &KeyboardShortcut) -> bool {
    let mut hit = false;
    input.events.retain(|e| {
        let is = matches!(
            e,
            egui::Event::Key { key, modifiers, pressed: true, .. }
                if *key == shortcut.logical_key && modifiers_match(*modifiers, shortcut)
        );
        hit |= is;
        !is
    });
    hit
}

/// `Ctrl+Shift+P`, `F5`, `Alt+Enter`, … (`Ctrl` and `Cmd` both mean the
/// platform's command key).
pub fn parse_shortcut(s: &str) -> Option<KeyboardShortcut> {
    let mut modifiers = Modifiers::NONE;
    let parts: Vec<&str> = s.split('+').map(str::trim).collect();
    let (key, mods) = match parts.split_last()? {
        // `Ctrl++` → the last two parts are "" and "".
        (&"", rest) if rest.last() == Some(&"") => ("+", &rest[..rest.len() - 1]),
        (k, rest) => (*k, rest),
    };
    for m in mods {
        match m.to_ascii_lowercase().as_str() {
            "ctrl" | "cmd" | "command" | "control" => modifiers |= Modifiers::COMMAND,
            "shift" => modifiers |= Modifiers::SHIFT,
            "alt" | "option" => modifiers |= Modifiers::ALT,
            _ => return None,
        }
    }
    let key = Key::from_name(key)
        .or_else(|| Key::from_name(&key.to_uppercase()))
        .or_else(|| Key::from_name(&capitalize(key)))?;
    Some(KeyboardShortcut::new(modifiers, key))
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

pub struct Keymap {
    /// Most specific (most modifiers) first, so Ctrl+Shift+S wins over Ctrl+S.
    bindings: Vec<(KeyboardShortcut, Command)>,
    /// The first shortcut listed for each command, shown in menus.
    primary: BTreeMap<Command, KeyboardShortcut>,
    /// Problems in keybindings.toml, shown to the user once.
    pub warnings: Vec<String>,
}

impl Keymap {
    pub fn defaults() -> Self {
        Self::build(&BTreeMap::new())
    }

    /// Defaults, with `keybindings.toml` (command id → shortcut or list) on top.
    pub fn load() -> Self {
        let path = crate::settings::config_dir().join("keybindings.toml");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::defaults();
        };
        match toml::from_str::<BTreeMap<String, toml::Value>>(&text) {
            Ok(map) => Self::build(&map),
            Err(e) => {
                let mut k = Self::defaults();
                k.warnings.push(format!("keybindings.toml: {e}"));
                k
            }
        }
    }

    fn build(overrides: &BTreeMap<String, toml::Value>) -> Self {
        let mut warnings = Vec::new();
        for id in overrides.keys() {
            if !Command::ALL.iter().any(|c| c.id() == id) {
                warnings.push(format!("keybindings.toml: unknown command “{id}”"));
            }
        }
        // A shortcut in keybindings.toml wins over another command's default.
        let taken: Vec<KeyboardShortcut> = Command::ALL
            .iter()
            .filter_map(|c| overrides.get(c.id()))
            .flat_map(|v| match v {
                toml::Value::Array(a) => a.iter().collect(),
                v => vec![v],
            })
            .filter_map(|v| parse_shortcut(v.as_str()?))
            .collect();
        let mut bindings = Vec::new();
        let mut primary = BTreeMap::new();
        for cmd in Command::ALL {
            let shortcuts: Vec<String> = match overrides.get(cmd.id()) {
                Some(toml::Value::String(s)) => vec![s.clone()],
                Some(toml::Value::Array(a)) => a
                    .iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect(),
                Some(_) => {
                    warnings.push(format!(
                        "keybindings.toml: {} must be a string or list",
                        cmd.id()
                    ));
                    continue;
                }
                None => cmd
                    .default_shortcuts()
                    .iter()
                    .filter(|s| parse_shortcut(s).is_none_or(|sc| !taken.contains(&sc)))
                    .map(|s| s.to_string())
                    .collect(),
            };
            for s in shortcuts {
                match parse_shortcut(&s) {
                    Some(sc) => {
                        primary.entry(cmd).or_insert(sc);
                        bindings.push((sc, cmd));
                    }
                    None => warnings.push(format!(
                        "keybindings.toml: cannot parse shortcut “{s}” for {}",
                        cmd.id()
                    )),
                }
            }
        }
        let weight = |m: Modifiers| m.command as u8 + m.shift as u8 + m.alt as u8;
        bindings.sort_by_key(|(sc, _)| std::cmp::Reverse(weight(sc.modifiers)));
        Self {
            bindings,
            primary,
            warnings,
        }
    }

    pub fn bindings(&self) -> &[(KeyboardShortcut, Command)] {
        &self.bindings
    }

    /// The first shortcut listed for `cmd`.
    pub fn shortcut(&self, cmd: Command) -> Option<KeyboardShortcut> {
        self.primary.get(&cmd).copied()
    }

    pub fn label(&self, ctx: &egui::Context, cmd: Command) -> String {
        self.shortcut(cmd)
            .map(|s| ctx.format_shortcut(&s))
            .unwrap_or_default()
    }
}

/// Subsequence match score for the palettes: higher is better, None = no match.
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let q: Vec<char> = query.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let mut score = 0;
    let mut qi = 0;
    let mut last_match: Option<usize> = None;
    for (ti, &c) in t.iter().enumerate() {
        if qi < q.len() && c == q[qi] {
            score += 10;
            if last_match == Some(ti.wrapping_sub(1)) {
                score += 15; // consecutive
            }
            if ti == 0 || !t[ti - 1].is_alphanumeric() {
                score += 20; // word start
            }
            last_match = Some(ti);
            qi += 1;
        }
    }
    (qi == q.len()).then_some(score - t.len() as i32 / 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_parse() {
        assert_eq!(
            parse_shortcut("Ctrl+Shift+P"),
            Some(KeyboardShortcut::new(
                Modifiers::COMMAND | Modifiers::SHIFT,
                Key::P
            ))
        );
        assert_eq!(
            parse_shortcut("F5"),
            Some(KeyboardShortcut::new(Modifiers::NONE, Key::F5))
        );
        assert_eq!(
            parse_shortcut("alt+enter"),
            Some(KeyboardShortcut::new(Modifiers::ALT, Key::Enter))
        );
        assert_eq!(parse_shortcut("Ctrl+Hyper+X"), None);
        assert_eq!(parse_shortcut("Ctrl+NoSuchKey"), None);
    }

    #[test]
    fn every_command_has_a_unique_id_and_defaults_parse() {
        let mut ids: Vec<&str> = Command::ALL.iter().map(|c| c.id()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), Command::ALL.len());
        let k = Keymap::defaults();
        assert!(k.warnings.is_empty(), "{:?}", k.warnings);
    }

    #[test]
    fn overrides_replace_defaults_and_report_mistakes() {
        let map: BTreeMap<String, toml::Value> = toml::from_str(
            r#"
            "query.run" = "Ctrl+R"
            "tab.new" = ["Ctrl+N", "Ctrl+T"]
            "nope" = "F1"
            "#,
        )
        .unwrap();
        let k = Keymap::build(&map);
        assert_eq!(k.shortcut(Command::RunCurrent), parse_shortcut("Ctrl+R"));
        assert_eq!(
            k.bindings()
                .iter()
                .filter(|(_, c)| *c == Command::NewTab)
                .count(),
            2
        );
        assert_eq!(k.warnings.len(), 1);
    }

    #[test]
    fn overrides_win_over_other_commands_defaults() {
        let bound = |toml: &str, s: &str| -> Vec<Command> {
            let k = Keymap::build(&toml::from_str(toml).unwrap());
            k.bindings()
                .iter()
                .filter(|(sc, _)| Some(*sc) == parse_shortcut(s))
                .map(|(_, c)| *c)
                .collect()
        };
        assert_eq!(bound("", "F5"), [Command::RunCurrent]);
        assert_eq!(bound("", "Ctrl+Enter"), [Command::RunScript]);
        // Files written for the keys of 1.5 keep working.
        let old = r#""query.run_script" = ["F5", "Ctrl+Shift+R"]"#;
        assert_eq!(bound(old, "F5"), [Command::RunScript]);
        let old = r#""query.run" = "Ctrl+Enter""#;
        assert_eq!(bound(old, "Ctrl+Enter"), [Command::RunCurrent]);
        assert_eq!(bound(old, "Ctrl+Shift+Enter"), [Command::RunScript]);
    }

    #[test]
    fn menus_show_the_first_listed_shortcut() {
        let k = Keymap::defaults();
        assert_eq!(
            k.shortcut(Command::RunScript),
            parse_shortcut("Ctrl+Enter"),
            "not Ctrl+Shift+Enter, which is only matched first"
        );
    }

    #[test]
    fn specific_shortcuts_come_first() {
        let k = Keymap::defaults();
        let pos = |s: &str| {
            k.bindings()
                .iter()
                .position(|(sc, _)| Some(*sc) == parse_shortcut(s))
                .unwrap()
        };
        assert!(pos("Ctrl+Shift+S") < pos("Ctrl+S"));
        assert!(pos("Ctrl+Shift+Enter") < pos("Ctrl+Enter"));
    }

    #[test]
    fn shortcuts_need_exact_modifiers() {
        let ctrl = Modifiers::COMMAND;
        let e = parse_shortcut("Ctrl+E").unwrap();
        assert!(modifiers_match(ctrl, &e));
        // AltGr on Windows: Ctrl+Alt.
        assert!(!modifiers_match(ctrl | Modifiers::ALT, &e));
        assert!(!modifiers_match(ctrl | Modifiers::SHIFT, &e));
        assert!(!modifiers_match(Modifiers::NONE, &e));
        // Shift may be needed to type the key itself.
        let plus = parse_shortcut("Ctrl+Plus").unwrap();
        assert!(modifiers_match(ctrl | Modifiers::SHIFT, &plus));
        assert!(!modifiers_match(ctrl | Modifiers::ALT, &plus));
        let f3 = parse_shortcut("Shift+F3").unwrap();
        assert!(modifiers_match(Modifiers::SHIFT, &f3));
        assert!(!modifiers_match(Modifiers::NONE, &f3));
        let esc = parse_shortcut("Escape").unwrap();
        assert!(!modifiers_match(Modifiers::ALT, &esc));
    }

    #[test]
    fn fuzzy_matching() {
        assert!(
            fuzzy_score("rs", "Run script").unwrap()
                > fuzzy_score("rs", "Toggle light / dark theme").unwrap_or(i32::MIN)
        );
        assert!(fuzzy_score("xyz", "Run script").is_none());
        assert!(fuzzy_score("ord", "sales.orders").is_some());
    }
}
