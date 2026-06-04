use std::{collections::BTreeMap, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{RecineError, Result};

pub const DEFAULT_CONFIG_YAML: &str = include_str!("../configs/default.yaml");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    #[serde(default = "default_system_template")]
    pub system_template: String,

    #[serde(default = "default_instance_template")]
    pub instance_template: String,

    /// Maximum number of model calls (0 = unlimited).
    #[serde(default)]
    pub step_limit: u64,

    /// Stop after exceeding this cumulative cost (USD). 0 = unlimited.
    #[serde(default = "default_cost_limit")]
    pub cost_limit: f64,

    /// Stop after this many wall-clock seconds. 0 = unlimited.
    #[serde(default)]
    pub wall_time_limit_seconds: u64,

    /// "confirm" | "yolo".
    #[serde(default = "default_mode")]
    pub mode: String,

    /// Regexes that auto-approve commands in `confirm` mode.
    #[serde(default)]
    pub whitelist_actions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvironmentConfig {
    /// "auto" | "bash" | "cmd" | "powershell" | custom invocation template.
    #[serde(default = "default_shell")]
    pub shell: String,

    /// Working directory. Empty = current dir.
    #[serde(default)]
    pub cwd: String,

    /// Extra environment variables to inject.
    #[serde(default)]
    pub env: BTreeMap<String, String>,

    /// Per-command timeout (seconds).
    #[serde(default = "default_timeout")]
    pub timeout: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelConfig {
    #[serde(default)]
    pub model_name: String,

    /// Optional override of the OpenAI-compatible base URL.
    #[serde(default)]
    pub api_base: Option<String>,

    /// Regex used to extract bash actions from the assistant's text.
    #[serde(default = "default_action_regex")]
    pub action_regex: String,

    /// Template for an observation message body.
    #[serde(default = "default_observation_template")]
    pub observation_template: String,

    /// Template used when the assistant emits >1 actions.
    #[serde(default = "default_format_error_template")]
    pub format_error_template: String,

    /// Optional sampling kwargs forwarded to the API.
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub top_p: Option<f32>,
    #[serde(default)]
    pub max_tokens: Option<u32>,

    /// Per-1M-token prices (USD). Default 0.0 → unknown / silently free.
    #[serde(default)]
    pub price_input_per_million: f64,
    #[serde(default)]
    pub price_output_per_million: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub agent: AgentConfig,
    #[serde(default)]
    pub environment: EnvironmentConfig,
    #[serde(default)]
    pub model: ModelConfig,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            system_template: default_system_template(),
            instance_template: default_instance_template(),
            step_limit: 0,
            cost_limit: default_cost_limit(),
            wall_time_limit_seconds: 0,
            mode: default_mode(),
            whitelist_actions: vec![],
        }
    }
}

impl Default for EnvironmentConfig {
    fn default() -> Self {
        Self {
            shell: default_shell(),
            cwd: String::new(),
            env: BTreeMap::new(),
            timeout: default_timeout(),
        }
    }
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            model_name: String::new(),
            api_base: None,
            action_regex: default_action_regex(),
            observation_template: default_observation_template(),
            format_error_template: default_format_error_template(),
            temperature: None,
            top_p: None,
            max_tokens: None,
            price_input_per_million: 0.0,
            price_output_per_million: 0.0,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        // Always start from the bundled default YAML so the user gets sensible
        // prompts without supplying their own config.
        load_default_yaml().unwrap_or_else(|_| Self {
            agent: AgentConfig::default(),
            environment: EnvironmentConfig::default(),
            model: ModelConfig::default(),
        })
    }
}

fn load_default_yaml() -> Result<Config> {
    let cfg: Config = serde_yaml::from_str(DEFAULT_CONFIG_YAML)?;
    Ok(cfg)
}

/// Load + merge a list of YAML config files. Later files override earlier ones.
/// If `paths` is empty, returns the bundled defaults.
pub fn load(paths: &[PathBuf]) -> Result<Config> {
    let mut current = Config::default();
    for path in paths {
        let text = std::fs::read_to_string(path).map_err(|e| {
            RecineError::Config(format!("reading {}: {e}", path.display()))
        })?;
        let next: serde_yaml::Value = serde_yaml::from_str(&text)?;
        current = merge_into(current, next)?;
    }
    Ok(current)
}

fn merge_into(base: Config, overlay: serde_yaml::Value) -> Result<Config> {
    let mut base_v: serde_yaml::Value = serde_yaml::to_value(&base)?;
    deep_merge(&mut base_v, overlay);
    let merged: Config = serde_yaml::from_value(base_v)?;
    Ok(merged)
}

fn deep_merge(a: &mut serde_yaml::Value, b: serde_yaml::Value) {
    match (a, b) {
        (serde_yaml::Value::Mapping(am), serde_yaml::Value::Mapping(bm)) => {
            for (k, bv) in bm {
                if let Some(av) = am.get_mut(&k) {
                    deep_merge(av, bv);
                } else {
                    am.insert(k, bv);
                }
            }
        }
        (slot, b) => {
            *slot = b;
        }
    }
}

fn default_system_template() -> String { String::new() }
fn default_instance_template() -> String { String::new() }
fn default_cost_limit() -> f64 { 3.0 }
fn default_mode() -> String { "confirm".into() }
fn default_shell() -> String { "auto".into() }
fn default_timeout() -> u64 { 30 }

fn default_action_regex() -> String {
    // Match either ```bash ... ``` or ```mswea_bash_command ... ```.
    r"```(?:mswea_bash_command|bash)\s*\n([\s\S]*?)\n```".into()
}

fn default_observation_template() -> String {
    "{% if output.exception_info -%}\n<exception>{{output.exception_info}}</exception>\n{% endif -%}\n<returncode>{{output.returncode}}</returncode>\n{% if output.output | length < 10000 -%}\n<output>\n{{ output.output -}}\n</output>\n{%- else -%}\n<warning>The output of your last command was too long. Please use head/tail/sed/grep selectively.</warning>\n<output_head>\n{{ output.output[:5000] }}\n</output_head>\n<elided_chars>\n{{ output.output | length - 10000 }} characters elided\n</elided_chars>\n<output_tail>\n{{ output.output[-5000:] }}\n</output_tail>\n{%- endif -%}".into()
}

fn default_format_error_template() -> String {
    "Format error: {{error}}\n\nPlease provide EXACTLY ONE bash action in triple backticks, found {{n_actions}} actions.".into()
}
