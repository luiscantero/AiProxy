//! Configuration: `appsettings.json`, overridden by environment variables.
//!
//! Every setting is described in `appsettings.schema.json`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

const FILE_NAME: &str = "appsettings.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct AiProxyOptions {
    pub listen_url: String,
    pub copilot: CopilotOptions,
    pub apis: ApiSurfaceOptions,
    /// Models ranked from most to least powerful, shared by the gearbox and by fallback. Entries
    /// may be labels ("Opus"), which survive a version bump, or full ids.
    pub model_priority_high_to_low: Vec<String>,
    pub caveman: CavemanOptions,
    pub fallback: FallbackOptions,
    pub model_replacement: ModelReplacementOptions,
    pub gearbox: GearboxOptions,
    pub pixel_press: PixelPressOptions,
    pub reasoning_effort: ReasoningEffortOptions,
    pub open_ai_providers: Vec<OpenAiCompatibleOptions>,
    pub logging: LoggingOptions,
}

impl Default for AiProxyOptions {
    fn default() -> Self {
        Self {
            listen_url: "http://localhost:11434".into(),
            copilot: Default::default(),
            apis: Default::default(),
            model_priority_high_to_low: vec![],
            caveman: Default::default(),
            fallback: Default::default(),
            model_replacement: Default::default(),
            gearbox: Default::default(),
            pixel_press: Default::default(),
            reasoning_effort: Default::default(),
            open_ai_providers: vec![],
            logging: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct CopilotOptions {
    pub client_id: String,
    pub upstream_base_url: String,
}

impl Default for CopilotOptions {
    fn default() -> Self {
        Self { client_id: "Iv1.b507a08c87ecfe98".into(), upstream_base_url: "https://api.githubcopilot.com".into() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ApiSurfaceOptions {
    pub ollama: bool,
    pub open_ai: bool,
}

impl Default for ApiSurfaceOptions {
    fn default() -> Self {
        Self { ollama: true, open_ai: true }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct OpenAiCompatibleOptions {
    pub name: String,
    pub base_url: String,
    /// Prefer `AiProxy connect <name>`, which stores the key encrypted.
    pub api_key: String,
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct CavemanOptions {
    pub enabled: bool,
    pub provider: String,
    pub model: String,
    pub compress_requests: bool,
    pub decompress_responses: bool,
    pub roles: Vec<String>,
    pub min_characters: usize,
}

impl Default for CavemanOptions {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: String::new(),
            model: String::new(),
            compress_requests: true,
            decompress_responses: false,
            roles: vec!["user".into()],
            min_characters: 400,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct PixelPressOptions {
    pub enabled: bool,
    pub roles: Vec<String>,
    pub min_characters: usize,
    pub font_size: u32,
    pub max_columns: usize,
    pub include_hint: bool,
}

impl Default for PixelPressOptions {
    fn default() -> Self {
        Self {
            enabled: false,
            roles: vec!["system".into(), "user".into()],
            min_characters: 2000,
            font_size: 14,
            max_columns: 120,
            include_hint: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ReasoningEffortOptions {
    pub enabled: bool,
    /// Narrows the levels that are published; empty publishes all a model offers.
    pub levels: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ModelReplacementOptions {
    pub enabled: bool,
    /// How often the model lists are read again; 0 reads them only at startup.
    pub refresh_hours: f64,
}

impl Default for ModelReplacementOptions {
    fn default() -> Self {
        Self { enabled: true, refresh_hours: 12.0 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct FallbackOptions {
    pub enabled: bool,
    pub mode: FallbackMode,
    pub max_candidates: usize,
    pub exclude: Vec<String>,
    pub chains: Vec<FallbackChain>,
    pub retry_status_codes: Vec<u16>,
}

impl Default for FallbackOptions {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: FallbackMode::Auto,
            max_candidates: 2,
            exclude: vec![],
            chains: vec![],
            retry_status_codes: vec![408, 409, 429, 500, 502, 503, 504, 529],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum FallbackMode {
    /// Alternatives come from the connected models.
    Auto,
    /// Only models listed in a chain fail over.
    Chains,
}

impl<'de> Deserialize<'de> for FallbackMode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        match name.to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "chains" => Ok(Self::Chains),
            _ => Err(serde::de::Error::unknown_variant(&name, &["Auto", "Chains"])),
        }
    }
}

/// The first model is the one clients request; the rest are tried in order when it fails.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct FallbackChain {
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct GearboxOptions {
    pub enabled: bool,
    /// The gear engaged at startup; "N" is Neutral.
    pub selected: String,
    /// Empty builds the gears from the selected models.
    pub gears: Vec<GearOptions>,
    pub max_auto_gears: usize,
}

impl Default for GearboxOptions {
    fn default() -> Self {
        Self { enabled: true, selected: "N".into(), gears: vec![], max_auto_gears: 6 }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct GearOptions {
    pub position: String,
    pub label: String,
    /// Empty makes the gear a pass-through, like Neutral.
    pub model: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct LoggingOptions {
    pub log_level: BTreeMap<String, String>,
}

/// The live options. Some change while the proxy runs, for example when a model is replaced.
#[derive(Clone)]
pub struct SharedOptions(Arc<RwLock<AiProxyOptions>>);

impl SharedOptions {
    pub fn new(options: AiProxyOptions) -> Self {
        Self(Arc::new(RwLock::new(options)))
    }

    pub fn read(&self) -> RwLockReadGuard<'_, AiProxyOptions> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn write(&self) -> RwLockWriteGuard<'_, AiProxyOptions> {
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Where AiProxy keeps the login and, for an installed desktop app, its configuration.
pub fn data_directory() -> PathBuf {
    let base = std::env::var_os("APPDATA").or_else(|| std::env::var_os("HOME")).unwrap_or_default();
    Path::new(&base).join("AiProxy")
}

/// Loads the first `appsettings.json` found next to the program, in the current directory or in
/// the data directory. Without one, the configuration AiProxy ships with applies.
pub fn load() -> Result<(AiProxyOptions, Option<PathBuf>), String> {
    let beside_program = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.to_path_buf()));
    let candidates = beside_program.into_iter().chain(std::env::current_dir().ok()).chain([data_directory()]);
    let path = candidates.map(|directory| directory.join(FILE_NAME)).find(|path| path.is_file());

    let text = match &path {
        Some(path) => std::fs::read_to_string(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?,
        None => include_str!("../../appsettings.json").to_string(),
    };
    let environment = std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)));
    let options = parse(&text, environment).map_err(|e| match &path {
        Some(path) => format!("{} is not valid: {e}", path.display()),
        None => format!("The configuration is not valid: {e}"),
    })?;
    Ok((options, path))
}

/// Reads JSON that may contain comments and trailing commas, then applies overrides named like
/// `Gearbox__Enabled` or `OpenAiProviders__0__ApiKey`.
pub fn parse(text: &str, environment: impl IntoIterator<Item = (String, String)>) -> Result<AiProxyOptions, String> {
    let text = strip_comments(text.trim_start_matches('\u{feff}'));
    let mut file: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    normalize_keys(&mut file);

    let mut merged = serde_json::to_value(AiProxyOptions::default()).map_err(|e| e.to_string())?;
    merge(&mut merged, file);

    let roots: Vec<String> = merged.as_object().into_iter().flat_map(|o| o.keys().cloned()).collect();
    let overrides: BTreeMap<_, _> = environment.into_iter().collect();
    for (name, value) in overrides {
        let path: Vec<&str> = name.split("__").collect();
        if roots.iter().any(|root| root.eq_ignore_ascii_case(path[0])) {
            set(&mut merged, &path, &value);
        }
    }
    serde_json::from_value(merged).map_err(|e| e.to_string())
}

/// The spelling of every setting, by lower-case name: configuration keys may use any casing.
static SETTING_NAMES: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    fn collect(value: &Value, names: &mut HashMap<String, String>) {
        match value {
            Value::Object(map) => {
                for (key, value) in map {
                    names.insert(key.to_ascii_lowercase(), key.clone());
                    collect(value, names);
                }
            }
            Value::Array(items) => items.iter().for_each(|item| collect(item, names)),
            _ => {}
        }
    }
    let mut sample = AiProxyOptions::default();
    sample.gearbox.gears.push(Default::default());
    sample.fallback.chains.push(Default::default());
    sample.open_ai_providers.push(Default::default());
    let mut names = HashMap::new();
    collect(&serde_json::to_value(sample).unwrap_or_default(), &mut names);
    names
});

fn setting_name(name: &str) -> String {
    SETTING_NAMES.get(&name.to_ascii_lowercase()).cloned().unwrap_or_else(|| name.into())
}

fn normalize_keys(value: &mut Value) {
    match value {
        Value::Object(map) => {
            *map = std::mem::take(map)
                .into_iter()
                .map(|(key, mut value)| {
                    let key = setting_name(&key);
                    // The names below this one are log categories, not settings.
                    if key != "LogLevel" {
                        normalize_keys(&mut value);
                    }
                    (key, value)
                })
                .collect();
        }
        Value::Array(items) => items.iter_mut().for_each(normalize_keys),
        _ => {}
    }
}

fn merge(base: &mut Value, overlay: Value) {
    match (base, overlay) {
        (Value::Object(base), Value::Object(overlay)) => {
            for (key, value) in overlay {
                merge(base.entry(key).or_insert(Value::Null), value);
            }
        }
        (_, Value::Null) => {}
        (base, overlay) => *base = overlay,
    }
}

fn set(target: &mut Value, path: &[&str], text: &str) {
    let Some((name, rest)) = path.split_first() else {
        if !target.is_object() && !target.is_array() {
            *target = scalar(target, text);
        }
        return;
    };
    match target {
        Value::Array(items) => {
            let Ok(index) = name.parse::<usize>() else { return };
            if index == items.len() {
                // A new element takes the type of the existing ones.
                let template = items.first().filter(|item| !item.is_object()).cloned();
                items.push(template.unwrap_or(Value::Null));
            }
            if let Some(item) = items.get_mut(index) {
                set(item, rest, text);
            }
        }
        Value::Object(map) => set(map.entry(setting_name(name)).or_insert(Value::Null), rest, text),
        Value::Null => {
            *target = Value::Object(Default::default());
            set(target, path, text);
        }
        _ => {}
    }
}

fn scalar(current: &Value, text: &str) -> Value {
    let parsed = match current {
        Value::Bool(_) => text.to_ascii_lowercase().parse().ok().map(Value::Bool),
        Value::Number(_) => text.parse().ok().map(Value::Number),
        _ => None,
    };
    parsed.unwrap_or_else(|| text.into())
}

fn strip_comments(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                result.push(c);
                while let Some(c) = chars.next() {
                    result.push(c);
                    match c {
                        '\\' => result.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => while chars.next_if(|c| *c != '\n').is_some() {},
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut previous = ' ';
                for c in chars.by_ref() {
                    if previous == '*' && c == '/' {
                        break;
                    }
                    previous = c;
                }
            }
            '}' | ']' => {
                let trimmed = result.trim_end().len();
                if result[..trimmed].ends_with(',') {
                    result.truncate(trimmed - 1);
                }
                result.push(c);
            }
            _ => result.push(c),
        }
    }
    result
}
